//! 组网引擎：Wintun + 打洞直连 + 中继回落 + 延迟测量 + 踢人/改名

use crate::protocol::{self as P, Ctrl, PeerInfo};
use crate::wintun::Wintun;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct PeerView {
    pub id: u32,
    pub device: String,
    pub name: String,
    pub vip: String,
    pub rtt_ms: f64,
    pub direct: bool,
    pub owner: bool,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub running: bool,
    pub net: String,
    pub my_name: String,
    pub my_device: String,
    pub my_vip: String,
    pub owner: bool,
    pub peers: Vec<PeerView>,
    pub err: Option<String>,
    pub note: String,
    pub banned: Vec<String>,
    /// 当前网络绑定的虚拟网卡名（诊断用）
    pub adapter_name: String,
    /// 已发送的数据面载荷字节数（不含帧头/加密开销）
    ///
    /// 用 `Arc<AtomicU64>` 而不是普通 u64：网络线程每包都要累加，
    /// 走原子量可以避免为了计数去锁整个 Snapshot。
    pub sent_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 已接收的数据面载荷字节数
    pub recv_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

pub enum Cmd {
    Kick(String),
    Unban(String),
    Rename(String),
    Ping(u32),
    Stop,
}

pub struct Start {
    pub net: String,
    pub password: String,
    pub supernode: String,
    pub device: String,
    pub name: String,
    pub adapter: String,
    pub port: u16,
}

pub struct Engine {
    pub snap: Arc<Mutex<Snapshot>>,
    cmd: Sender<Cmd>,
}

struct Peer {
    id: u32,
    device: String,
    name: String,
    vip: String,
    owner: bool,
    locals: Vec<SocketAddr>,
    udp: Option<SocketAddr>,
    direct_until: Option<Instant>,
    rtt: Option<f64>,
    ping_sent: Option<Instant>,
    ping_seq: u64,
    last_ping: Instant,
}

impl Engine {
    pub fn start(cfg: Start) -> Engine {
        let snap = Arc::new(Mutex::new(Snapshot {
            running: true,
            net: cfg.net.clone(),
            my_name: cfg.name.clone(),
            my_device: cfg.device.clone(),
            note: "正在连接…".into(),
            ..Default::default()
        }));
        let (tx, rx) = channel::<Cmd>();
        let s2 = snap.clone();
        let _ = std::thread::Builder::new()
            .name("veyra-engine".into())
            .spawn(move || run_loop(cfg, s2, rx));
        Engine { snap, cmd: tx }
    }

    pub fn kick(&self, device: String) {
        let _ = self.cmd.send(Cmd::Kick(device));
    }
    pub fn rename(&self, name: String) {
        let _ = self.cmd.send(Cmd::Rename(name));
    }
    pub fn unban(&self, device: String) {
        let _ = self.cmd.send(Cmd::Unban(device));
    }
    pub fn ping(&self, id: u32) {
        let _ = self.cmd.send(Cmd::Ping(id));
    }
    pub fn stop(&self) {
        let _ = self.cmd.send(Cmd::Stop);
    }
}


pub static LOOP_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static WINTUN_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 无窗口执行并捕获输出：(退出码, stdout+stderr)
fn run_capture(cmd: &mut std::process::Command) -> (i32, String) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW);
    match cmd.output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            if !err.is_empty() {
                if !s.is_empty() {
                    s.push_str(" | ");
                }
                s.push_str(&err);
            }
            (o.status.code().unwrap_or(-1), s)
        }
        Err(e) => (-1, format!("执行失败: {e}")),
    }
}

/// 记录一条日志。
///
/// 统一走 `logs::record`：写文件 + 进内存环形缓冲 + 推事件通道，
/// 因此前端日志页面能实时看到网络层的全部输出，无需各处单独接线。
pub fn log_line(msg: &str) {
    let _ = crate::logs::record(msg);
}

/// 取本机出口 IPv4（同局域网直连用）
fn local_addrs(port: u16) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for probe in ["8.8.8.8:80", "114.114.114.114:80", "223.5.5.5:80"] {
        if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
            if s.connect(probe).is_ok() {
                if let Ok(a) = s.local_addr() {
                    let ip = a.ip();
                    let s2 = format!("{ip}:{port}");
                    if !ip.is_loopback() && !out.contains(&s2) {
                        out.push(s2);
                    }
                }
            }
        }
    }
    out
}

