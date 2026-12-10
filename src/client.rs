//! Veyra 客户端（Linux）：网络接入 + 三档链路 + 本地控制接口

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, ToSocketAddrs, TcpStream, UdpSocket};
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use veyra_core::auth::build_join_request;
use veyra_core::forward_secrecy::{Ephemeral, HandshakeCtx, MacDir, SessionKeys};
use veyra_core::identity::DeviceIdentity;
use veyra_core::kdf::{self, NetworkParams};
use veyra_core::server_identity::{trust_on_first_use, PinnedServer};

use crate::msgs::{Ctrl, JoinAuth, PeerInfo, PROTO_VERSION};
use crate::tap;
use crate::wire;

/// 设备本地状态。
///
/// 1.0.0 起设备身份是 **Ed25519 私钥**，`device` 只是由公钥派生出的展示码。
/// 私钥单独存在 `identity.key` 里，权限 0600，与这个文件分开，
/// 避免把可执行/可分享的配置文件误传出去时泄露私钥。
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct DeviceFile {
    /// 设备码（由公钥派生，展示用；不再是身份本身）
    #[serde(default)]
    pub device: String,
    pub name: String,
    /// 兼容 0.7.8 的旧字段：迁移时用于识别「旧设备码」
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_device: Option<String>,
}

#[derive(Serialize, Clone, Default)]
pub struct PeerView {
    pub id: u32,
    pub device: String,
    pub name: String,
    pub vip: String,
    pub mode: String,
    pub owner: bool,
    pub rtt_ms: f64,
    pub direct: bool,
}

#[derive(Serialize, Clone, Default)]
pub struct Snapshot {
    pub running: bool,
    pub net: String,
    pub my_name: String,
    pub my_device: String,
    pub my_vip: String,
    pub owner: bool,
    pub peers: Vec<PeerView>,
    pub err: Option<String>,
    pub kicked: bool,
    #[serde(default)]
    pub banned: Vec<String>,
    /// 提示信息（如"有新版本"）
    #[serde(default)]
    pub note: String,
}

pub enum Cmd {
    Kick(String),
    Unban(String),
    Rename(String),
    Stop,
}

struct Peer {
    id: u32,
    device: String,
    name: String,
    vip: String,
    mode: String,
    owner: bool,
    udp: Option<SocketAddr>,
    locals: Vec<SocketAddr>,
    direct_until: Option<Instant>,
    rtt: Option<f64>,
    ping_sent: Option<Instant>,
    ping_seq: u64,
    last_ping: Instant,

    // ---------- 前向保密握手状态 ----------
    /// 本端为这个对端生成的临时密钥（发起方或响应方都持有自己的）
    eph: Option<Ephemeral>,
    /// 本端临时公钥，用于确定 MAC 里两个公钥的先后顺序
    my_eph_pub: Option<[u8; 32]>,
    /// 对端临时公钥（收到后才可派生）
    peer_eph_pub: Option<[u8; 32]>,
    /// 派生好的会话密钥。握手完成且双方 MAC 都验过后才有值。
    session: Option<SessionKeys>,
    /// 本端是否为这次握手的发起方（决定 MAC 的公钥顺序）
    fs_initiator: bool,
    /// 上一次发起握手的时间，用于限速重试
    fs_started: Option<Instant>,
}

impl Peer {
    /// 数据面该用哪把密钥。
    ///
    /// 握手完成 → 会话密钥（前向保密）；否则回落到长期 `data_key`。
    /// 回落路径是必要的：握手要几轮往返，期间的数据不能丢。
    fn data_key(&self, legacy: &[u8; 32]) -> [u8; 32] {
        match &self.session {
            Some(s) => s.session,
            None => *legacy,
        }
    }
}

fn device_path() -> String {
    if let Ok(p) = std::env::var("VEYRA_DEVICE_FILE") {
        return p;
    }
    if std::path::Path::new("/etc/veyra").exists() {
        "/etc/veyra/device.json".to_string()
    } else {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        format!("{home}/.config/veyra/device.json")
    }
}

/// 客户端配置文件路径（与 device.json 同目录）。
///
/// 用于持久化「已固定的服务端指纹」和普通节点参数。与 device.json 分开是因为
/// 后者含设备身份，权限更严（0600），而这个文件可以被同组读取。
fn client_cfg_path() -> String {
    let d = device_path();
    std::path::Path::new(&d)
        .parent()
        .map(|p| p.join("client.toml").to_string_lossy().into_owned())
        .unwrap_or_else(|| "/tmp/veyra-client.toml".to_string())
}

/// 私钥文件路径：与 device.json 同目录，但单独存放。
fn identity_key_path() -> String {
    // 多实例/多设备测试：身份私钥路径跟随 VEYRA_DEVICE_FILE 一起变，
    // 否则两个实例会派生同一个设备码（设备码来自公钥，不是设备文件）
    if let Ok(p) = std::env::var("VEYRA_DEVICE_FILE") {
        if !p.trim().is_empty() {
            return format!("{}.identity", p.trim());
        }
    }
    let d = device_path();
    let dir = std::path::Path::new(&d)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    dir.join("identity.key").to_string_lossy().to_string()
}

/// 加载或生成设备身份密钥。
///
/// Linux 的凭据保护说明：文件权限 0600，属主为运行用户。没有系统级密钥库时
/// 这是合理的降级方案，但它**不能**防御 root 或被攻破的同用户进程。
/// 部署文档里明确写出这一限制。
pub fn load_identity() -> DeviceIdentity {
    let p = identity_key_path();
    if let Ok(raw) = std::fs::read(&p) {
        if raw.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(&raw);
            return DeviceIdentity::from_secret_bytes(seed);
        }
    }
    let id = DeviceIdentity::generate();
    if let Some(dir) = std::path::Path::new(&p).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 先以 0600 创建再写入，避免中间态被读到
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&p)
        {
            let _ = f.write_all(&id.secret_bytes());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::write(&p, id.secret_bytes());
    }
    id
}

