//! 组网引擎：Wintun + 打洞直连 + 中继回落 + 延迟测量 + 踢人/改名

use crate::protocol::{self as P, Ctrl, PeerInfo};
use crate::wintun::Wintun;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use veyra_core::forward_secrecy::{Ephemeral, HandshakeCtx, MacDir, SessionKeys};
use veyra_core::server_identity::{trust_on_first_use, PinnedServer};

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

    // ---------- 安全状态（用于界面如实展示，不猜测） ----------
    /// 本次连接观测到的服务端指纹（TOFU 首次获得或与固定值一致时才有值）
    pub server_fp: Option<String>,
    /// 是否真的启用了前向保密（服务端支持且用户没关）
    pub fs_enabled: bool,
    /// 已完成前向保密会话的对端数量
    ///
    /// 只有 >0 时数据面才真正使用会话密钥，界面据此显示「已启用」，
    /// 避免把「支持」说成「正在用」。
    pub fs_peers: usize,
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
    /// 已固定的服务端指纹。为空表示首次连接（TOFU）。
    pub fingerprint: Option<String>,
    /// 用户是否允许前向保密
    pub forward_secrecy: bool,
    /// 首次连接拿到指纹后的回调，用于把指纹写回配置
    pub on_new_fingerprint: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

pub struct Engine {
    pub snap: Arc<Mutex<Snapshot>>,
    cmd: Sender<Cmd>,
}

/// 一个对端的运行时状态。
///
/// 后半部分是前向保密握手所需的状态：临时密钥、对端临时公钥、
/// 派生出的会话密钥，以及「谁是发起方」（决定 MAC 里公钥顺序）。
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

    // ---------- 前向保密握手状态 ----------
    eph: Option<Ephemeral>,
    my_eph_pub: Option<[u8; 32]>,
    peer_eph_pub: Option<[u8; 32]>,
    session: Option<SessionKeys>,
    fs_initiator: bool,
    fs_started: Option<Instant>,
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

/// 帧收发端：独占 Wintun，或接入汇聚进程共享的那张网卡。
///
/// 大局域网只有一张网卡，多个网络进程通过 TCP 回环接入同一个汇聚进程。
/// 对上层来说两者接口一致，注册、加密、打洞逻辑都不用改。

// ---------------------------------------------------------------- 观测计数
// 与汇聚进程的 [stat] 对齐，用于判断帧丢在哪一段。
static E_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static E_SENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static E_RELAY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static E_DELIVER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn spawn_engine_stats(net: String) {
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        let mut last = (0u64, 0u64, 0u64, 0u64);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let cur = (
                E_IN.load(Ordering::Relaxed),
                E_SENT.load(Ordering::Relaxed),
                E_DELIVER.load(Ordering::Relaxed),
                E_RELAY.load(Ordering::Relaxed),
            );
            log_line(&format!(
                "[estat][{}] 5s 内: 读网卡 {} 发出 {} 交付网卡 {} 中继 {}",
                net, cur.0 - last.0, cur.1 - last.1, cur.2 - last.2, cur.3 - last.3
            ));
            last = cur;
        }
    });
}


/// 对端 VIP 集合不变时不重复上报（与 Linux 客户端同一策略）。
fn vips_changed(vips: &[String]) -> bool {
    static LAST: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    let m = LAST.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let mut cur: Vec<String> = vips.iter().filter(|v| !v.is_empty()).cloned().collect();
    cur.sort();
    cur.dedup();
    let mut g = match m.lock() {
        Ok(g) => g,
        Err(_) => return true,
    };
    if *g == cur {
        return false;
    }
    *g = cur;
    true
}

#[derive(Clone)]
enum FrameSink {
    Tun(std::sync::Arc<Wintun>),
    Bridge(std::sync::Arc<crate::lan::BridgeAny>),
}

impl FrameSink {
    fn send(&self, pkt: &[u8]) -> bool {
        match self {
            FrameSink::Tun(w) => w.send(pkt),
            FrameSink::Bridge(b) => b.send_frame(pkt).is_ok(),
        }
    }
}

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

