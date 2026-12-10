//! Veyra Android 核心（JNI）
//!
//! 复用桌面端的报文与加密实现（wire.rs / msgs.rs / identity.rs），
//! 网卡改成 Android VpnService 提供的 TUN fd（L3 报文）。
//!
//! 与桌面端的差异：
//!   * 没有 unix 域套接字控制通道，状态通过 `nativeSnapshot()` 以 JSON 提供给 Kotlin；
//!   * TUN fd 由 VpnService 建立后传入（`nativeSetTun`），注册拿到 VIP 之后再建立；
//!   * 传输 socket 的 fd 暴露给 Kotlin，用 `VpnService.protect()` 避免自己进隧道；
//!   * 只做 IPv4 / L3，不做 ARP（Android 的 tun 本身是 L3）。

use anyhow::{anyhow, Result};
use serde::Serialize;
use std::net::{SocketAddr, UdpSocket};
use std::os::unix::io::AsRawFd;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[path = "../../../src/wire.rs"]
mod wire;
#[path = "../../../src/msgs.rs"]
mod msgs;

use msgs::{Ctrl, JoinAuth, PeerInfo, PROTO_VERSION};
// 共享核心在 Cargo.toml 里以 `shared` 别名引入，避免与本 crate 库名冲突
use shared::auth::build_join_request;
use shared::identity::DeviceIdentity;
use shared::kdf::{self, NetworkParams};

// ---------------------------------------------------------------- 对外状态
#[derive(Clone, Serialize, Default)]
pub struct PeerView {
    /// 该成员所属网络。多网络共用一个快照，界面据此分组显示
    pub net: String,
    pub id: u32,
    pub device: String,
    pub name: String,
    pub vip: String,
    pub rtt_ms: f64,
    pub direct: bool,
    pub owner: bool,
}

#[derive(Clone, Serialize)]
struct Shared {
    phase: String, // idle / connecting / connected / error
    net: String,
    my_id: u32,
    my_vip: String,
    my_name: String,
    my_device: String,
    owner: bool,
    peers: Vec<PeerView>,
    banned: Vec<String>,
    err: String,
    udp_fd: i32,
    tun_fd: i32,
    /// 已发送/接收的包数，便于界面显示活动
    tx: u64,
    rx: u64,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            phase: "idle".into(),
            net: String::new(),
            my_id: 0,
            my_vip: String::new(),
            my_name: String::new(),
            my_device: String::new(),
            owner: false,
            peers: Vec::new(),
            banned: Vec::new(),
            err: String::new(),
            udp_fd: -1,
            tun_fd: -1,
            tx: 0,
            rx: 0,
        }
    }
}


// ---------------------------------------------------------------- 单网卡多网络
//
// Android 的 VpnService 只允许一个活动 tun，所以「一张网卡承载多个网络」在
// 这里比 Windows 更自然：所有网络都在同一个进程里，不需要走套接字 IPC。
//
// 结构：一个分派线程独占 tun，读到的帧按目标地址查表，写进对应网络的管道；
// 各网络的循环从自己的管道读，语义与「从网卡读到要发出去的包」完全一致。

use shared::router::PeerRoute;
use shared::switch::LanSwitch;

struct Hub {
    sw: LanSwitch,
    /// 网络名 -> 该网络的收帧管道写端
    to_net: std::collections::HashMap<String, i32>,
}

static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();

fn hub() -> &'static Mutex<Hub> {
    HUB.get_or_init(|| {
        Mutex::new(Hub {
            sw: LanSwitch::new(),
            to_net: std::collections::HashMap::new(),
        })
    })
}

fn hub_add_net(net: &str, write_fd: i32) {
    if let Ok(mut h) = hub().lock() {
        h.to_net.insert(net.to_string(), write_fd);
    }
}

fn hub_del_net(net: &str) {
    if let Ok(mut h) = hub().lock() {
        h.to_net.remove(net);
    }
}

/// 登记某个网络可达的虚拟地址（自己 + 同网络对端），分派器据此决定帧该给谁。
fn hub_set_vips(net: &str, vips: &[String]) {
    if let Ok(mut h) = hub().lock() {
        for v in vips {
            if let Ok(ip) = v.parse::<std::net::Ipv4Addr>() {
                h.sw.upsert_peer(
                    ip,
                    PeerRoute {
                        net: net.to_string(),
                        peer_id: 0,
                        device: String::new(),
                    },
                );
            }
        }
    }
}