pub fn load_device() -> DeviceFile {
    let identity = load_identity();
    let code = identity.device_code();
    let p = device_path();

    if let Ok(s) = std::fs::read_to_string(&p) {
        if let Ok(mut d) = serde_json::from_str::<DeviceFile>(&s) {
            // 迁移：旧版 device.json 里的设备码不是公钥派生的，
            // 保留到 legacy_device 里仅供展示，真正的身份改用公钥。
            if !d.device.is_empty() && d.device != code && d.legacy_device.is_none() {
                d.legacy_device = Some(d.device.clone());
            }
            let changed = d.device != code;
            d.device = code;
            if d.name.trim().is_empty() {
                d.name = hostname();
                if d.name.is_empty() {
                    d.name = d.device.clone();
                }
            }
            if changed {
                save_device(&d);
            }
            return d;
        }
    }
    let mut d = DeviceFile {
        device: code,
        name: hostname(),
        legacy_device: None,
    };
    if d.name.is_empty() {
        d.name = d.device.clone();
    }
    save_device(&d);
    d
}

pub fn save_device(d: &DeviceFile) {
    let p = device_path();
    if let Some(dir) = std::path::Path::new(&p).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(d) {
        let _ = std::fs::write(&p, s);
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 取本机各网卡的 IPv4（用于同局域网直连）
fn local_addrs(port: u16) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 通过不同目标探测出各出口 IP
    for probe in ["8.8.8.8:80", "114.114.114.114:80", "223.5.5.5:80"] {
        if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
            if s.connect(probe).is_ok() {
                if let Ok(a) = s.local_addr() {
                    let ip = a.ip();
                    if !ip.is_loopback() && !out.iter().any(|x| x.starts_with(&ip.to_string())) {
                        out.push(format!("{ip}:{port}"));
                    }
                }
            }
        }
    }
    out
}

fn mac6(b: &[u8], o: usize) -> [u8; 6] {
    let mut m = [0u8; 6];
    m.copy_from_slice(&b[o..o + 6]);
    m
}


/// TCP 转接器：对上层伪装成服务器（本地 UDP），底层走 TCP。
/// 用于 UDP 回包被防火墙丢弃的机器（如 NAT 后 + ufw 默认 DROP）。
fn tcp_shim(sup: SocketAddr, client_addr: SocketAddr) -> std::io::Result<SocketAddr> {
    use std::io::{Read, Write};

    let hub = UdpSocket::bind("127.0.0.1:0")?;      // 客户端眼中的“服务器”
    let fake_sup = hub.local_addr()?;
    hub.set_nonblocking(true)?;

    std::thread::spawn(move || {
        let mut conn: Option<TcpStream> = None;
        let mut rbuf: Vec<u8> = Vec::new();
        let mut pkt = vec![0u8; 65535];
        let mut last_try = Instant::now() - Duration::from_secs(10);

        loop {
            // 未连接则重连
            if conn.is_none() && last_try.elapsed() >= Duration::from_secs(2) {
                last_try = Instant::now();
                if let Ok(t) = TcpStream::connect_timeout(&sup, Duration::from_secs(5)) {
                    t.set_nodelay(true).ok();
                    t.set_nonblocking(true).ok();
                    conn = Some(t);
                }
            }

            // 客户端 -> TCP
            while let Ok((n, _)) = hub.recv_from(&mut pkt) {
                if let Some(t) = conn.as_mut() {
                    let mut hdr = (n as u32).to_be_bytes().to_vec();
                    hdr.extend_from_slice(&pkt[..n]);
                    if t.write_all(&hdr).is_err() {
                        conn = None;
                        break;
                    }
                }
            }

            // TCP -> 客户端（带 4 字节长度前缀）
            if let Some(t) = conn.as_mut() {
                let mut tmp = [0u8; 16384];
                loop {
                    match t.read(&mut tmp) {
                        Ok(0) => {
                            conn = None;
                            break;
                        }
                        Ok(k) => rbuf.extend_from_slice(&tmp[..k]),
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            conn = None;
                            break;
                        }
                    }
                    while rbuf.len() >= 4 {
                        let len = u32::from_be_bytes([rbuf[0], rbuf[1], rbuf[2], rbuf[3]]) as usize;
                        if len == 0 || len > 65536 || rbuf.len() < 4 + len {
                            break;
                        }
                        let frame: Vec<u8> = rbuf[4..4 + len].to_vec();
                        rbuf.drain(..4 + len);
                        let _ = hub.send_to(&frame, client_addr);
                    }
                }
            }

            std::thread::sleep(Duration::from_millis(2));
        }
    });

    Ok(fake_sup)
}