// ---------------------------------------------------------------- 服务端身份验证

/// 验证服务端身份（Ed25519 挑战应答）。
///
/// 与 Linux 客户端 `src/client.rs` 的 `verify_server_identity` 行为一致：
///
/// * `pinned = Some(fp)` → 必须一致，否则判定为服务端被替换，拒绝连接
/// * `pinned = None` → TOFU：记录指纹并返回给调用方持久化
/// * 服务端不响应挑战 → 若已固定指纹则拒绝；否则告警后继续（兼容旧服务端）
///
/// 返回 `(可选的新指纹, 服务端声明的 fs 版本)`。
fn verify_server_identity(
    sup: SocketAddr,
    pinned: Option<&str>,
    timeout: Duration,
) -> Result<(Option<String>, u16), String> {
    use rand::RngCore;

    let sock = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| format!("绑定临时端口失败: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(|e| e.to_string())?;

    let mut nonce = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut nonce);

    let msg = Ctrl::ServerChallenge {
        nonce: hex::encode(nonce),
    };
    let body = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;

    // UDP 会丢包：实测同一个挑战第一次可能无应答、第二次立刻返回。
    // 只发一次就放弃会导致「有时连不上、有时正常」这种极难复现的故障，
    // 所以按固定间隔重发同一个 nonce（nonce 不变，服务端可安全重复应答）。
    let deadline = Instant::now() + timeout;
    let mut next_resend = Instant::now();
    let mut buf = [0u8; 8192];
    let reply = loop {
        if Instant::now() >= next_resend {
            let _ = sock.send_to(&body, sup);
            next_resend = Instant::now() + Duration::from_millis(800);
        }
        if Instant::now() >= deadline {
            return match pinned {
                Some(fp) => Err(format!(
                    "服务端未响应身份挑战，但本机已固定指纹 {fp}。\n\
                     拒绝连接：无法确认对面是不是那台服务器。"
                )),
                None => {
                    log_line("[warn] 服务端未响应身份挑战，无法验证服务端身份（建议升级服务端）");
                    Ok((None, 0))
                }
            };
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from == sup => {
                if let Ok(Ctrl::ServerChallengeReply {
                    public,
                    signature,
                    name,
                    fs_version,
                }) = serde_json::from_slice::<Ctrl>(&buf[..n])
                {
                    break (public, signature, name, fs_version);
                }
            }
            Ok(_) => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("接收身份挑战应答失败: {e}")),
        }
    };

    let (public_hex, sig_hex, server_name, fs_version) = reply;

    if public_hex.is_empty() || sig_hex.is_empty() {
        return match pinned {
            Some(_) => Err("服务端身份挑战应答为空，但本机已固定指纹，拒绝连接".into()),
            None => {
                log_line("[warn] 服务端身份挑战应答为空，跳过身份验证");
                Ok((None, 0))
            }
        };
    }

    let pubkey = hex::decode(&public_hex).map_err(|_| "服务端公钥不是合法 hex".to_string())?;
    if pubkey.len() != 32 {
        return Err(format!("服务端公钥长度错误: {}", pubkey.len()));
    }
    let mut public = [0u8; 32];
    public.copy_from_slice(&pubkey);

    let sig_raw = hex::decode(&sig_hex).map_err(|_| "服务端签名不是合法 hex".to_string())?;
    if sig_raw.len() != 64 {
        return Err(format!("服务端签名长度错误: {}", sig_raw.len()));
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&sig_raw);

    match pinned {
        Some(fp) => {
            let pin = PinnedServer::from_fingerprint(fp).map_err(|e| format!("{e}"))?;
            // 内部先验签再比指纹：只有签名合法且指纹一致才放行
            pin.verify_challenge(&public, &nonce, &server_name, &signature)
                .map_err(|e| format!("{e}"))?;
            log_line(&format!("[sup] 服务端身份已验证：{fp}"));
            Ok((None, fs_version))
        }
        None => {
            let pin = trust_on_first_use(&public).map_err(|e| format!("{e}"))?;
            let fp = pin.fingerprint.clone();
            log_line(&format!("[sup] 首次连接，已记录服务端指纹：{fp}"));
            Ok((Some(fp), fs_version))
        }
    }
}