fn set_note(snap: &Arc<Mutex<Snapshot>>, s: &str) {
    if let Ok(mut g) = snap.lock() {
        g.note = s.to_string();
    }
}

/// 向服务端查询网络公开参数（盐）。
///
/// 盐是 Argon2id 的公开输入，必须先拿到才能派生密钥。
/// 返回 `(salt_hex, 网络是否已存在, 服务端协议版本)`。
fn fetch_net_info(sup: SocketAddr, net: &str) -> Result<(String, bool, u16), String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("绑定临时端口失败: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| format!("设置超时失败: {e}"))?;

    let m = Ctrl::NetInfo { net: net.to_string() };
    let b = serde_json::to_vec(&m).map_err(|e| format!("序列化失败: {e}"))?;
    sock.send_to(&b, sup).map_err(|e| format!("发送失败: {e}"))?;

    let mut buf = [0u8; 4096];
    // 服务端可能回别的报文，最多等几次
    for _ in 0..16 {
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from == sup => {
                if let Ok(Ctrl::NetInfoReply { salt, exists, proto, .. }) =
                    serde_json::from_slice::<Ctrl>(&buf[..n])
                {
                    return Ok((salt, exists, proto));
                }
            }
            Ok(_) => continue,
            Err(e) => return Err(format!("等待服务端响应失败: {e}")),
        }
    }
    Err("服务端未返回网络参数".into())
}