/// 启动分派线程（只启动一次）。它独占 tun，各网络不再直接读网卡。
fn spawn_dispatcher() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_err() {
        return;
    }
    std::thread::spawn(|| {
        let mut pkt = vec![0u8; 65536];
        loop {
            if *stop_flag().lock().unwrap() {
                break;
            }
            let tun_fd = shared().lock().map(|g| g.tun_fd).unwrap_or(-1);
            if tun_fd < 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            let mut fds = [libc::pollfd {
                fd: tun_fd,
                events: libc::POLLIN,
                revents: 0,
            }];
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, 100) };
            if n <= 0 {
                continue;
            }
            for _ in 0..64 {
                let r = unsafe {
                    libc::read(tun_fd, pkt.as_mut_ptr() as *mut libc::c_void, pkt.len())
                };
                if r <= 0 {
                    break;
                }
                let frame = &pkt[..r as usize];
                let targets = match hub().lock() {
                    Ok(h) => h.sw.fanout(frame),
                    Err(_) => continue,
                };
                let mut wfds = Vec::new();
                if let Ok(h) = hub().lock() {
                    for t in &targets {
                        if let Some(fd) = h.to_net.get(t) {
                            wfds.push(*fd);
                        }
                    }
                }
                for fd in wfds {
                    unsafe {
                        libc::write(fd, frame.as_ptr() as *const libc::c_void, frame.len());
                    }
                }
            }
        }
    });
}

/// 建一对管道：返回（读端, 写端）。读端非阻塞，供 poll 使用。
fn make_pipe() -> (i32, i32) {
    let mut sp = [0i32; 2];
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_DGRAM, 0, sp.as_mut_ptr()) };
    if rc != 0 {
        return (-1, -1);
    }
    unsafe {
        let fl = libc::fcntl(sp[0], libc::F_GETFL);
        libc::fcntl(sp[0], libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
    (sp[0], sp[1])
}

static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
static STOP: OnceLock<Mutex<bool>> = OnceLock::new();

fn shared() -> &'static Mutex<Shared> {
    SHARED.get_or_init(|| Mutex::new(Shared::default()))
}
fn stop_flag() -> &'static Mutex<bool> {
    STOP.get_or_init(|| Mutex::new(false))
}

fn set_phase(p: &str) {
    if let Ok(mut g) = shared().lock() {
        g.phase = p.to_string();
    }
}
fn set_err(e: impl Into<String>) {
    let e = e.into();
    if let Ok(mut g) = shared().lock() {
        g.err = e.clone();
        g.phase = "error".into();
    }
}

// ---------------------------------------------------------------- 运行时
struct Peer {
    id: u32,
    device: String,
    name: String,
    vip: String,
    owner: bool,
    udp: Option<SocketAddr>,
    locals: Vec<SocketAddr>,
    direct_until: Option<Instant>,
    rtt: Option<f64>,
    ping_sent: Option<Instant>,
    ping_seq: u64,
    last_ping: Instant,
}

#[derive(Default)]
struct Reasm {
    parts: Vec<Option<String>>,
    total: usize,
}

impl Reasm {
    /// 收到一片；凑齐后返回完整 JSON 字节
    fn push(&mut self, s: usize, n: usize, d: &str) -> Option<Vec<u8>> {
        if n == 0 || s >= n {
            return None;
        }
        if self.total != n || self.parts.len() != n {
            self.total = n;
            self.parts = vec![None; n];
        }
        if self.parts[s].is_none() {
            self.parts[s] = Some(d.to_string());
        }
        if self.parts.iter().all(|x| x.is_some()) {
            let joined: String = self.parts.iter().flatten().cloned().collect();
            self.parts = vec![None; n];
            return Some(joined.into_bytes());
        }
        None
    }
}