// ---------------------------------------------------------------- 前向保密握手

/// 发起握手。已有会话或 3 秒内刚试过则跳过。
///
/// **只由设备码较小的一方发起**（tie-breaker）。
/// 否则双方会同时当发起方，互相覆盖对方的临时密钥，表现为
/// 「会话已建立」与「反向确认失败」无限交替。
fn fs_start(peer: &mut Peer, my_device: &str) -> Option<Ctrl> {
    if peer.session.is_some() {
        return None;
    }
    // 设备码是稳定且双方一致的标识，用它决定谁主动
    if my_device >= peer.device.as_str() {
        return None;
    }
    if let Some(t) = peer.fs_started {
        if t.elapsed() < Duration::from_secs(3) {
            return None;
        }
    }
    let eph = Ephemeral::generate();
    let pubkey = eph.public();
    let ctrl = Ctrl::FsInit {
        from: String::new(), // 服务端会改写为真实发送者
        to: peer.device.clone(),
        eph: hex::encode(pubkey),
    };
    peer.eph = Some(eph);
    peer.my_eph_pub = Some(pubkey);
    peer.peer_eph_pub = None;
    peer.session = None;
    peer.fs_initiator = true;
    peer.fs_started = Some(Instant::now());
    Some(ctrl)
}

/// 作为响应方收到 `FsInit`：生成临时密钥、派生会话、回 `FsResp`。
fn fs_on_init(
    peer: &mut Peer,
    net: &str,
    my_device: &str,
    peer_eph_hex: &str,
    data_key: &[u8; 32],
) -> Option<Ctrl> {
    let raw = hex::decode(peer_eph_hex).ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut peer_pub = [0u8; 32];
    peer_pub.copy_from_slice(&raw);

    // 收到对方的 FsInit：无论本端是否也在尝试发起，都以响应方身份处理。
    // 本端若正处在发起状态，先丢弃自己的临时密钥与半成品会话，
    // 否则两边各持一份临时密钥，MAC 永远对不上。
    let was_initiator = peer.fs_initiator;
    peer.fs_initiator = false;
    peer.fs_started = None;

    // 幂等：对方重发同一个 FsInit（例如 FsResp 丢了）时，必须复用已有的
    // 临时密钥重算同一个 FsResp，而不是新生成一对。
    // 否则对方随后发来的 FsConfirm 对应的是上一轮的密钥，必然校验失败，
    // 表现为「反向确认失败」反复出现、会话永远建不起来。
    if !was_initiator {
        if let (Some(existing), Some(prev_pub)) = (peer.eph.as_ref(), peer.peer_eph_pub) {
            if prev_pub == peer_pub {
                let my_pub = match peer.my_eph_pub {
                    Some(k) => k,
                    None => return None,
                };
                let ctx = HandshakeCtx::new(net, &peer.device, my_device);
                let keys = match existing.derive_session(&peer_pub, &ctx, data_key, false) {
                    Ok(k) => k,
                    Err(_) => return None,
                };
                let mac = keys
                    .handshake_mac(&ctx, &peer_pub, &my_pub, MacDir::Resp)
                    .ok()?;
                return Some(Ctrl::FsResp {
                    from: String::new(),
                    to: peer.device.clone(),
                    eph: hex::encode(my_pub),
                    mac: hex::encode(mac),
                });
            }
        }
    }
    peer.session = None;

    let eph = Ephemeral::generate();
    let my_pub = eph.public();
    let ctx = HandshakeCtx::new(net, &peer.device, my_device); // 对端是发起方

    let keys = match eph.derive_session(&peer_pub, &ctx, data_key, false) {
        Ok(k) => k,
        Err(e) => {
            log_line(&format!("[fs] 与 {} 派生会话失败: {e}", peer.device));
            return None;
        }
    };
    let mac = keys
        .handshake_mac(&ctx, &peer_pub, &my_pub, MacDir::Resp)
        .ok()?;

    peer.eph = Some(eph);
    peer.my_eph_pub = Some(my_pub);
    peer.peer_eph_pub = Some(peer_pub);
    peer.fs_initiator = false;
    // 先不启用：还要等对方的 FsConfirm 证明它也持有正确的口令
    peer.session = None;

    Some(Ctrl::FsResp {
        from: String::new(),
        to: peer.device.clone(),
        eph: hex::encode(my_pub),
        mac: hex::encode(mac),
    })
}