/// 向服务端查询网络公开参数（盐）。
///
/// 盐是 Argon2id 的公开输入，必须先拿到才能派生密钥，所以注册前先问一次。
/// 返回 `(salt_hex, exists, server_proto)`。
fn fetch_net_info(
    udp: &UdpSocket,
    sup: SocketAddr,
    net: &str,
    timeout: Duration,
) -> Result<(String, bool, u16)> {
    let m = Ctrl::NetInfo { net: net.to_string() };
    let b = serde_json::to_vec(&m)?;
    udp.send_to(&b, sup)?;

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() >= deadline {
            anyhow::bail!("查询网络参数超时（服务端无响应）");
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

/// 向服务端索取身份挑战应答并验证。
///
/// # 为什么在派生密钥**之前**做
///
/// 派生密钥需要网络名与密码，而这两样正是最不该交给陌生服务器的东西。
/// 所以顺序是：先确认「对面是我要连的那台服务器」，再谈网络名。
///
/// # 指纹策略
///
/// * `pinned = None` → TOFU：接受并把公钥写回配置，下次比对。
/// * `pinned = Some(fp)` → 必须一致，否则 `ServerMismatch`（`Fatal`，不重试）。
///
/// 返回 `(可选的新指纹, 服务端支持的 fs 版本)`。只有 TOFU 时第一项是 `Some`。
fn verify_server_identity(
    udp: &UdpSocket,
    sup: SocketAddr,
    pinned: Option<&str>,
    timeout: Duration,
) -> Result<(Option<String>, u16)> {
    use rand::RngCore;
    let mut nonce = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut nonce);

    let m = Ctrl::ServerChallenge { nonce: hex::encode(nonce) };
    let b = serde_json::to_vec(&m)?;

    // UDP 会丢包：实测同一个挑战第一次可能无应答、第二次立刻返回。
    // 只发一次就放弃会造成「有时连得上、有时连不上」的偶发故障，
    // 因此按固定间隔重发同一个 nonce（服务端可安全重复应答）。
    let deadline = Instant::now() + timeout;
    let mut next_resend = Instant::now();
    let mut buf = [0u8; 8192];
    let reply = loop {
        if Instant::now() >= next_resend {
            let _ = udp.send_to(&b, sup);
            next_resend = Instant::now() + Duration::from_millis(800);
        }
        if Instant::now() >= deadline {
            // 服务端不支持身份挑战（0.7.x 或非 Veyra 服务端）。
            // 这不一定是错误：如果用户没有固定指纹，我们就无从验证，
            // 此时明确告知风险后继续，而不是直接拒绝——否则会破坏
            // 「连到还没升级的服务端」这个合理场景。
            if pinned.is_some() {
                anyhow::bail!(
                    "服务端未响应身份挑战，但本机已固定指纹 {}。\n\
                     拒绝连接：无法验证对面是不是那台服务器。",
                    pinned.unwrap_or("")
                );
            }
            eprintln!("[warn] 服务端未响应身份挑战，无法验证服务端身份（建议升级服务端）");
            return Ok((None, 0));
        }
        match udp.recv_from(&mut buf) {
            Ok((n, from)) if from == sup => {
                if let Ok(Ctrl::ServerChallengeReply { public, signature, name, fs_version }) =
                    serde_json::from_slice::<Ctrl>(&buf[..n])
                {
                    break (public, signature, name, fs_version);
                }
            }
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    };

    let (public_hex, sig_hex, server_name, fs_version) = reply;

    // 空应答表示服务端拒绝了挑战（nonce 非法等）
    if public_hex.is_empty() || sig_hex.is_empty() {
        if pinned.is_some() {
            anyhow::bail!("服务端身份挑战应答为空，但本机已固定指纹，拒绝连接");
        }
        eprintln!("[warn] 服务端身份挑战应答为空，跳过身份验证");
        return Ok((None, 0));
    }

    let pubkey = hex::decode(&public_hex).context("服务端公钥不是合法 hex")?;
    if pubkey.len() != 32 {
        anyhow::bail!("服务端公钥长度错误：{}", pubkey.len());
    }
    let mut public = [0u8; 32];
    public.copy_from_slice(&pubkey);

    let sig_raw = hex::decode(&sig_hex).context("服务端签名不是合法 hex")?;
    if sig_raw.len() != 64 {
        anyhow::bail!("服务端签名长度错误：{}", sig_raw.len());
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&sig_raw);

    match pinned {
        Some(fp) => {
            let pin = PinnedServer::from_fingerprint(fp)?;
            // verify_challenge 内部先验签再比指纹
            pin.verify_challenge(&public, &nonce, &server_name, &signature)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("[sup] 服务端身份已验证：{fp}");
            Ok((None, fs_version))
        }
        None => {
            // TOFU：接受并返回指纹供调用方持久化
            let pin = trust_on_first_use(&public)?;
            let fp = pin.fingerprint.clone();
            println!("[sup] 首次连接，已记录服务端指纹：{fp}");
            println!("      下次连接会比对；如指纹变化会拒绝连接。");
            Ok((Some(fp), fs_version))
        }
    }
}

/// 发起前向保密握手：生成本端临时密钥并构造 `FsInit`。
///
/// 返回要发给服务端（由它转给对端）的报文。若该对端已有会话或正在握手中
/// （3 秒内发过），返回 `None`，避免每轮循环都重发。
fn fs_start(peer: &mut Peer, net: &str, my_device: &str) -> Option<Ctrl> {
    if peer.session.is_some() {
        return None;
    }
    // 只由设备码较小的一方主动发起（tie-breaker）。
    // 否则双方会同时当发起方、互相覆盖临时密钥，表现为
    // 「会话已建立」与「反向确认失败」无限交替。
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
    let _ = net;
    Some(ctrl)
}

/// 处理收到的 `FsInit`：生成自己的临时密钥，派生会话，回 `FsResp`。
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

    // 收到 FsInit：无条件以响应方身份处理。本端若正在发起，
    // 先丢弃自己的临时密钥与半成品会话，避免两边各持一份导致 MAC 对不上。
    let was_initiator = peer.fs_initiator;
    peer.fs_initiator = false;
    peer.fs_started = None;

    // 幂等：对方重发同一个 FsInit（FsResp 丢失时会发生）必须复用已有临时密钥，
    // 重新生成会让对方随后的 FsConfirm 对不上，表现为「反向确认失败」无限循环。
    if !was_initiator {
        if let (Some(existing), Some(prev_pub)) = (peer.eph.as_ref(), peer.peer_eph_pub) {
            if prev_pub == peer_pub {
                let my_pub = peer.my_eph_pub?;
                let ctx = HandshakeCtx::new(net, &peer.device, my_device);
                let keys = existing.derive_session(&peer_pub, &ctx, data_key, false).ok()?;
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
            eprintln!("[fs] 与 {} 派生会话失败: {e}", peer.device);
            return None;
        }
    };
    let mac = keys.handshake_mac(&ctx, &peer_pub, &my_pub, MacDir::Resp).ok()?;

    peer.eph = Some(eph);
    peer.my_eph_pub = Some(my_pub);
    peer.peer_eph_pub = Some(peer_pub);
    peer.fs_initiator = false;
    // 先不算完成：还要等对方的 FsConfirm 证明它也有正确的 data_key
    peer.session = None;

    Some(Ctrl::FsResp {
        from: String::new(),
        to: peer.device.clone(),
        eph: hex::encode(my_pub),
        mac: hex::encode(mac),
    })
}

/// 处理收到的 `FsResp`：验 MAC，通过则建立会话并回 `FsConfirm`。
fn fs_on_resp(
    peer: &mut Peer,
    net: &str,
    my_device: &str,
    peer_eph_hex: &str,
    mac_hex: &str,
    data_key: &[u8; 32],
) -> Option<Ctrl> {
    // 必须是我发起的握手，且本地临时密钥还在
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
        eprintln!("[fs] 与 {} 握手 MAC 校验失败（口令不一致或遭中间人）", peer.device);
        peer.eph = None;
        peer.my_eph_pub = None;
        peer.peer_eph_pub = None;
        peer.session = None;
        return None;
    }

    // 会话建立；反向确认让对端也确认我持有正确的 data_key
    // 参数顺序固定为 (发起方, 响应方)。本端是发起方，所以是 (my_pub, peer_pub)。
    // 写成 (peer_pub, my_pub) 会让响应方验不过，表现为「反向确认失败」。
    let confirm = keys.handshake_mac(&ctx, &my_pub, &peer_pub, MacDir::Confirm).ok()?;
    peer.peer_eph_pub = Some(peer_pub);
    peer.session = Some(keys);
    peer.fs_started = None;

    Some(Ctrl::FsConfirm {
        from: String::new(),
        to: peer.device.clone(),
        mac: hex::encode(confirm),
    })
}

/// 处理收到的 `FsConfirm`：验反向 MAC，通过后正式启用会话密钥。
fn fs_on_confirm(
    peer: &mut Peer,
    net: &str,
    my_device: &str,
    mac_hex: &str,
    data_key: &[u8; 32],
) -> bool {
    // 我是响应方：peer 是发起方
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
    // 反向 MAC：覆盖 (responder_pub, initiator_pub)
    if !keys.verify_handshake_mac(&ctx, &peer_pub, &my_pub, MacDir::Confirm, &got) {
        eprintln!("[fs] 与 {} 的反向确认失败", peer.device);
        peer.session = None;
        return false;
    }
    peer.session = Some(keys);
    true
}


/// 帧收发端：直连网卡，或接入汇聚进程共享的那张网卡。
///
/// 大局域网只有一张网卡，多个网络进程通过 Unix 数据报接入同一个汇聚进程。
/// 对上层来说两者接口一致，所以注册、加密、打洞逻辑完全不用改。
#[cfg(unix)]
enum Sink {
    Tap(tap::TapDevice),
    Bridge(crate::lan::Bridge),
}

#[cfg(unix)]
impl Sink {
    fn send_frame(&mut self, frame: &[u8]) -> Result<()> {
        match self {
            Sink::Tap(d) => d.send_frame(frame).map_err(Into::into),
            Sink::Bridge(b) => b.send_frame(frame).map_err(Into::into),
        }
    }
    fn recv_frame(&mut self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Sink::Tap(d) => d.recv_frame(buf).map_err(Into::into),
            Sink::Bridge(b) => b.recv_frame(buf).map_err(Into::into),
        }
    }
    fn fd(&self) -> i32 {
        match self {
            Sink::Tap(d) => d.fd(),
            Sink::Bridge(b) => b.fd(),
        }
    }
    fn is_l3(&self) -> bool {
        match self {
            Sink::Tap(d) => d.mode == tap::Mode::L3,
            Sink::Bridge(_) => true,
        }
    }
    fn name(&self) -> &str {
        match self {
            Sink::Tap(d) => &d.name,
            Sink::Bridge(b) => b.tap_name(),
        }
    }
    /// 掩码前缀：独占网卡按网络划 /24；共享网卡用大一统的 /10
    /// 设置底层是否非阻塞。桥接端本就非阻塞，只有独占网卡需要。
    fn set_nonblocking(&self, on: bool) -> Result<()> {
        match self {
            Sink::Tap(d) => d.set_nonblocking(on),
            Sink::Bridge(_) => Ok(()),
        }
    }
    fn prefix(&self) -> u8 {
        match self {
            Sink::Tap(_) => 24,
            Sink::Bridge(_) => 10,
        }
    }
}