struct Ctx {
    net: String,
    pass: String,
    device: String,
    name: String,
    sup: SocketAddr,
    psk: [u8; 32],
    /// 设备身份密钥（Ed25519）。真正的身份，设备码由它派生。
    identity: DeviceIdentity,
    /// 由口令派生的密钥集合（含 verify_key 与 data_key）
    keys: shared::kdf::DerivedKeys,
    /// 网络盐（hex），每次注册都要带上
    salt_hex: String,
    /// 启动时网络是否已存在（决定是否提交创建材料）
    net_existed: bool,
    udp: UdpSocket,
    my_id: u32,
    owner: bool,
    peers: Vec<Peer>,
    banned: Vec<String>,
    reasm: Reasm,
    last_reg: Instant,
}

/// 桌面端用不到的部分（locals 只在同公网 IP 时下发），这里保留空实现
fn local_addrs(_port: u16) -> Vec<String> {
    Vec::new()
}

/// 从 Kotlin 传入的种子恢复设备身份。
///
/// Kotlin 侧用 Android Keystore 保护这 32 字节种子（见 `VeyraCore.kt` 的
/// `loadOrCreateSeed`），JNI 这里只负责还原成可用的密钥对。
/// 传入空串或非法 hex 时临时生成一个——但这意味着设备身份不持久，
/// 上层必须记录并提示，不能当作正常路径。
fn identity_from_seed_hex(seed_hex: &str) -> DeviceIdentity {
    if let Ok(raw) = hex::decode(seed_hex.trim()) {
        if raw.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(&raw);
            return DeviceIdentity::from_secret_bytes(seed);
        }
    }
    DeviceIdentity::generate()
}

impl Ctx {
    fn reg(&mut self) -> Result<()> {
        // 每次注册都用新的时间戳与 nonce，避免被服务端判为重放
        let jr = build_join_request(
            &self.identity,
            &self.keys,
            &self.net,
            shared::identity::now_secs(),
        );
        let m = Ctrl::Reg {
            proto: PROTO_VERSION,
            // 上报软件版本：服务端用 min_client_version 强制老客户端升级，
            // 不上报会被判为「未知（过旧）」而拒绝连接。
            client_ver: env!("CARGO_PKG_VERSION").to_string(),
            device: self.identity.device_code(),
            name: self.name.clone(),
            net: self.net.clone(),
            auth: Some(JoinAuth {
                pubkey: hex::encode(jr.challenge.public_key),
                ts: jr.challenge.timestamp,
                nonce: hex::encode(jr.challenge.nonce),
                proof: hex::encode(jr.password_proof),
                sig: hex::encode(jr.signature),
            }),
            mode: "l3".into(),
            tcp_port: 0,
            create: !self.net_existed,
            locals: local_addrs(0),
            verify_key: if self.net_existed {
                None
            } else {
                Some(hex::encode(self.keys.verify_key))
            },
            salt: if self.net_existed {
                None
            } else {
                Some(self.salt_hex.clone())
            },
        };
        let b = serde_json::to_vec(&m)?;
        self.udp.send_to(&b, self.sup)?;
        self.last_reg = Instant::now();
        Ok(())
    }

    /// 发送一个已封好的帧给某 peer（能直连就直连，否则中继）
    fn send_to_peer(&self, idx: usize, sealed: &[u8]) {
        let p = &self.peers[idx];
        if let Some(a) = p.udp {
            if p.direct_until.map(|t| t > Instant::now()).unwrap_or(false) {
                let _ = self.udp.send_to(sealed, a);
                return;
            }
        }
        let _ = self
            .udp
            .send_to(&wire::wrap_route(p.id, sealed), self.sup);
    }

    fn sync_views(&self) {
        let views: Vec<PeerView> = self
            .peers
            .iter()
            .map(|p| PeerView {
                net: self.net.clone(),
                id: p.id,
                device: p.device.clone(),
                name: p.name.clone(),
                vip: p.vip.clone(),
                rtt_ms: p.rtt.unwrap_or(-1.0),
                direct: p
                    .direct_until
                    .map(|t| t > Instant::now())
                    .unwrap_or(false),
                owner: p.owner,
            })
            .collect();
        if let Ok(mut g) = shared().lock() {
            g.my_id = self.my_id;
            g.owner = self.owner;
            g.peers = views;
            g.banned = self.banned.clone();
        }
    }