/// 作为发起方收到 `FsResp`：验 MAC，通过则建立会话并回 `FsConfirm`。
fn fs_on_resp(
    peer: &mut Peer,
    net: &str,
    my_device: &str,
    peer_eph_hex: &str,
    mac_hex: &str,
    data_key: &[u8; 32],
) -> Option<Ctrl> {
    let my_eph = peer.eph.as_ref()?;
    let my_pub = peer.my_eph_pub?;

    let raw = hex::decode(peer_eph_hex).ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut peer_pub = [0u8; 32];
    peer_pub.copy_from_slice(&raw);

    let mac_raw = hex::decode(mac_hex).ok()?;
    if mac_raw.len() != 32 {
        return None;
    }
    let mut got = [0u8; 32];
    got.copy_from_slice(&mac_raw);

    let ctx = HandshakeCtx::new(net, my_device, &peer.device); // 我是发起方
    let keys = my_eph.derive_session(&peer_pub, &ctx, data_key, true).ok()?;

    if !keys.verify_handshake_mac(&ctx, &my_pub, &peer_pub, MacDir::Resp, &got) {
        log_line(&format!(
            "[fs] 与 {} 握手 MAC 校验失败（口令不一致或遭中间人）",
            peer.device
        ));
        peer.eph = None;
        peer.my_eph_pub = None;
        peer.peer_eph_pub = None;
        peer.session = None;
        return None;
    }

    // 参数顺序固定为 (发起方, 响应方)。本端是发起方，所以是 (my_pub, peer_pub)。
    // 写成 (peer_pub, my_pub) 会让响应方验不过，表现为「反向确认失败」。
    let confirm = keys
        .handshake_mac(&ctx, &my_pub, &peer_pub, MacDir::Confirm)
        .ok()?;
    peer.peer_eph_pub = Some(peer_pub);
    peer.session = Some(keys);
    peer.fs_started = None;

    Some(Ctrl::FsConfirm {
        from: String::new(),
        to: peer.device.clone(),
        mac: hex::encode(confirm),
    })
}

/// 作为响应方收到 `FsConfirm`：验反向 MAC，通过后正式启用会话密钥。
fn fs_on_confirm(peer: &mut Peer, net: &str, my_device: &str, mac_hex: &str, data_key: &[u8; 32]) -> bool {
    let (Some(my_eph), Some(my_pub), Some(peer_pub)) =
        (peer.eph.as_ref(), peer.my_eph_pub, peer.peer_eph_pub)
    else {
        return false;
    };

    let mac_raw = match hex::decode(mac_hex) {
        Ok(r) if r.len() == 32 => r,
        _ => return false,
    };
    let mut got = [0u8; 32];
    got.copy_from_slice(&mac_raw);

    let ctx = HandshakeCtx::new(net, &peer.device, my_device); // 对端是发起方
    let keys = match my_eph.derive_session(&peer_pub, &ctx, data_key, false) {
        Ok(k) => k,
        Err(_) => return false,
    };
    if !keys.verify_handshake_mac(&ctx, &peer_pub, &my_pub, MacDir::Confirm, &got) {
        log_line(&format!("[fs] 与 {} 的反向确认失败", peer.device));
        peer.session = None;
        return false;
    }
    peer.session = Some(keys);
    true
}