fn run_loop(cfg: Start, snap: Arc<Mutex<Snapshot>>, rx: Receiver<Cmd>) {
    // 先向服务端取网络盐，再走 Argon2id 派生。
    // 顺序不能颠倒：没有盐就无法派生出与服务端一致的密钥。
    let sup_pre: SocketAddr = match cfg.supernode.to_socket_addrs().ok().and_then(|mut i| i.next()) {
        Some(a) => a,
        None => {
            let msg = format!("服务器地址无法解析: {}", cfg.supernode);
            log_line(&format!("[{}] {msg}", cfg.net));
            set_note(&snap, &msg);
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(msg);
            }
            return;
        }
    };

    let (salt_hex, net_exists, server_proto) = match fetch_net_info(sup_pre, &cfg.net) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("查询网络参数失败: {e}");
            log_line(&format!("[{}] {msg}", cfg.net));
            set_note(&snap, &msg);
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(msg);
            }
            return;
        }
    };

    if server_proto < P::PROTO_VERSION {
        let msg = format!(
            "服务端协议版本 {server_proto} 过旧，本客户端需要 {}，请联系服务端管理员升级",
            P::PROTO_VERSION
        );
        log_line(&format!("[{}] {msg}", cfg.net));
        set_note(&snap, &msg);
        if let Ok(mut g) = snap.lock() {
            g.running = false;
            g.err = Some(msg);
        }
        return;
    }

    let salt_hex = if net_exists && !salt_hex.is_empty() {
        salt_hex
    } else {
        hex::encode(P::gen_salt())
    };
    let salt = match hex::decode(&salt_hex) {
        Ok(raw) if raw.len() == P::SALT_LEN => {
            let mut s = [0u8; P::SALT_LEN];
            s.copy_from_slice(&raw);
            s
        }
        _ => {
            let msg = "服务端返回的盐格式非法".to_string();
            log_line(&format!("[{}] {msg}", cfg.net));
            set_note(&snap, &msg);
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(msg);
            }
            return;
        }
    };

    let keys = match P::derive_keys(&cfg.net, &cfg.password, &salt, P::NetworkParams::DEFAULT) {
        Ok(k) => k,
        Err(e) => {
            let msg = format!("密钥派生失败: {e}");
            log_line(&format!("[{}] {msg}", cfg.net));
            set_note(&snap, &msg);
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(msg);
            }
            return;
        }
    };
    let psk = keys.data_key;

    // 流量计数器的 Arc 只取一次，之后每包都用原子量累加，
    // 不去锁 Snapshot（否则高包率下会明显拖慢转发）。
    let (sent_bytes, recv_bytes) = {
        let g = snap.lock();
        match g {
            Ok(s) => (s.sent_bytes.clone(), s.recv_bytes.clone()),
            Err(_) => (
                std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
                std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            ),
        }
    };

    // 身份密钥由 main.rs 从 Windows DPAPI 保护的存储里加载后传进来
    let identity = crate::identity_store::load_or_create();
    log_line(&format!(
        "[{}] Argon2id 派生完成（协议 v{}）设备码={}",
        cfg.net,
        P::PROTO_VERSION,
        identity.device_code()
    ));

    let wn = match Wintun::create(&cfg.adapter) {
        Ok(w) => Arc::new(w),
        Err(e) => {
            log_line(&format!("[{}] 创建网卡 {} 失败: {e}", cfg.net, cfg.adapter));
            set_note(&snap, &format!("创建虚拟网卡失败: {e}"));
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(format!("{e}"));
                g.adapter_name = cfg.adapter.clone();
            }
            return;
        }
    };
    log_line(&format!("[{}] 网卡已创建", cfg.net));
    if let Ok(mut g) = snap.lock() {
        g.adapter_name = cfg.adapter.clone();
    }
    let mut c = std::process::Command::new("netsh");
    c.args(["interface", "ipv4", "set", "subinterface", &cfg.adapter, "mtu=1400", "store=active"]);
    let (code, out) = run_capture(&mut c);
    log_line(&format!("[{}] 设置 MTU 退出码={} {}", cfg.net, code, out));

    let udp = match UdpSocket::bind(("0.0.0.0", cfg.port)) {
        Ok(u) => u,
        Err(e) => {
            log_line(&format!("[{}] 绑定端口 {} 失败: {e}", cfg.net, cfg.port));
            set_note(&snap, &format!("绑定端口失败: {e}"));
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(format!("{e}"));
            }
            return;
        }
    };
    udp.set_nonblocking(false).ok();

    // 说明：早期实现用 WSAPoll 同时等 UDP 与唤醒口。现在改为「阻塞 recv + 唤醒包」
    // 模式（见下方 wake_tx），WSAPoll 相关代码已删除——留着只会让人误以为事件
    // 循环是基于 poll 的。

    let sup: SocketAddr = match cfg.supernode.to_socket_addrs().ok().and_then(|mut i| i.next()) {
        Some(a) => a,
        None => {
            set_note(&snap, "服务器地址无效");
            if let Ok(mut g) = snap.lock() {
                g.running = false;
            }
            return;
        }
    };

    // 唤醒口：Wintun 读到包时给本机 UDP 端口发 2 字节小包，让阻塞的 recv_from 立即返回
    let wake_tx = UdpSocket::bind("127.0.0.1:0").ok().and_then(|t| {
        t.connect(("127.0.0.1", cfg.port)).ok()?;
        Some(t)
    });

    // Wintun 读取线程（批量）
    let (tx_w, rx_w) = channel::<Vec<u8>>();
    {
        let w = wn.clone();
        let wk = wake_tx;
        let _ = std::thread::Builder::new().name("veyra-wintun".into()).spawn(move || loop {
            WINTUN_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let batch = w.recv_batch(500);
            let had = !batch.is_empty();
            for p in batch {
                if tx_w.send(p).is_err() {
                    return;
                }
            }
            if had {
                if let Some(t) = &wk {
                    let _ = t.send(b"\x00W");
                }
            }
        });
    }

    let mut peers: HashMap<u32, Peer> = HashMap::new();
    let mut my_id = 0u32;
    let mut my_vip = String::new();
    let mut owner = false;
    let mut last_reg = Instant::now() - Duration::from_secs(60);
    let mut last_snap = Instant::now();
    let mut pkt = vec![0u8; 4096];
    let mut my_name = cfg.name.clone();

    log_line(&format!("[{}] 启动 网卡={} 端口={}", cfg.net, cfg.adapter, cfg.port));
    set_note(&snap, "已连接，正在获取虚拟 IP…");

    let diag_at = Instant::now();
    let mut diag_prev: (u64, u64) = (0, 0);
    loop {
        LOOP_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = &mut diag_prev;
        let _ = diag_at;
        // 命令
        while let Ok(c) = rx.try_recv() {
            match c {
                Cmd::Kick(dev) => {
                    if owner {
                        if let Ok(b) = serde_json::to_vec(&Ctrl::Kick { device: dev }) {
                            let _ = udp.send_to(&b, sup);
                        }
                    }
                }
                Cmd::Unban(d) => {
                    if owner {
                        if let Ok(b) = serde_json::to_vec(&Ctrl::Unban { device: d }) {
                            let _ = udp.send_to(&b, sup);
                        }
                    }
                }
                Cmd::Rename(n) => {
                    my_name = n.clone();
                    if let Ok(b) = serde_json::to_vec(&Ctrl::Rename { name: n }) {
                        let _ = udp.send_to(&b, sup);
                    }
                }
                Cmd::Ping(id) => {
                    if let Some(p) = peers.get_mut(&id) {
                        let seq = p.ping_seq.wrapping_add(1);
                        p.ping_seq = seq;
                        let body = seq.to_be_bytes().to_vec();
                        if let Some(sealed) = P::seal(P::KIND_PING, my_id.max(1), &psk, &body) {
                            if let Some(a) = p.udp {
                                let _ = udp.send_to(&sealed, a);
                            }
                            let _ = udp.send_to(&P::wrap_route(p.id, &sealed), sup);
                            p.ping_sent = Some(Instant::now());
                            p.last_ping = Instant::now();
                        }
                    }
                }
                Cmd::Stop => {
                    if let Ok(mut g) = snap.lock() {
                        g.running = false;
                        g.note = "已断开".into();
                    }
                    return;
                }
            }
        }

        let now = Instant::now();
        if now.duration_since(last_reg) >= Duration::from_secs(2) {
            // 每次都用新的时间戳与 nonce，服务端才不会判为重放
            let jr = veyra_core::auth::build_join_request(
                &identity,
                &keys,
                &cfg.net,
                veyra_core::identity::now_secs(),
            );
            let m = Ctrl::Reg {
                proto: P::PROTO_VERSION,
                device: identity.device_code(),
                name: my_name.clone(),
                net: cfg.net.clone(),
                auth: Some(P::JoinAuth {
                    pubkey: hex::encode(jr.challenge.public_key),
                    ts: jr.challenge.timestamp,
                    nonce: hex::encode(jr.challenge.nonce),
                    proof: hex::encode(jr.password_proof),
                    sig: hex::encode(jr.signature),
                }),
                mode: "l3".into(),
                tcp_port: cfg.port + 1,
                create: true,
                locals: local_addrs(cfg.port),
                verify_key: if !net_exists {
                    Some(hex::encode(keys.verify_key))
                } else {
                    None
                },
                salt: if !net_exists { Some(salt_hex.clone()) } else { None },
            };
            if let Ok(b) = serde_json::to_vec(&m) {
                let _ = udp.send_to(&b, sup);
            }
            last_reg = now;
        }

        // 延迟探测（直发 + 中继）
        for p in peers.values_mut() {
            if let Some(t0) = p.ping_sent {
                if t0.elapsed() > Duration::from_secs(5) {
                    p.ping_sent = None;
                }
            }
            if p.last_ping.elapsed() >= Duration::from_secs(1) && p.ping_sent.is_none() {
                let seq = p.ping_seq.wrapping_add(1);
                p.ping_seq = seq;
                let body = seq.to_be_bytes().to_vec();
                if let Some(sealed) = P::seal(P::KIND_PING, my_id.max(1), &psk, &body) {
                    for la in &p.locals {
                        let _ = udp.send_to(&sealed, *la);
                    }
                    if let Some(a) = p.udp {
                        let _ = udp.send_to(&sealed, a);
                    }
                    let _ = udp.send_to(&P::wrap_route(p.id, &sealed), sup);
                    p.ping_sent = Some(Instant::now());
                }
                p.last_ping = now;
            }
        }

        // 本地 -> 隧道
        while let Ok(payload) = rx_w.try_recv() {
            if payload.len() < 20 {
                continue;
            }
            let sealed = match P::seal(P::KIND_DATA_L3, my_id.max(1), &psk, &payload) {
                Some(s) => s,
                None => continue,
            };
            let mut ids: Vec<u32> = Vec::new();
            if P::is_bcast(&payload) {
                ids.extend(peers.keys().copied());
            } else if let Some(d) = P::dst_ip(&payload) {
                for p in peers.values() {
                    if p.vip.parse::<Ipv4Addr>().ok().map(|x| x.octets()) == Some(d) {
                        ids.push(p.id);
                    }
                }
            }
            let fanout = ids.len() as u64;
            for id in ids {
                if let Some(p) = peers.get(&id) {
                    let direct = p.direct_until.map(|t| t > now).unwrap_or(false);
                    if direct {
                        if let Some(a) = p.udp {
                            if udp.send_to(&sealed, a).is_ok() {
                                continue;
                            }
                        }
                    }
                    let _ = udp.send_to(&P::wrap_route(id, &sealed), sup);
                }
            }
            // 一次局域网帧可能发给多个对端；按「发出去的份数」计数，
            // 与网卡上的实际出流量一致。
            sent_bytes.fetch_add(
                (payload.len() as u64).saturating_mul(fanout),
                std::sync::atomic::Ordering::Relaxed,
            );
        }

        // 隧道 -> 本地：阻塞等第一个包（最长 200ms，空闲几乎不耗 CPU），随后 1ms 超时批量收
        udp.set_read_timeout(Some(Duration::from_millis(200))).ok();
        let mut first_res = Some(udp.recv_from(&mut pkt));
        udp.set_read_timeout(Some(Duration::from_millis(1))).ok();
        {
        for _ in 0..128 {
        let r = first_res.take().unwrap_or_else(|| udp.recv_from(&mut pkt));
        match r {
            Ok((n, from)) => {
                if n == 2 && &pkt[..2] == b"\x00W" {
                    continue; // 唤醒包，不是数据
                }
                let data = &pkt[..n];
                if let Some((dest, inner)) = P::parse_route(data) {
                    if dest == my_id {
                        if let Some(f) = P::open(&psk, inner) {
                            match f.kind {
                                P::KIND_DATA | P::KIND_DATA_L3 => {
                                    // 只统计真实的数据面载荷，不含帧头与加密开销，
                                    // 这样界面上显示的「速度」与用户理解的流量一致。
                                    recv_bytes.fetch_add(
                                        f.body.len() as u64,
                                        std::sync::atomic::Ordering::Relaxed,
                                    );
                                    wn.send(&f.body);
                                }
                                P::KIND_PING => {
                                    if let Some(pong) = P::seal(P::KIND_PONG, my_id, &psk, &f.body) {
                                        let _ = udp.send_to(&P::wrap_route(f.src, &pong), sup);
                                    }
                                }
                                P::KIND_PONG => {
                                    if let Some(p) = peers.get_mut(&f.src) {
                                        if f.body.len() >= 8 {
                                            let seq = u64::from_be_bytes(f.body[..8].try_into().unwrap());
                                            if seq == p.ping_seq {
                                                if let Some(t0) = p.ping_sent.take() {
                                                    p.rtt = Some(t0.elapsed().as_secs_f64() * 1000.0);
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    continue;
                }
                if from == sup {
                    if let Ok(Ctrl::Peers { peers: list, your_id, your_vip, owner: o, err, banned, .. }) =
                        serde_json::from_slice::<Ctrl>(data)
                    {
                        if let Ok(mut g) = snap.lock() {
                            g.banned = banned;
                        }
                        if let Some(e) = err {
                            log_line(&format!("[{}] 服务端错误: {e}", cfg.net));
                            if let Ok(mut g) = snap.lock() {
                                g.err = Some(e.clone());
                                if e.contains("移出") {
                                    g.running = false;
                                    g.note = "已被房主移出网络".into();
                                }
                            }
                            if e.contains("移出") {
                                return;
                            }
                        }
                        if let Some(v) = your_vip {
                            if my_vip.is_empty() {
                                my_vip = v;
                                let mut c = std::process::Command::new("netsh");
                                c.args([
                                    "interface",
                                    "ip",
                                    "set",
                                    "address",
                                    &format!("name={}", cfg.adapter),
                                    "static",
                                    &my_vip,
                                    "255.255.255.0",
                                ]);
                                let (code, out) = run_capture(&mut c);
                                log_line(&format!(
                                    "[{}] 设置虚拟 IP {} 退出码={} {}",
                                    cfg.net, my_vip, code, out
                                ));
                                if code != 0 {
                                    // 失败重试一次（断电后网卡偶发未就绪）
                                    std::thread::sleep(std::time::Duration::from_millis(800));
                                    let mut c2 = std::process::Command::new("netsh");
                                    c2.args([
                                        "interface",
                                        "ip",
                                        "set",
                                        "address",
                                        &format!("name={}", cfg.adapter),
                                        "static",
                                        &my_vip,
                                        "255.255.255.0",
                                    ]);
                                    let (c2code, c2out) = run_capture(&mut c2);
                                    log_line(&format!(
                                        "[{}] 重试设置虚拟 IP 退出码={} {}",
                                        cfg.net, c2code, c2out
                                    ));
                                }
                                set_note(&snap, "已入网");
                            }
                        }
                        my_id = your_id;
                        owner = o;
                        sync_peers(&mut peers, &list);
                    }
                    continue;
                }
                // 直连来帧
                if let Some(f) = P::open(&psk, data) {
                    if f.src != my_id {
                        if let Some(p) = peers.get_mut(&f.src) {
                            p.udp = Some(from);
                        }
                        match f.kind {
                            P::KIND_DATA | P::KIND_DATA_L3 => {
                                wn.send(&f.body);
                            }
                            P::KIND_PING => {
                                if let Some(pong) = P::seal(P::KIND_PONG, my_id, &psk, &f.body) {
                                    let _ = udp.send_to(&pong, from);
                                }
                            }
                            P::KIND_PONG => {
                                if let Some(p) = peers.get_mut(&f.src) {
                                    p.direct_until = Some(Instant::now() + Duration::from_secs(8));
                                    if f.body.len() >= 8 {
                                        let seq = u64::from_be_bytes(f.body[..8].try_into().unwrap());
                                        if seq == p.ping_seq {
                                            if let Some(t0) = p.ping_sent.take() {
                                                p.rtt = Some(t0.elapsed().as_secs_f64() * 1000.0);
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Err(_) => break,
        }
        }        }


        if last_snap.elapsed() >= Duration::from_millis(500) {
            if let Ok(mut g) = snap.lock() {
                g.my_vip = my_vip.clone();
                g.my_name = my_name.clone();
                g.owner = owner;
                g.peers = peers
                    .values()
                    .map(|p| PeerView {
                        id: p.id,
                        device: p.device.clone(),
                        name: p.name.clone(),
                        vip: p.vip.clone(),
                        rtt_ms: p.rtt.unwrap_or(-1.0),
                        direct: p.direct_until.map(|t| t > Instant::now()).unwrap_or(false),
                        owner: p.owner,
                    })
                    .collect();
                g.peers.sort_by(|a, b| a.vip.cmp(&b.vip));
            }
            last_snap = Instant::now();
        }
    }
}

fn sync_peers(peers: &mut HashMap<u32, Peer>, list: &[PeerInfo]) {
    let mut seen = Vec::new();
    for pi in list {
        seen.push(pi.id);
        let e = peers.entry(pi.id).or_insert_with(|| Peer {
            id: pi.id,
            device: pi.device.clone(),
            name: if pi.name.trim().is_empty() { pi.device.clone() } else { pi.name.clone() },
            vip: pi.vip.clone(),
            owner: pi.owner,
            locals: Vec::new(),
            udp: None,
            direct_until: None,
            rtt: None,
            ping_sent: None,
            ping_seq: 0,
            last_ping: Instant::now() - Duration::from_secs(30),
        });
        e.device = pi.device.clone();
        e.name = if pi.name.trim().is_empty() { pi.device.clone() } else { pi.name.clone() };
        e.vip = pi.vip.clone();
        e.owner = pi.owner;
        if let Ok(a) = pi.addr.parse::<SocketAddr>() {
            e.udp = Some(a);
        }
        e.locals = pi.locals.iter().filter_map(|x| x.parse::<SocketAddr>().ok()).collect();
    }
    peers.retain(|k, _| seen.contains(k));
}