    fn apply_peers(&mut self, list: Vec<PeerInfo>, your_id: u32, your_vip: String, owner: bool) {
        self.my_id = your_id;
        self.owner = owner;
        let mut out: Vec<Peer> = Vec::new();
        for pi in list {
            let old = self.peers.iter().find(|p| p.id == pi.id);
            let mut p = Peer {
                id: pi.id,
                device: pi.device.clone(),
                name: pi.name.clone(),
                vip: pi.vip.clone(),
                owner: pi.owner,
                udp: old.and_then(|o| o.udp),
                locals: pi
                    .locals
                    .iter()
                    .filter_map(|x| x.parse::<SocketAddr>().ok())
                    .collect(),
                direct_until: old.and_then(|o| o.direct_until),
                rtt: old.and_then(|o| o.rtt),
                ping_sent: None,
                ping_seq: old.map(|o| o.ping_seq).unwrap_or(0),
                last_ping: old
                    .map(|o| o.last_ping)
                    .unwrap_or_else(|| Instant::now() - Duration::from_secs(30)),
            };
            if p.last_ping.elapsed() > Duration::from_secs(1) {
                p.last_ping = Instant::now() - Duration::from_secs(30);
            }
            out.push(p);
        }
        self.peers = out;

        if let Ok(mut g) = shared().lock() {
            if g.my_vip.is_empty() && !your_vip.is_empty() {
                g.my_vip = your_vip.clone();
            }
            g.my_name = self.name.clone();
            g.my_device = self.device.clone();
            g.net = self.net.clone();
        }
        self.sync_views();
    }