pub fn run(cfg: &crate::config::Config, net: &str, password: &str, create: bool) -> Result<()> {
    let dev_file = load_device();
    let identity = load_identity();

    let mode = cfg.tap_mode();
    // 设了 VEYRA_LAN_SOCK 就接入汇聚进程，与其它网络共用一张网卡；
    // 否则保持原来的独占网卡行为，向后兼容。
    let mut dev = match std::env::var("VEYRA_LAN_SOCK") {
        Ok(sock) if !sock.trim().is_empty() => {
            let b = crate::lan::Bridge::connect(std::path::Path::new(sock.trim()), net)?;
            Sink::Bridge(b)
        }
        _ => Sink::Tap(tap::TapDevice::open(&cfg.node.tap, mode)?),
    };
    let mtu = cfg.node.mtu;
    if let Sink::Tap(_) = dev {
        tap::up(dev.name(), mtu)?;
        // 必须非阻塞：主循环用 poll 同时等「网卡」与「UDP」，
        // 网卡若是阻塞读，进程会卡在等网卡上，永远处理不到服务端的回复，
        // 表现就是「KDF 完成后拿不到虚拟 IP」。
        dev.set_nonblocking(true)?;
        println!("[tap] {} ({:?}) 已起 mtu={}", dev.name(), mode, mtu);
    }

    let udp = UdpSocket::bind(("0.0.0.0", cfg.node.port))?;
    udp.set_nonblocking(true)?;
    wire::tune_socket(&udp, 8 * 1024 * 1024);
    let mut sup: SocketAddr = cfg.supernode.addr.to_socket_addrs()?.next().context("supernode 地址无效")?;
    println!("[sup] {sup}  网络={net}  设备={}", dev_file.device);

    // 先验证服务端身份，再谈网络名与密码。
    // 一次 join 若经过中继/多路径，sup 可能变；只在首次确认即可。
    let (new_fp, fs_supported) = verify_server_identity(
        &udp,
        sup,
        cfg.supernode.fingerprint.as_deref(),
        Duration::from_secs(5),
    )?;
    if let Some(fp) = new_fp {
        // TOFU 成功：把指纹写回配置文件，下次连接就会比对
        let mut cfg2 = cfg.clone();
        cfg2.supernode.fingerprint = Some(fp.clone());
        match cfg2.save(&client_cfg_path()) {
            Ok(()) => println!("[sup] 指纹已保存到配置，下次连接自动比对"),
            Err(e) => eprintln!("[warn] 指纹保存失败（下次仍会 TOFU）: {e}"),
        }
    }

    // 取网络盐 -> Argon2id 派生 -> 得到 verify_key（交给服务端）与 data_key（只留本地）
    let (salt_hex, exists, server_proto) = fetch_net_info(&udp, sup, net, Duration::from_secs(5))?;
    if server_proto < PROTO_VERSION {
        anyhow::bail!(
            "服务端协议版本为 {server_proto}，本客户端需要 {PROTO_VERSION}，请升级服务端"
        );
    }
    if !exists && !create {
        anyhow::bail!("网络不存在（如需创建请加 --create）");
    }
    // 网络还不存在时，用随机盐；创建成功后服务端会保存它
    let exists_at_start = exists;
    let salt_hex = if exists && !salt_hex.is_empty() {
        salt_hex
    } else {
        hex::encode(kdf::gen_salt())
    };
    let salt = {
        let raw = hex::decode(&salt_hex).context("服务端返回的盐不是合法 hex")?;
        if raw.len() != kdf::SALT_LEN {
            anyhow::bail!("服务端返回的盐长度非法");
        }
        let mut s = [0u8; kdf::SALT_LEN];
        s.copy_from_slice(&raw);
        s
    };
    let keys = kdf::derive_keys(net, password, &salt, NetworkParams::DEFAULT)
        .map_err(|e| anyhow::anyhow!("密钥派生失败: {e}"))?;
    let psk = keys.data_key;
    // 是否启用前向保密。服务端不支持时（fs_supported == 0）自动降级，
    // 否则会一直发握手报文而对方永远不回。
    let fs_enabled = cfg.supernode.forward_secrecy && fs_supported > 0;
    if cfg.supernode.forward_secrecy && fs_supported == 0 {
        eprintln!("[warn] 服务端不支持前向保密握手，本次会话使用长期密钥加密");
    } else if fs_enabled {
        println!("[fs] 前向保密已启用（X25519 + HKDF，会话级密钥）");
    } else {
        eprintln!("[warn] 配置已关闭前向保密，本次使用长期密钥加密");
    }
    println!("[kdf] Argon2id 派生完成（协议 v{}）", PROTO_VERSION);

    // 共享状态（给控制接口用）
    let snap = Arc::new(Mutex::new(Snapshot {
        running: true,
        net: net.to_string(),
        my_name: dev_file.name.clone(),
        my_device: dev_file.device.clone(),
        ..Default::default()
    }));
    let (tx_cmd, rx_cmd): (Sender<Cmd>, Receiver<Cmd>) = channel();
    spawn_control(&snap, tx_cmd);

    // 指定的 TCP 模式：直接把服务器地址换成 TCP 转接器
    let force_tcp = std::env::var("VEYRA_TCP").map(|v| v == "1").unwrap_or(false);
    let mut tcp_mode = false;
    if force_tcp {
        let ca = udp.local_addr()?;
        match tcp_shim(sup, ca) {
            Ok(fake) => {
                println!("[net] TCP 模式（经 {sup} 转发）");
                sup = fake;
                tcp_mode = true;
            }
            Err(e) => eprintln!("[net] TCP 转接启动失败: {e}"),
        }
    }
    let mut reasm = Reasm::default();
    let mut reg_sent_at: Option<Instant> = None;
    let started_at = Instant::now();

    // 每天检查一次新版本（不阻塞、不自动安装）
    {
        let s3 = snap.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(15));
            if let Some(v) = crate::update::check_daily() {
                println!("[veyra] 发现新版本 {v}，运行 `veyra upgrade` 升级");
                if let Ok(mut g) = s3.lock() {
                    g.note = format!("发现新版本 {v}，运行: veyra upgrade");
                }
            }
        });
    }
    let mut peers: HashMap<u32, Peer> = HashMap::new();
    let mut my_id = 0u32;
    let mut my_vip = String::new();
    let mut owner = false;
    let mut mac_table: HashMap<[u8; 6], u32> = HashMap::new();
    let mut buf = vec![0u8; 65536];
    let mut pkt = vec![0u8; 4096];
    let mut last_reg = Instant::now() - Duration::from_secs(60);
    let mut last_snap = Instant::now();

    loop {
        // 控制命令
        while let Ok(c) = rx_cmd.try_recv() {
            match c {
                Cmd::Kick(d) => {
                    if owner {
                        let m = Ctrl::Kick { device: d };
                        if let Ok(b) = serde_json::to_vec(&m) {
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
                Cmd::Stop => {
                    println!("[veyra] 退出该网络");
                    return Ok(());
                }
                Cmd::Rename(n) => {
                    let m = Ctrl::Rename { name: n.clone() };
                    if let Ok(b) = serde_json::to_vec(&m) {
                        let _ = udp.send_to(&b, sup);
                    }
                    let mut d = load_device();
                    d.name = n.clone();
                    save_device(&d);
                }
            }
        }

        let now = Instant::now();
        if now.duration_since(last_reg) >= Duration::from_secs(2) {
            // 每次注册都用新的时间戳和 nonce，服务端才不会当成重放
            let jr = build_join_request(&identity, &keys, net, veyra_core::identity::now_secs());
            let m = Ctrl::Reg {
                proto: PROTO_VERSION,
                client_ver: env!("CARGO_PKG_VERSION").to_string(),
                device: dev_file.device.clone(),
                name: dev_file.name.clone(),
                net: net.to_string(),
                auth: Some(JoinAuth {
                    pubkey: hex::encode(jr.challenge.public_key),
                    ts: jr.challenge.timestamp,
                    nonce: hex::encode(jr.challenge.nonce),
                    proof: hex::encode(jr.password_proof),
                    sig: hex::encode(jr.signature),
                }),
                mode: if mode == tap::Mode::L3 { "l3".into() } else { "l2".into() },
                tcp_port: cfg.node.port + 1,
                create,
                locals: local_addrs(cfg.node.port),
                // 只有创建网络时才提交验证密钥和盐
                verify_key: if create && !exists_at_start {
                    Some(hex::encode(keys.verify_key))
                } else {
                    None
                },
                salt: if create && !exists_at_start {
                    Some(salt_hex.clone())
                } else {
                    None
                },
            };
            if let Ok(b) = serde_json::to_vec(&m) {
                let _ = udp.send_to(&b, sup);
            }
            last_reg = now;
        }

        // 测延迟 + 推进前向保密握手
        for p in peers.values_mut() {
            // 探测超时未回则重置，避免再也不发
            if let Some(t0) = p.ping_sent {
                if t0.elapsed() > Duration::from_secs(5) {
                    p.ping_sent = None;
                }
            }

            // 前向保密握手：没有会话就（限速地）发起一次。
            // 握手报文走服务端转发，因此即便双方都在 NAT 后也能完成。
            if fs_enabled && my_id != 0 {
                if let Some(msg) = fs_start(p, net, &dev_file.device) {
                    if let Ok(b) = serde_json::to_vec(&msg) {
                        let _ = udp.send_to(&b, sup);
                    }
                }
            }

            if p.last_ping.elapsed() >= Duration::from_secs(2) && p.ping_sent.is_none() {
                let seq = p.ping_seq.wrapping_add(1);
                p.ping_seq = seq;
                let body = seq.to_be_bytes().to_vec();
                // 用该对端的会话密钥（若已建立）加密探测，否则回落长期密钥
                let pk = p.data_key(&psk);
                if let Ok(sealed) = wire::seal(wire::KIND_PING, my_id.max(1), &pk, &body) {
                    // 先试局域网地址（同网段可直连，不经过服务端）
                    for la in &p.locals {
                        let _ = udp.send_to(&sealed, *la);
                    }
                    if let Some(a) = p.udp {
                        let _ = udp.send_to(&sealed, a);
                    }
                    let _ = udp.send_to(&wire::wrap_route(p.id, &sealed), sup);
                    if p.ping_sent.is_none() {
                        p.ping_sent = Some(Instant::now());
                    }
                }
                p.last_ping = now;
            }
        }

        // TAP -> 隧道
        let mut tapped = 0;
        loop {
            match dev.recv_frame(&mut buf) {
                Ok(n) if n >= 20 => {
                    tapped += 1;
                    let mut targets: Vec<(u32, u8, Vec<u8>)> = Vec::new();
                    if mode == tap::Mode::L3 {
                        let bcast = wire::is_bcast_ip(&buf[..n]);
                        let ids: Vec<u32> = if bcast {
                            peers.keys().copied().collect()
                        } else if let Some(d) = wire::dst_ip(&buf[..n]) {
                            let vip = format!("{}.{}.{}.{}", d[0], d[1], d[2], d[3]);
                            peers.values().filter(|p| p.vip == vip).map(|p| p.id).collect()
                        } else {
                            vec![]
                        };
                        for id in ids {
                            targets.push((id, wire::KIND_DATA_L3, buf[..n].to_vec()));
                        }
                    } else {
                        // L2 模式：先处理 ARP 请求。
                        //
                        // 对端在 L3 模式下没有真实以太网地址，本机内核为了给对端
                        // VIP 发包会先发 ARP 请求。如果没有代理应答，ARP 永远解析
                        // 不出来，L2 ↔ L3 就完全不通（表现为 ping 超时、TCP 卡在
                        // 握手前）。这里由我们替对端回答，把对端 VIP 映射到一个
                        // 合成 MAC，后续数据帧就能按 mac_table 正常投递。
                        if let Some((smac, _sip, tip)) = wire::parse_arp_request(&buf[..n]) {
                            let tip_str = format!("{}.{}.{}.{}", tip[0], tip[1], tip[2], tip[3]);
                            if let Some(owner) = peers.values().find(|p| p.vip == tip_str) {
                                let reply_mac = wire::synthetic_mac(owner.id);
                                let my_mac =
                                    wire::iface_mac(dev.name()).unwrap_or([2, 0, 0, 0, 0, 1]);
                                let reply = wire::arp_reply(
                                    my_mac, reply_mac, tip, smac, _sip,
                                );
                                let _ = dev.send_frame(&reply);
                                // 记住映射，之后发往该 MAC 的帧直接走隧道
                                mac_table.insert(reply_mac, owner.id);
                                continue;
                            }
                        }
                        let dst = mac6(&buf, 0);
                        let flood = wire::is_broadcast_or_multicast(&dst);
                        if flood {
                            for p in peers.values() {
                                if let Some(ip) = wire::eth_to_ip(&buf[..n]) {
                                    targets.push((p.id, wire::KIND_DATA_L3, ip.to_vec()));
                                }
                            }
                        } else if let Some(id) = mac_table.get(&dst).copied() {
                            targets.push((id, wire::KIND_DATA, buf[..n].to_vec()));
                        }
                    }
                    for (id, kind, payload) in targets {
                        // 密钥按**对端**选：与该对端完成前向保密握手后就用会话密钥。
                        // 旧对端不发起握手，因此始终走 psk，互通性不受影响。
                        let key: [u8; 32] = peers
                            .get(&id)
                            .and_then(|p| p.session.as_ref())
                            .map(|s| s.session)
                            .unwrap_or(psk);
                        if let Ok(sealed) = wire::seal(kind, my_id.max(1), &key, &payload) {
                            let direct = peers.get(&id).and_then(|p| p.direct_until).map(|t| t > now).unwrap_or(false);
                            if direct {
                                if let Some(a) = peers.get(&id).and_then(|p| p.udp) {
                                    let _ = udp.send_to(&sealed, a);
                                    continue;
                                }
                            }
                            let _ = udp.send_to(&wire::wrap_route(id, &sealed), sup);
                        }
                    }
                    if tapped >= 128 {
                        break;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if let Some(io) = e.downcast_ref::<std::io::Error>() {
                        if io.kind() == std::io::ErrorKind::WouldBlock {
                            break;
                        }
                    }
                    break;
                }
            }
        }

        // 隧道 -> TAP
        for _ in 0..256 {
            match udp.recv_from(&mut pkt) {
                Ok((n, from)) => {
                    let data = &pkt[..n];
                    if let Some((dest, inner)) = wire::parse_route(data) {
                        if dest == my_id {
                            let sess: Option<[u8; 32]> = wire::peek_src(inner)
                        .and_then(|s| peers.get(&s))
                        .and_then(|p| p.session.as_ref())
                        .map(|s| s.session);
                    if let Some(f) = wire::open_either(sess.as_ref(), &psk, inner) {
                                if f.kind == wire::KIND_PING {
                                    if let Ok(pong) = wire::seal(wire::KIND_PONG, my_id, &psk, &f.body) {
                                        let _ = udp.send_to(&wire::wrap_route(f.src, &pong), sup);
                                    }
                                } else if f.kind == wire::KIND_PONG {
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
                                } else if f.kind == wire::KIND_PING {
                                    if let Ok(pong) = wire::seal(wire::KIND_PONG, my_id, &psk, &f.body) {
                                        let _ = udp.send_to(&wire::wrap_route(f.src, &pong), sup);
                                    }
                                } else {
                                    deliver(&mut dev, &mut mac_table, &f);
                                }
                            }
                        }
                        continue;
                    }
                    if from == sup {
                        let owned = defrag(&mut reasm, data);
                        let data: &[u8] = match &owned {
                            Some(v) => v.as_slice(),
                            None => &[],   // 分片未收齐
                        };
                        if data.is_empty() {
                            continue;
                        }
                        if let Ok(Ctrl::Peers { peers: list, your_id, your_vip, owner: o, err, .. }) =
                            serde_json::from_slice::<Ctrl>(data)
                        {
                            if let Some(e) = err {
                                eprintln!("[sup] {e}");
                                let mut s = snap.lock().unwrap();
                                s.err = Some(e.clone());
                                if e.contains("移出") {
                                    s.kicked = true;
                                }
                                drop(s);
                                if e.contains("移出") {
                                    println!("[sup] 已被移出网络，退出");
                                    return Ok(());
                                }
                                if e.contains("密码错误") || e.contains("网络不存在") {
                                    println!("[sup] {e}，退出");
                                    return Ok(());
                                }
                            }
                            if let Some(v) = your_vip {
                                if my_vip.is_empty() {
                                    my_vip = v;
                                    let _ = tap::add_addr(dev.name(), &format!("{my_vip}/{}", dev.prefix()));
                                    // 告诉汇聚进程我是谁，否则它无法把单播路由到我
                                    if let Sink::Bridge(b) = &dev {
                                        let _ = b.set_vip(&my_vip);
                                    }
                                    println!("[tap] 虚拟 IP {my_vip}");
                                }
                            }
                            // 把本网络里所有对端的虚拟地址也报给汇聚进程：
                            // 只报自己的话，汇聚只知道本机成员，发往远端设备的
                            // 帧会被当成未知单播丢弃，跨主机就不通。
                            if let Sink::Bridge(b) = &dev {
                                let vips: Vec<String> =
                                    list.iter().map(|pi| pi.vip.clone()).collect();
                                if vips_changed(&vips) {
                                    for v in vips.iter().filter(|v| !v.is_empty()) {
                                        let _ = b.set_vip(v);
                                    }
                                }
                            }
                            my_id = your_id;
                            owner = o;
                            if let Ok(Ctrl::Peers { banned, .. }) =
                                serde_json::from_slice::<Ctrl>(data)
                            {
                                if let Ok(mut g) = snap.lock() {
                                    g.banned = banned;
                                }
                            }
                            sync_peers(&mut peers, &list);
                        }
                        // ---------- 前向保密握手报文 ----------
                        match serde_json::from_slice::<Ctrl>(data) {
                            Ok(Ctrl::FsInit { from, eph, .. }) => {
                                if fs_enabled {
                                    // 找发起方。对方可能在我收到 Peers 之前就发来了，
                                    // 此时 peers 里还没有它——用设备码反查一次。
                                    if let Some(p) =
                                        peers.values_mut().find(|p| p.device == from)
                                    {
                                        if let Some(reply) = fs_on_init(
                                            p,
                                            net,
                                            &dev_file.device,
                                            &eph,
                                            &psk,
                                        ) {
                                            if let Ok(b) = serde_json::to_vec(&reply) {
                                                let _ = udp.send_to(&b, sup);
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
                            Ok(Ctrl::FsResp { from, eph, mac, .. }) => {
                                if fs_enabled {
                                    if let Some(p) =
                                        peers.values_mut().find(|p| p.device == from)
                                    {
                                        if let Some(reply) = fs_on_resp(
                                            p,
                                            net,
                                            &dev_file.device,
                                            &eph,
                                            &mac,
                                            &psk,
                                        ) {
                                            if let Ok(b) = serde_json::to_vec(&reply) {
                                                let _ = udp.send_to(&b, sup);
                                            }
                                            println!(
                                                "[fs] 与 {} 的前向保密会话已建立",
                                                p.device
                                            );
                                        }
                                    }
                                }
                                continue;
                            }
                            Ok(Ctrl::FsConfirm { from, mac, .. }) => {
                                if fs_enabled {
                                    if let Some(p) =
                                        peers.values_mut().find(|p| p.device == from)
                                    {
                                        if fs_on_confirm(
                                            p,
                                            net,
                                            &dev_file.device,
                                            &mac,
                                            &psk,
                                        ) {
                                            println!(
                                                "[fs] 与 {} 的前向保密会话已确认",
                                                p.device
                                            );
                                        }
                                    }
                                }
                                continue;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    let sess_d: Option<[u8; 32]> = wire::peek_src(data)
                        .and_then(|s| peers.get(&s))
                        .and_then(|p| p.session.as_ref())
                        .map(|s| s.session);
                    if let Some(f) = wire::open_either(sess_d.as_ref(), &psk, data) {
                        if f.src != my_id {
                            if let Some(p) = peers.get_mut(&f.src) {
                                p.udp = Some(from);
                            }
                            if f.kind == wire::KIND_PING {
                                // 直连来的 PING：直接原路回 PONG，让对方确认双向可用
                                if let Ok(pong) = wire::seal(wire::KIND_PONG, my_id, &psk, &f.body) {
                                    let _ = udp.send_to(&pong, from);
                                }
                            } else if f.kind == wire::KIND_PONG {
                                // 收到直连 PONG：直连双向验证通过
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
                            } else if f.kind == wire::KIND_DATA || f.kind == wire::KIND_DATA_L3 {
                                deliver(&mut dev, &mut mac_table, &f);
                            }
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        // 每 1s 刷新共享快照
        if last_snap.elapsed() >= Duration::from_secs(1) {
            let mut s = snap.lock().unwrap();
            s.my_vip = my_vip.clone();
            s.owner = owner;
            s.peers = peers
                .values()
                .map(|p| PeerView {
                    id: p.id,
                    device: p.device.clone(),
                    name: p.name.clone(),
                    vip: p.vip.clone(),
                    mode: p.mode.clone(),
                    owner: p.owner,
                    rtt_ms: p.rtt.unwrap_or(-1.0),
                    direct: p.direct_until.map(|t| t > now).unwrap_or(false),
                })
                .collect();
            s.peers.sort_by_key(|p| p.vip.clone());
            drop(s);
            last_snap = Instant::now();
        }

        // UDP 12 秒没拿到 IP → 自动切 TCP（UDP 回包被拦的机器）
        if !tcp_mode && my_vip.is_empty() && started_at.elapsed() > Duration::from_secs(12) {
            match tcp_shim(sup, udp.local_addr()?) {
                Ok(fake) => {
                    println!("[net] UDP 收不到回复，自动切换 TCP 模式");
                    sup = fake;
                    tcp_mode = true;
                    last_reg = Instant::now() - Duration::from_secs(60);
                    if let Ok(mut g) = snap.lock() {
                        g.err = None;
                    }
                    reg_sent_at = None;
                }
                Err(e) => eprintln!("[net] TCP 切换失败: {e}"),
            }
        }

        // 注册后 10 秒仍未拿到 VIP 且无错误 → 明确提示（多为 UDP 被拦）
        if my_vip.is_empty() && last_reg.elapsed() < Duration::from_secs(3) {
            reg_sent_at = Some(Instant::now());
        }
        if let Some(t0) = reg_sent_at {
            if my_vip.is_empty() && t0.elapsed() > Duration::from_secs(10) {
                if let Ok(mut g) = snap.lock() {
                    if g.err.is_none() {
                        g.err = Some(format!("连不上服务器 {sup}（UDP 可能被防火墙拦截）"));
                    }
                }
                reg_sent_at = None;
            }
        }

        // 事件驱动：等网卡或 UDP 可读，最长 200ms。空闲时几乎不占 CPU
        {
            use std::os::unix::io::AsRawFd;
            let mut fds = [
                libc::pollfd { fd: dev.fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: udp.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            unsafe {
                libc::poll(fds.as_mut_ptr(), 2, 200);
            }
        }
    }
}


/// 对端 VIP 集合不变时不重复上报。
///
/// 服务端每约 2 秒下发一次对端列表，若每次都把整份地址表重报给汇聚进程，
/// 汇聚每收一条都要查表、加锁、打日志——这正是吞吐周期性抖动的来源。
fn vips_changed(vips: &[String]) -> bool {
    use std::sync::{Mutex, OnceLock};
    static LAST: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(Vec::new()));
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

fn deliver(dev: &mut Sink, mac_table: &mut HashMap<[u8; 6], u32>, f: &wire::Frame) {
    if dev.is_l3() {
        if f.kind == wire::KIND_DATA_L3 {
            let _ = dev.send_frame(&f.body);
        } else if let Some(ip) = wire::eth_to_ip(&f.body) {
            let _ = dev.send_frame(ip);
        }
        return;
    }
    if f.kind == wire::KIND_DATA_L3 {
        let mac = wire::synthetic_mac(f.src);
        let my = wire::iface_mac(dev.name()).unwrap_or([2, 0, 0, 0, 0, 1]);
        let _ = dev.send_frame(&wire::ip_to_eth(&f.body, mac, my));
        return;
    }
    if f.body.len() >= 14 {
        let src = mac6(&f.body, 6);
        mac_table.insert(src, f.src);
        let _ = dev.send_frame(&f.body);
    }
}

/// 若收到的是分片则重组，返回可解析的完整报文；分片未收齐返回 None
fn defrag(reasm: &mut Reasm, data: &[u8]) -> Option<Vec<u8>> {
    if let Ok(Ctrl::Chunk { s, n, d }) = serde_json::from_slice::<Ctrl>(data) {
        return reasm.push(s, n, &d);
    }
    Some(data.to_vec())
}

/// 控制消息重组器（服务端大报文分片）
#[derive(Default)]
pub struct Reasm {
    parts: Vec<Option<String>>,
    total: usize,
}

impl Reasm {
    /// 传入一片；凑齐了返回完整 JSON 字节，否则 None
    pub fn push(&mut self, s: usize, n: usize, d: &str) -> Option<Vec<u8>> {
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

fn sync_peers(peers: &mut HashMap<u32, Peer>, list: &[PeerInfo]) {
    let mut seen = Vec::new();
    for pi in list {
        seen.push(pi.id);
        let e = peers.entry(pi.id).or_insert_with(|| Peer {
            id: pi.id,
            device: pi.device.clone(),
            name: pi.name.clone(),
            vip: pi.vip.clone(),
            mode: pi.mode.clone(),
            owner: pi.owner,
            udp: None,
            locals: Vec::new(),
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
        e.name = pi.name.clone();
        e.vip = pi.vip.clone();
        e.mode = pi.mode.clone();
        e.owner = pi.owner;
        if let Ok(a) = pi.addr.parse::<SocketAddr>() {
            e.udp = Some(a);
        }
        e.locals = pi.locals.iter().filter_map(|x| x.parse::<SocketAddr>().ok()).collect();
    }
    peers.retain(|k, _| seen.contains(k));
}

/// 本地控制接口：/run/veyra.sock（或 /tmp）
fn spawn_control(snap: &Arc<Mutex<Snapshot>>, tx: Sender<Cmd>) {
    let path = std::env::var("VEYRA_SOCK").unwrap_or_else(|_| {
        if std::path::Path::new("/run").is_dir() {
            "/run/veyra.sock".to_string()
        } else {
            "/tmp/veyra.sock".to_string()
        }
    });
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[ctl] 绑定 {path} 失败: {e}");
            return;
        }
    };
    let snap = snap.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { continue };
            let snap = snap.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                if BufReader::new(s.try_clone().unwrap()).read_line(&mut line).is_err() {
                    return;
                }
                let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
                let cmd = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("status");
                let out = match cmd {
                    "status" => serde_json::to_string(&*snap.lock().unwrap()).unwrap_or_default(),
                    "kick" => {
                        let d = v.get("device").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let _ = tx.send(Cmd::Kick(d));
                        "{\"ok\":true}".to_string()
                    }
                    "leave" => {
                        let _ = tx.send(Cmd::Stop);
                        "{\"ok\":true}".to_string()
                    }
                    "unban" => {
                        let d = v.get("device").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let _ = tx.send(Cmd::Unban(d));
                        "{\"ok\":true}".to_string()
                    }
                    "rename" => {
                        let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        {
                            let mut g = snap.lock().unwrap();
                            g.my_name = n.clone();
                        }
                        let _ = tx.send(Cmd::Rename(n));
                        "{\"ok\":true}".to_string()
                    }
                    _ => "{\"err\":\"unknown cmd\"}".to_string(),
                };
                let _ = s.write_all(out.as_bytes());
                let _ = s.write_all(b"\n");
            });
        }
    });
}