/// 选出发送用的密钥：与该校对端已建立会话就用会话密钥，否则回落到长期密钥。
///
/// 「是否已完成握手」是按对端判断的，所以旧客户端（从不发起握手）始终走 psk，
/// 不会因为这次改动而失去互通性。
fn tx_key<'a>(peer: Option<&'a Peer>, psk: &'a [u8; 32]) -> &'a [u8; 32] {
    match peer.and_then(|p| p.session.as_ref()) {
        Some(s) => &s.session,
        None => psk,
    }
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

    // 服务端身份验证要在谈网络名与密码之前做完。
    // 顺序很重要：先确认对面是谁，再交出口令派生的密钥材料。
    let (new_fp, fs_supported) = match verify_server_identity(
        sup_pre,
        cfg.fingerprint.as_deref(),
        Duration::from_secs(5),
    ) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("服务端身份验证失败: {e}");
            log_line(&format!("[{}] {msg}", cfg.net));
            set_note(&snap, &msg);
            if let Ok(mut g) = snap.lock() {
                g.running = false;
                g.err = Some(msg);
            }
            return;
        }
    };
    if let Some(fp) = new_fp.clone() {
        if let Some(cb) = cfg.on_new_fingerprint.as_ref() {
            cb(fp.clone());
        }
    }
    if let Ok(mut g) = snap.lock() {
        g.server_fp = cfg
            .fingerprint
            .clone()
            .or(new_fp)
            .or_else(|| g.server_fp.clone());
    }

    // 服务端不支持前向保密时自动降级，但要记在快照里让界面如实显示。
    let fs_enabled = cfg.forward_secrecy && fs_supported > 0;
    if cfg.forward_secrecy && fs_supported == 0 {
        log_line(&format!(
            "[{}] 服务端未声明支持前向保密（fs_version=0），本网络将使用长期密钥",
            cfg.net
        ));
    }
    if let Ok(mut g) = snap.lock() {
        g.fs_enabled = fs_enabled;
    }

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

    // 设了 VEYRA_LAN_PORT 就接入汇聚进程，与其它网络共用一张网卡；
    // 否则维持原来的独占 Wintun。
    // 默认走「进程内单网卡多网络」：
    // 旧的一网络一网卡模式只给适配器配 /24，而全局虚拟 IP 分散在各个 /24 里，
    // 导致跨网段根本不可达。因此默认必须是共享网卡（/10）。
    //
    //   VEYRA_LAN_PORT 有值  -> 连接外部汇聚进程（兼容旧部署）
    //   VEYRA_LAN_LEGACY=1   -> 强制旧的独占网卡模式（仅排障用）
    let legacy = std::env::var("VEYRA_LAN_LEGACY")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    let lan_inproc = std::env::var("VEYRA_LAN_PORT").is_err() && !legacy;
    let bridge_port = std::env::var("VEYRA_LAN_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok());
    let bridged = bridge_port.is_some() || lan_inproc;
    let adapter_name = std::env::var("VEYRA_LAN_ADAPTER").unwrap_or_else(|_| "VeyraLan".to_string());
    let sink = match (bridge_port, lan_inproc) {
        (Some(_), _) | (None, true) => match crate::lan::BridgeAny::connect(&cfg.net, &adapter_name) {
            Ok(b) => {
                log_line(&format!("[{}] 已并入共享网卡", cfg.net));
                FrameSink::Bridge(std::sync::Arc::new(b))
            }
            Err(e) => {
                log_line(&format!("[{}] 接入汇聚进程失败: {e}", cfg.net));
                set_note(&snap, &format!("接入共享网卡失败: {e}"));
                if let Ok(mut g) = snap.lock() {
                    g.running = false;
                    g.err = Some(format!("{e}"));
                }
                return;
            }
        },
        (None, false) => match Wintun::create(&cfg.adapter) {
            Ok(w) => FrameSink::Tun(std::sync::Arc::new(w)),
            Err(e) => {
                log_line(&format!("[{}] 创建网卡失败: {e}", cfg.net));
                set_note(&snap, &format!("创建网卡失败: {e}"));
                if let Ok(mut g) = snap.lock() {
                    g.running = false;
                    g.err = Some(format!("{e}"));
                    g.adapter_name = cfg.adapter.clone();
                }
                return;
            }
        },
    };
    // 桥接模式下地址要配到共享网卡上，掩码用大一统的 /10
    let active_adapter: String = if bridged {
        std::env::var("VEYRA_LAN_ADAPTER").unwrap_or_else(|_| "VeyraLan".to_string())
    } else {
        cfg.adapter.clone()
    };
    let vip_mask: &str = if bridged { "255.192.0.0" } else { "255.255.255.0" };

    log_line(&format!("[{}] 网卡已创建", cfg.net));
    if let Ok(mut g) = snap.lock() {
        g.adapter_name = cfg.adapter.clone();
    }
    if matches!(sink, FrameSink::Tun(_)) {
        let mut c = std::process::Command::new("netsh");
        c.args(["interface", "ipv4", "set", "subinterface", &cfg.adapter, "mtu=1400", "store=active"]);
        let (code, out) = run_capture(&mut c);
        log_line(&format!("[{}] 设置 MTU 退出码={} {}", cfg.net, code, out));
    }

    spawn_engine_stats(cfg.net.clone());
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
        let sk = sink.clone();
        let wk = wake_tx;
        let _ = std::thread::Builder::new().name("veyra-wintun".into()).spawn(move || loop {
            WINTUN_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut had = false;
            match &sk {
                FrameSink::Tun(w) => {
                    let batch = w.recv_batch(500);
                    had = !batch.is_empty();
                    for p in batch {
                        if tx_w.send(p).is_err() {
                            return;
                        }
                    }
                }
                FrameSink::Bridge(b) => {
                    let mut buf = vec![0u8; 65536];
                    match b.recv_frame(&mut buf) {
                        Ok(n) => {
                            had = true;
                            E_IN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if tx_w.send(buf[..n].to_vec()).is_err() {
                                return;
                            }
                        }
                        _ => std::thread::sleep(std::time::Duration::from_millis(1)),
                    }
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
                client_ver: env!("CARGO_PKG_VERSION").to_string(),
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
                // 封包密钥按**对端**选择：只有与该对端完成了前向保密握手才用
                // 会话密钥，否则回落到长期密钥。因此旧的/不支持的客户端仍能互通。
                let sealed = {
                    let p = match peers.get(&id) {
                        Some(p) => p,
                        None => continue,
                    };
                    let key = tx_key(Some(p), &psk);
                    match P::seal(P::KIND_DATA_L3, my_id.max(1), key, &payload) {
                        Some(s) => s,
                        None => continue,
                    }
                };
                if let Some(p) = peers.get(&id) {
                    let direct = p.direct_until.map(|t| t > now).unwrap_or(false);
                    if direct {
                        if let Some(a) = p.udp {
                            if udp.send_to(&sealed, a).is_ok() {
                        E_SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                continue;
                            }
                        }
                    }
                    if udp.send_to(&P::wrap_route(id, &sealed), sup).is_ok() {
                        E_SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    E_RELAY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
                        // 按报文头里的发送者挑密钥。src 在头部是明文且被 AAD 绑定，
                        // 改动会导致解密失败，所以可以安全地先读它再选密钥。
                        let sess: Option<[u8; 32]> = P::peek_src(inner)
                            .and_then(|s| peers.get(&s))
                            .and_then(|p| p.session.as_ref())
                            .map(|s| s.session);
                        if let Some(f) = P::open_either(sess.as_ref(), &psk, inner) {
                            match f.kind {
                                P::KIND_DATA | P::KIND_DATA_L3 => {
                                    // 只统计真实的数据面载荷，不含帧头与加密开销，
                                    // 这样界面上显示的「速度」与用户理解的流量一致。
                                    recv_bytes.fetch_add(
                                        f.body.len() as u64,
                                        std::sync::atomic::Ordering::Relaxed,
                                    );
                                    if sink.send(&f.body) {
                    E_DELIVER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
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
                            // 有些错误重试一万次也不会好。之前只判了「移出」，
                            // 结果密码错误的设备每 2 秒重试一次，把服务端的
                            // 拒绝计数刷到上万，还占着网络槽位。
                            // 这类致命错误必须停止重试并退出，让用户去改密码。
let fatal = is_fatal_server_error(&e);
                            if let Ok(mut g) = snap.lock() {
                                g.err = Some(e.clone());
                                if fatal {
                                    g.running = false;
                                    g.note = fatal_hint(&e);
                                }
                            }
                            if fatal {
                                return;
                            }
                        }
                        if let Some(v) = your_vip {
                            if my_vip.is_empty() {
                                my_vip = v.clone();
                                // 告诉汇聚进程我是谁，否则它无法把单播路由到我
                                if let FrameSink::Bridge(b) = &sink {
                                    let _ = b.set_vip(&my_vip);
                                    log_line(&format!("[{}] 共享网卡地址 {}", cfg.net, my_vip));
                                }
                                let mut c = std::process::Command::new("netsh");
                                c.args([
                                    "interface",
                                    "ip",
                                    "set",
                                    "address",
                                    &format!("name={}", active_adapter),
                                    "static",
                                    &my_vip,
                                    vip_mask,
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
                                        &format!("name={}", active_adapter),
                                        "static",
                                        &my_vip,
                                        vip_mask,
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
                    // 把本网络所有对端的虚拟地址也报给汇聚进程：
                    // 只报自己的话，发往远端设备的帧会被当未知单播丢弃
                    if let FrameSink::Bridge(b) = &sink {
                        let vips: Vec<String> = list.iter().map(|pi| pi.vip.clone()).collect();
                        if vips_changed(&vips) {
                            for v in vips.iter().filter(|v| !v.is_empty()) {
                                let _ = b.set_vip(v);
                            }
                        }
                    }

                        // ---------- 前向保密：对还没建会话的对端发起握手 ----------
                        if fs_enabled && my_id != 0 {
                            for p in peers.values_mut() {
                                if let Some(ctrl) = fs_start(p, &cfg.device) {
                                    if let Ok(b) = serde_json::to_vec(&ctrl) {
                                        let _ = udp.send_to(&b, sup);
                                    }
                                }
                            }
                        }
                    }
                    // 握手报文由服务端原样转发，是**独立**的 Ctrl 消息，
                    // 与上面的 Peers 不是同一个包，所以要再解析一次。
                    if let Ok(ctrl) = serde_json::from_slice::<Ctrl>(data) {
                        match ctrl {
                            Ctrl::FsInit { from, eph, .. } => {
                                if fs_enabled {
                                    if let Some(p) = peers.values_mut().find(|p| p.device == from) {
                                        if let Some(reply) =
                                            fs_on_init(p, &cfg.net, &cfg.device, &eph, &psk)
                                        {
                                            if let Ok(b) = serde_json::to_vec(&reply) {
                                                let _ = udp.send_to(&b, sup);
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
                            Ctrl::FsResp { from, eph, mac, .. } => {
                                if fs_enabled {
                                    if let Some(p) = peers.values_mut().find(|p| p.device == from) {
                                        if let Some(reply) = fs_on_resp(
                                            p,
                                            &cfg.net,
                                            &cfg.device,
                                            &eph,
                                            &mac,
                                            &psk,
                                        ) {
                                            if let Ok(b) = serde_json::to_vec(&reply) {
                                                let _ = udp.send_to(&b, sup);
                                            }
                                            log_line(&format!(
                                                "[fs] 与 {} 的前向保密会话已建立",
                                                p.device
                                            ));
                                        }
                                    }
                                }
                                continue;
                            }
                            Ctrl::FsConfirm { from, mac, .. } => {
                                if fs_enabled {
                                    if let Some(p) = peers.values_mut().find(|p| p.device == from) {
                                        if fs_on_confirm(p, &cfg.net, &cfg.device, &mac, &psk) {
                                            log_line(&format!(
                                                "[fs] 与 {} 的前向保密会话已确认",
                                                p.device
                                            ));
                                        }
                                    }
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                // 直连来帧
                let sess_direct: Option<[u8; 32]> = P::peek_src(data)
                    .and_then(|s| peers.get(&s))
                    .and_then(|p| p.session.as_ref())
                    .map(|s| s.session);
                if let Some(f) = P::open_either(sess_direct.as_ref(), &psk, data) {
                    if f.src != my_id {
                        if let Some(p) = peers.get_mut(&f.src) {
                            p.udp = Some(from);
                        }
                        match f.kind {
                            P::KIND_DATA | P::KIND_DATA_L3 => {
                                if sink.send(&f.body) {
                    E_DELIVER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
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
                // 只有当确实有对端完成握手时，界面才能说「前向保密正在生效」
                g.fs_peers = peers.values().filter(|p| p.session.is_some()).count();
            }
            last_snap = Instant::now();
        }
    }
}

/// 判断服务端错误是否属于「重试也不会好」的致命错误。
///
/// 这类错误必须停止重试并退出，否则会：
///   * 每 2 秒刷一次拒绝日志，把服务端的拒绝计数刷到上万
///   * 一直占着网络槽位，让房主看到幽灵成员
///
/// 判据是错误文本（服务端下发的 err 字段），因此这里集中处理，
/// 避免每处调用各写一遍 contains 而漏掉某个分支。
fn is_fatal_server_error(e: &str) -> bool {
    e.contains("移出")
        || e.contains("踢出")
        || e.contains("密码错误")
        || e.contains("网络不存在")
        || e.contains("upgrade_required")
        || e.contains("版本")
        || e.contains("server_outdated")
}

/// 致命错误对应的界面提示。
fn fatal_hint(e: &str) -> String {
    if e.contains("移出") || e.contains("踢出") {
        "已被房主移出网络".to_string()
    } else if e.contains("密码错误") {
        "网络密码错误，已停止重试".to_string()
    } else if e.contains("网络不存在") {
        "网络不存在，已停止重试".to_string()
    } else if e.contains("版本") || e.contains("upgrade_required") || e.contains("server_outdated") {
        "客户端与服务端协议版本不匹配，已停止重试".to_string()
    } else {
        format!("无法连接：{e}")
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
            eph: None,
            my_eph_pub: None,
            peer_eph_pub: None,
            session: None,
            fs_initiator: false,
            fs_started: None,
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

#[cfg(test)]
mod fatal_tests {
    use super::*;

    /// 密码错误、被移出、协议不匹配这些必须判定为致命：
    /// 重试一万次也不会变好，只会刷爆服务端拒绝计数。
    #[test]
    fn 致命错误必须识别出来() {
        let cases = [
            "网络密码错误",
            "已被房主移出网络",
            "网络不存在",
            "客户端版本过旧，请升级到 1.0.0 或更高版本",
            "upgrade_required",
            "server_outdated",
        ];
        for c in cases {
            assert!(is_fatal_server_error(c), "应判为致命: {c}");
        }
    }

    /// 临时性错误不能被当成致命，否则网络抖动一次就永久断开。
    #[test]
    fn 临时错误不应判为致命() {
        let cases = [
            "服务端繁忙，请稍后重试",
            "网络已满",
            "", 
            "注册频率超限",
        ];
        for c in cases {
            assert!(!is_fatal_server_error(c), "不应判为致命: {c}");
        }
    }

    /// 提示文案要能区分原因，用户才知道该改密码还是该升级。
    #[test]
    fn 致命错误提示可区分原因() {
        assert!(fatal_hint("网络密码错误").contains("密码"));
        assert!(fatal_hint("已被房主移出网络").contains("移出"));
        assert!(fatal_hint("网络不存在").contains("不存在"));
        assert!(fatal_hint("upgrade_required").contains("版本"));
        // 未归类的致命错误也要给出可读文案，不能是空串
        assert!(!fatal_hint("未知错误").is_empty());
    }
}