    fn on_control(&mut self, data: &[u8]) {
        // 分片重组（服务端控制报文 >1200B 时会分片）
        let full = match defrag(&mut self.reasm, data) {
            Some(v) => v,
            None => return,
        };
        match serde_json::from_slice::<Ctrl>(&full) {
            Ok(Ctrl::Peers {
                peers,
                your_id,
                your_vip,
                owner,
                err,
                banned,
                ..
            }) => {
                if let Some(e) = err {
                    set_err(e);
                    return;
                }
                self.banned = banned;
                self.apply_peers(peers, your_id, your_vip.unwrap_or_default(), owner);
                if let Ok(g) = shared().lock() {
                    if !g.my_vip.is_empty() && g.phase != "connected" {
                        drop(g);
                        set_phase("connected");
                    }
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // 注册心跳：未拿到 VIP 时 2 秒一次，之后 10 秒一次
        let interval = {
            let vip_known = shared()
                .lock()
                .map(|g| !g.my_vip.is_empty())
                .unwrap_or(false);
            if vip_known {
                Duration::from_secs(10)
            } else {
                Duration::from_secs(2)
            }
        };
        if now.duration_since(self.last_reg) >= interval {
            let _ = self.reg();
        }

        // 打洞 + 延迟探测
        for i in 0..self.peers.len() {
            let p = &mut self.peers[i];
            if p.last_ping.elapsed() >= Duration::from_secs(2) {
                // 打洞：直发已知地址，同时经中继让对方也回打
                let pk = wire::punch(&self.psk, self.my_id.max(1));
                for la in &p.locals {
                    let _ = self.udp.send_to(&pk, *la);
                }
                if let Some(a) = p.udp {
                    let _ = self.udp.send_to(&pk, a);
                }
                let _ = self
                    .udp
                    .send_to(&wire::wrap_route(p.id, &pk), self.sup);
                p.last_ping = Instant::now();
            }
            if p.ping_sent.is_none() {
                p.ping_seq = p.ping_seq.wrapping_add(1);
                let body = format!("{}", p.ping_seq).into_bytes();
                if let Ok(s) = wire::seal(wire::KIND_PING, self.my_id.max(1), &self.psk, &body) {
                    let id = p.id;
                    p.ping_sent = Some(Instant::now());
                    if let Some(a) = p.udp {
                        let _ = self.udp.send_to(&s, a);
                    }
                    let _ = self.udp.send_to(&wire::wrap_route(id, &s), self.sup);
                }
            }
        }
        for b in pending_take() {
            let _ = self.udp.send_to(&b, self.sup);
        }
        self.sync_views();
    }

    fn on_udp(&mut self, buf: &[u8], from: SocketAddr, tun_fd: i32) {
        if buf.first() == Some(&b'{') {
            self.on_control(buf);
            return;
        }
        // 中继帧：RR | dest_id | inner
        let (inner, via_relay) = if buf.starts_with(wire::ROUTE_MAGIC) {
            match wire::parse_route(buf) {
                Some((_dest, rest)) => (rest, true),
                None => return,
            }
        } else {
            (buf, false)
        };
        let f = match wire::open(&self.psk, inner) {
            Some(f) => f,
            None => return,
        };

        match f.kind {
            wire::KIND_PUNCH => {
                // 收到对方的打洞包：说明双向可达，建立 8 秒直连租约
                if let Some(p) = self.peers.iter_mut().find(|p| p.id == f.src) {
                    p.udp = Some(from);
                    p.direct_until = Some(Instant::now() + Duration::from_secs(8));
                }
            }
            wire::KIND_PING => {
                let pong = wire::seal(wire::KIND_PONG, self.my_id, &self.psk, &f.body);
                if let Ok(p) = pong {
                    if via_relay {
                        let _ = self.udp.send_to(&wire::wrap_route(f.src, &p), self.sup);
                    } else {
                        let _ = self.udp.send_to(&p, from);
                        // 顺手升级为直连
                        if let Some(peer) = self.peers.iter_mut().find(|p| p.id == f.src) {
                            peer.udp = Some(from);
                            peer.direct_until = Some(Instant::now() + Duration::from_secs(8));
                        }
                    }
                }
            }
            wire::KIND_PONG => {
                if let Some(p) = self.peers.iter_mut().find(|p| p.id == f.src) {
                    if let Some(t0) = p.ping_sent.take() {
                        p.rtt = Some(t0.elapsed().as_secs_f64() * 1000.0);
                    }
                    if !via_relay {
                        p.udp = Some(from);
                        p.direct_until = Some(Instant::now() + Duration::from_secs(8));
                    }
                }
            }
            wire::KIND_DATA | wire::KIND_DATA_L3 => {
                if tun_fd >= 0 {
                    let n = unsafe {
                        libc::write(
                            tun_fd,
                            f.body.as_ptr() as *const libc::c_void,
                            f.body.len(),
                        )
                    };
                    if n > 0 {
                        if let Ok(mut g) = shared().lock() {
                            g.rx += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// 从 TUN 读到的 IP 包 → 找到目标 peer → 加密发出
    fn on_tun_packet(&mut self, pkt: &[u8]) {
        let dst = match wire::dst_ip(pkt) {
            Some(d) => d,
            None => return,
        };
        let dst_s = format!("{}.{}.{}.{}", dst[0], dst[1], dst[2], dst[3]);
        let idx = self.peers.iter().position(|p| p.vip == dst_s);
        let idx = match idx {
            Some(i) => i,
            None => return, // 目标不在本虚拟网络内
        };
        let src_id = self.my_id.max(1);
        if let Ok(sealed) = wire::seal(wire::KIND_DATA_L3, src_id, &self.psk, pkt) {
            self.send_to_peer(idx, &sealed);
            if let Ok(mut g) = shared().lock() {
                g.tx += 1;
            }
        }
    }
}

/// 控制报文分片重组（与服务端 send_ctrl 配套）
fn defrag(reasm: &mut Reasm, data: &[u8]) -> Option<Vec<u8>> {
    if let Ok(Ctrl::Chunk { s, n, d }) = serde_json::from_slice::<Ctrl>(data) {
        return reasm.push(s, n, &d);
    }
    Some(data.to_vec())
}

/// 向服务端查询网络公开参数（盐）。
///
/// 返回 `(salt_hex, 网络是否已存在, 服务端协议版本)`。
fn fetch_net_info(udp: &UdpSocket, sup: SocketAddr, net: &str) -> Result<(String, bool, u16)> {
    let m = Ctrl::NetInfo { net: net.to_string() };
    let b = serde_json::to_vec(&m)?;
    udp.send_to(&b, sup)?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() >= deadline {
            return Err(anyhow!("查询网络参数超时"));
        }
        match udp.recv_from(&mut buf) {
            Ok((n, from)) if from == sup => {
                if let Ok(Ctrl::NetInfoReply { salt, exists, proto, .. }) =
                    serde_json::from_slice::<Ctrl>(&buf[..n])
                {
                    return Ok((salt, exists, proto));
                }
            }
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

// ---------------------------------------------------------------- 主循环
fn run_loop(net: String, pass: String, device: String, name: String, sup: SocketAddr) {
    let udp = match UdpSocket::bind("0.0.0.0:0") {
        Ok(u) => u,
        Err(e) => {
            set_err(format!("无法创建 UDP 套接字：{e}"));
            return;
        }
    };
    udp.set_nonblocking(true).ok();
    let _ = wire::tune_socket(&udp, 4 << 20);
    let udp_fd = udp.as_raw_fd();
    if let Ok(mut g) = shared().lock() {
        g.udp_fd = udp_fd;
    }

    // 取盐 -> Argon2id 派生。没有盐就无法与服务端派生出一致的密钥。
    let (salt_hex, net_existed, server_proto) = match fetch_net_info(&udp, sup, &net) {
        Ok(v) => v,
        Err(e) => {
            set_err(format!("查询网络参数失败：{e}"));
            set_phase("failed");
            return;
        }
    };
    if server_proto < PROTO_VERSION {
        set_err(format!(
            "服务端协议版本 {server_proto} 过旧，本客户端需要 {PROTO_VERSION}"
        ));
        set_phase("failed");
        return;
    }
    let salt_hex = if net_existed && !salt_hex.is_empty() {
        salt_hex
    } else {
        hex::encode(kdf::gen_salt())
    };
    let salt = match hex::decode(&salt_hex) {
        Ok(raw) if raw.len() == kdf::SALT_LEN => {
            let mut s = [0u8; kdf::SALT_LEN];
            s.copy_from_slice(&raw);
            s
        }
        _ => {
            set_err("服务端返回的盐格式非法");
            set_phase("failed");
            return;
        }
    };
    let keys = match kdf::derive_keys(&net, &pass, &salt, NetworkParams::DEFAULT) {
        Ok(k) => k,
        Err(e) => {
            set_err(format!("密钥派生失败：{e}"));
            set_phase("failed");
            return;
        }
    };
    let psk = keys.data_key;

    // 身份密钥由 Kotlin 侧通过 JNI 传入（Android Keystore 保护），
    // 这里拿到的 device 参数就是它派生的设备码；若为空则临时生成。
    let identity = identity_from_seed_hex(&device);

    let mut ctx = Ctx {
        net: net.clone(),
        pass,
        device: identity.device_code(),
        name: name.clone(),
        sup,
        psk,
        identity,
        keys,
        salt_hex,
        net_existed,
        udp,
        my_id: 0,
        owner: false,
        peers: Vec::new(),
        banned: Vec::new(),
        reasm: Reasm::default(),
        last_reg: Instant::now() - Duration::from_secs(60),
    };
    if let Ok(mut g) = shared().lock() {
        g.net = net.clone();
        g.my_device = device.clone();
        g.my_name = name.clone();
        g.phase = "connecting".into();
        g.err.clear();
    }

    let mut buf = vec![0u8; 4096];
    let mut pkt = vec![0u8; 2048];

    // 单网卡多网络：本网络不再直接读网卡，改从分派器写入的管道读。
    // 语义不变——从管道读到的仍然就是「本机要发出去的包」。
    let (lan_rd, lan_wr) = make_pipe();
    if lan_wr >= 0 {
        hub_add_net(&net, lan_wr);
        spawn_dispatcher();
    }

    while !*stop_flag().lock().unwrap() {
        // 把本网络可达的地址告诉分派器，帧才知道该往哪个网络送
        let vips: Vec<String> = ctx.peers.iter().map(|p| p.vip.clone()).collect();
        hub_set_vips(&net, &vips);
        let tun_fd = -1;
        // 用 poll 同时等 UDP 与 TUN，200ms 超时用于心跳
        let mut fds = [
            libc::pollfd {
                fd: ctx.udp.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: lan_rd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, 200) };
        if n > 0 {
            if fds[0].revents & libc::POLLIN != 0 {
                for _ in 0..64 {
                    match ctx.udp.recv_from(&mut buf) {
                        Ok((len, from)) => ctx.on_udp(&buf[..len], from, tun_fd),
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
            }
            if fds[1].revents & libc::POLLIN != 0 && lan_rd >= 0 {
                for _ in 0..64 {
                    let r = unsafe {
                        libc::read(lan_rd, pkt.as_mut_ptr() as *mut libc::c_void, pkt.len())
                    };
                    if r <= 0 {
                        break;
                    }
                    ctx.on_tun_packet(&pkt[..r as usize]);
                }
            }
        }
        ctx.tick();
    }

    hub_del_net(&net);
    if lan_rd >= 0 {
        unsafe {
            libc::close(lan_rd);
            libc::close(lan_wr);
        }
    }
    if let Ok(mut g) = shared().lock() {
        g.phase = "idle".into();
        g.udp_fd = -1;
        g.tun_fd = -1;
    }
}

/// 无头启动（供命令行探针/测试使用，不涉及 Android）
pub fn start_headless(net: &str, pass: &str, device: &str, name: &str, sup: &str) {
    let sup: SocketAddr = sup.parse().expect("supernode");
    {
        let mut g = shared().lock().unwrap();
        *g = Shared::default();
        g.phase = "connecting".into();
        g.net = net.to_string();
        g.my_device = device.to_string();
        g.my_name = name.to_string();
    }
    *stop_flag().lock().unwrap() = false;
    let (n, p, d, nm) = (net.to_string(), pass.to_string(), device.to_string(), name.to_string());
    std::thread::spawn(move || run_loop(n, p, d, nm, sup));
}

/// 状态快照（JSON）
pub fn snapshot_json() -> String {
    match shared().lock() {
        Ok(g) => serde_json::to_string(&*g).unwrap_or_else(|_| "{}".into()),
        Err(_) => "{}".into(),
    }
}

/// 停止
pub fn stop_headless() {
    *stop_flag().lock().unwrap() = true;
}

// ---------------------------------------------------------------- JNI 导出
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(o) => o.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn get_str(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|v| v.into()).unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeStart(
    mut env: JNIEnv,
    _c: JClass,
    net: JString,
    pass: JString,
    device: JString,
    name: JString,
    supernode: JString,
) -> jboolean {
    let net = get_str(&mut env, &net);
    let pass = get_str(&mut env, &pass);
    let device = get_str(&mut env, &device);
    let name = get_str(&mut env, &name);
    let sup_s = get_str(&mut env, &supernode);
    if net.trim().is_empty() || pass.is_empty() {
        set_err("网络名和密码不能为空");
        return JNI_FALSE;
    }
    let sup: SocketAddr = match sup_s.parse() {
        Ok(a) => a,
        Err(_) => {
            set_err("内置服务器地址无效");
            return JNI_FALSE;
        }
    };

    // 重置状态
    {
        let mut g = shared().lock().unwrap();
        *g = Shared::default();
        g.phase = "connecting".into();
        g.net = net.clone();
        g.my_device = device.clone();
        g.my_name = name.clone();
    }
    *stop_flag().lock().unwrap() = false;

    std::thread::spawn(move || {
        run_loop(net, pass, device, name, sup);
    });
    JNI_TRUE
}


/// 同时加入多个网络，全部共用同一个 tun（单网卡多网络）。
///
/// `specs` 形如 `网络名:密码;网络名:密码`，每个网络一个独立循环，
/// 但网卡只有一个——由分派线程按目标地址把帧交给对应网络。
/// 网络之间仍然隔离：一个网络的帧不会被送进另一个网络。
pub fn start_multi(specs: &str, device: &str, name: &str, sup: &str) -> bool {
    let sup: SocketAddr = match sup.parse() {
        Ok(a) => a,
        Err(_) => {
            set_err("配置的服务器地址无效");
            return false;
        }
    };
    let mut list: Vec<(String, String)> = Vec::new();
    for part in specs.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (n, p) = match part.split_once(':') {
            Some(v) => v,
            None => continue,
        };
        if n.trim().is_empty() || p.is_empty() {
            continue;
        }
        list.push((n.trim().to_string(), p.to_string()));
    }
    if list.is_empty() {
        set_err("网络名或密码不能为空");
        return false;
    }
    {
        let mut g = shared().lock().unwrap();
        *g = Shared::default();
        g.phase = "connecting".into();
        g.net = list.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(",");
        g.my_device = device.to_string();
        g.my_name = name.to_string();
    }
    *stop_flag().lock().unwrap() = false;
    spawn_dispatcher();
    for (n, p) in list {
        let (d, nm) = (device.to_string(), name.to_string());
        std::thread::spawn(move || run_loop(n, p, d, nm, sup));
    }
    true
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeStartMulti(
    mut env: JNIEnv,
    _c: JClass,
    specs: JString,
    device: JString,
    name: JString,
    supernode: JString,
) -> jboolean {
    let specs_s = get_str(&mut env, &specs);
    let device_s = get_str(&mut env, &device);
    let name_s = get_str(&mut env, &name);
    let sup_s = get_str(&mut env, &supernode);
    if start_multi(&specs_s, &device_s, &name_s, &sup_s) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeStop(
    _env: JNIEnv,
    _c: JClass,
) {
    *stop_flag().lock().unwrap() = true;
    if let Ok(mut g) = shared().lock() {
        g.phase = "idle".into();
        g.tun_fd = -1;
        g.udp_fd = -1;
    }
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeSetTun(
    _env: JNIEnv,
    _c: JClass,
    fd: jint,
) {
    if let Ok(mut g) = shared().lock() {
        g.tun_fd = fd;
    }
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeSnapshot(
    mut env: JNIEnv,
    _c: JClass,
) -> jstring {
    let json = match shared().lock() {
        Ok(g) => serde_json::to_string(&*g).unwrap_or_else(|_| "{}".into()),
        Err(_) => "{}".into(),
    };
    jstr(&mut env, &json)
}

/// 命令：{"cmd":"ping","id":3} / {"cmd":"kick","device":"VY-..."} / {"cmd":"unban","device":"..."}
#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeCmd(
    mut env: JNIEnv,
    _c: JClass,
    json: JString,
) -> jboolean {
    let s = get_str(&mut env, &json);
    let v: serde_json::Value = match serde_json::from_str(&s) {
        Ok(v) => v,
        Err(_) => return JNI_FALSE,
    };
    let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
    let payload = match cmd {
        "kick" => serde_json::to_vec(&Ctrl::Kick {
            device: v.get("device").and_then(|d| d.as_str()).unwrap_or("").to_string(),
        }),
        "unban" => serde_json::to_vec(&Ctrl::Unban {
            device: v.get("device").and_then(|d| d.as_str()).unwrap_or("").to_string(),
        }),
        "rename" => serde_json::to_vec(&Ctrl::Rename {
            name: v.get("name").and_then(|d| d.as_str()).unwrap_or("").to_string(),
        }),
        _ => return JNI_FALSE,
    };
    match payload {
        Ok(b) => {
            // 控制命令通过下一条 tick 里的注册通道发送：直接塞进队列比较复杂，
            // 这里用一个轻量做法 —— 记录到全局待发队列
            pending_push(b);
            JNI_TRUE
        }
        Err(_) => JNI_FALSE,
    }
}

// ---------------------------------------------------------------- 待发控制命令
static PENDING: OnceLock<Mutex<Vec<Vec<u8>>>> = OnceLock::new();

fn pending() -> &'static Mutex<Vec<Vec<u8>>> {
    PENDING.get_or_init(|| Mutex::new(Vec::new()))
}

fn pending_push(b: Vec<u8>) {
    if let Ok(mut g) = pending().lock() {
        g.push(b);
    }
}

fn pending_take() -> Vec<Vec<u8>> {
    match pending().lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[no_mangle]
pub extern "system" fn Java_top_axzt_veyra_VeyraCore_nativeVersion(
    mut env: JNIEnv,
    _c: JClass,
) -> jstring {
    jstr(&mut env, env!("CARGO_PKG_VERSION"))
}

/// 编译期占位，避免 unused 警告
pub fn _unused() -> Result<()> {
    Err(anyhow!("unused"))
}
