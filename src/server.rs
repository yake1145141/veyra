//! Veyra supernode：网络管理 + 鉴权 + VIP 分配 + 中继（限速）+ 踢人 + 指标

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use veyra_core::auth::verify_join_request;
use veyra_core::identity::{device_code_from_public, now_secs, JoinChallenge, NonceCache};
use veyra_core::VeyraError;

use crate::msgs::{Ctrl, JoinAuth, PeerInfo, PROTO_VERSION};
use crate::wire;

/// 一个网络持久化的状态。
///
/// 1.0.0 的关键变化：
/// * `verify_key` 取代了明文 `auth` 证明。服务端只保存 HMAC 验证密钥，
///   **不保存密码，也永远拿不到数据密钥**。
/// * `salt` 是网络创建时随机生成的盐，客户端用它做 Argon2id 派生。
/// * `devices` 保存「设备码 → 公钥」绑定，用于防冒充与吊销。
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Network {
    /// 口令验证密钥（hex，32 字节）。不是密码，也不是数据密钥。
    #[serde(default)]
    pub verify_key: String,
    /// Argon2id 盐（hex，16 字节）
    #[serde(default)]
    pub salt: String,
    /// 本网络占用的 100.64.X.0/24 里的 X
    #[serde(default)]
    pub cidr: u8,
    /// 房主设备码
    pub owner: String,
    pub banned: HashSet<String>,
    /// 设备码 -> 虚拟 IP 末位（长期绑定）
    pub vip_of: HashMap<String, u8>,
    /// 设备身份登记：设备码 -> (公钥 hex, 是否吊销, 首次登记时间)
    #[serde(default)]
    pub devices: HashMap<String, DeviceEntry>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct DeviceEntry {
    /// 设备公钥（hex，32 字节）
    pub pubkey: String,
    /// 是否已被房主吊销
    #[serde(default)]
    pub revoked: bool,
    /// 首次登记时间（Unix 秒）
    #[serde(default)]
    pub first_seen: u64,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Persist {
    pub nets: HashMap<String, Network>,
}

struct Peer {
    id: u32,
    device: String,
    net: String,
    name: String,
    vip: String,
    mode: String,
    owner: bool,
    udp: Option<SocketAddr>,
    tcp: Option<TcpStream>,
    locals: Vec<String>,
    last: Instant,
}

struct Bucket {
    rate_bps: f64,
    tokens: f64,
    last: Instant,
    /// 桶容量（秒 × 速率），限制突发量
    burst_s: f64,
}

impl Bucket {
    fn new(mbps: f64, burst_s: f64) -> Self {
        let rate = mbps * 1_000_000.0 / 8.0;
        let burst = if burst_s > 0.0 { burst_s } else { 0.1 };
        Bucket {
            rate_bps: rate,
            tokens: rate * burst,
            last: Instant::now(),
            burst_s: burst,
        }
    }
    fn allow(&mut self, n: usize) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        let cap = self.rate_bps * self.burst_s;
        self.tokens = (self.tokens + dt * self.rate_bps).min(cap);
        if self.tokens >= n as f64 {
            self.tokens -= n as f64;
            true
        } else {
            false
        }
    }
}

/// 按来源 IP 的注册频率限制（固定窗口计数）。
///
/// 目的不是限速，而是挡住两类行为：
/// * 客户端 bug 导致的注册风暴（0.7.8 的 2 秒定时注册一旦网络抖动就会叠加）；
/// * 暴力猜测网络密码。
///
/// 用固定窗口而不是滑动窗口：实现简单、内存有界、误判代价可控。
struct RegLimiter {
    per_min: u32,
    /// IP -> (窗口起始分钟, 计数)
    hits: HashMap<std::net::IpAddr, (u64, u32)>,
    last_cleanup: Instant,
}

impl RegLimiter {
    fn new(per_min: u32) -> Self {
        RegLimiter { per_min, hits: HashMap::new(), last_cleanup: Instant::now() }
    }

    /// 返回 true 表示放行。
    fn allow(&mut self, ip: std::net::IpAddr, now_min: u64) -> bool {
        if self.per_min == 0 {
            return true;
        }
        // 定期清理旧窗口，避免长期运行时表无限增长
        if self.last_cleanup.elapsed() > Duration::from_secs(60) {
            self.last_cleanup = Instant::now();
            let cur = now_min;
            self.hits.retain(|_, (win, _)| cur.saturating_sub(*win) <= 2);
        }
        let e = self.hits.entry(ip).or_insert((now_min, 0));
        if e.0 != now_min {
            *e = (now_min, 0);
        }
        if e.1 >= self.per_min {
            return false;
        }
        e.1 += 1;
        true
    }
}

#[derive(Clone)]
pub struct Cfg {
    pub bind: String,
    // 说明：0.7.x 曾有 net_key（控制面共享密钥）与 cluster（多节点）两个字段，
    // 但两者从未被真正实现或读取。1.0.0 改用 Ed25519 设备身份后，net_key 已被
    // 协议 v2 的签名鉴权取代；cluster 属于未实现功能，留在这里只会让人误以为
    // 支持多节点，因此删除。若将来实现集群，应连同测试一起加入。
    pub metrics_port: u16,
    pub relay_mbps: f64,
    pub state_dir: String,
    /// 指标接口完整监听地址；None 时默认 127.0.0.1:metrics_port（不暴露公网）
    pub metrics_bind: Option<String>,
    /// 对端空闲超时（秒）
    pub peer_idle_s: u64,
    /// 是否启用 TCP 回退监听
    pub tcp_fallback: bool,
    /// 最大并发在线设备数
    pub max_peers: usize,
    /// 单网络最大设备数
    pub max_devices_per_net: usize,
    /// 最大网络数
    pub max_networks: usize,
    /// 单包最大字节数
    pub max_packet_bytes: usize,
    /// 每个来源 IP 每分钟注册上限（0 = 不限）
    pub reg_per_min: u32,
    /// 每个来源 IP 同时允许的 TCP 回退连接数
    pub max_conns_per_ip: usize,
    /// 单设备中继限速（Mbps），0 = 用全局值
    pub relay_mbps_per_peer: f64,
    /// 中继令牌桶容量（秒）
    pub relay_burst_s: f64,
}

impl Cfg {
    /// 单个设备实际使用的中继速率（Mbps）。
    fn peer_relay_mbps(&self) -> f64 {
        if self.relay_mbps_per_peer > 0.0 {
            self.relay_mbps_per_peer
        } else {
            self.relay_mbps
        }
    }
}

struct Inner {
    nets: HashMap<String, Network>,
    peers: HashMap<u32, Peer>,
    next_id: u32,
    /// 全局 nonce 缓存，用于拒绝重放的注册请求
    nonces: NonceCache,
}

struct Counters {
    relayed: AtomicU64,
    dropped_rate: AtomicU64,
    regs: AtomicU64,
    rejected: AtomicU64,
    /// 口令校验失败次数（用于发现爆破行为）
    auth_failed: AtomicU64,
    /// 被注册频率限制挡下的次数
    rate_limited: AtomicU64,
    started: Instant,
}

type Shared = Arc<Mutex<Inner>>;

fn load(inner: &mut Inner, dir: &str) {
    let p = format!("{dir}/state.json");
    if let Ok(s) = std::fs::read_to_string(&p) {
        if let Ok(pp) = serde_json::from_str::<Persist>(&s) {
            inner.nets = pp.nets;
            println!("[state] 载入 {} 个网络", inner.nets.len());
            // 去重网段：多个网络不能共用同一个 /24，否则一台机器加入两个网络会 IP 冲突
            let mut names: Vec<String> = inner.nets.keys().cloned().collect();
            names.sort();
            let mut used = std::collections::HashSet::new();
            for name in names {
                if let Some(n) = inner.nets.get(&name) {
                    if used.contains(&n.cidr) {
                        let free = (0u8..=255).find(|c| !used.contains(c)).unwrap_or(0);
                        if let Some(m) = inner.nets.get_mut(&name) {
                            m.cidr = free;
                        }
                    }
                    if let Some(m) = inner.nets.get(&name) {
                        used.insert(m.cidr);
                    }
                }
            }
        }
    }
}

fn save(inner: &Inner, dir: &str) {
    let pp = Persist { nets: inner.nets.clone() };
    if let Ok(s) = serde_json::to_string_pretty(&pp) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(format!("{dir}/state.json"), s);
    }
}

fn alloc_cidr(nets: &HashMap<String, Network>) -> u8 {
    for n in 0u8..=255 {
        if !nets.values().any(|x| x.cidr == n) {
            return n;
        }
    }
    0
}

fn next_vip(net: &mut Network) -> Option<u8> {
    for n in 2u8..=254 {
        if !net.vip_of.values().any(|v| *v == n) {
            return Some(n);
        }
    }
    None
}


/// 发送控制消息；超过 1200 字节时切片发送，避免被 MTU 分片丢弃
fn send_ctrl(udp: &UdpSocket, src: SocketAddr, msg: &Ctrl) {
    let bytes = match serde_json::to_vec(msg) {
        Ok(b) => b,
        Err(_) => return,
    };
    if bytes.len() <= 1200 {
        let _ = udp.send_to(&bytes, src);
        return;
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if cur.len() >= 900 {
            chunks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    let total = chunks.len();
    for (i, c) in chunks.into_iter().enumerate() {
        let m = Ctrl::Chunk { s: i, n: total, d: c };
        if let Ok(b) = serde_json::to_vec(&m) {
            // 每片发两遍，降低丢包影响
            let _ = udp.send_to(&b, src);
            let _ = udp.send_to(&b, src);
        }
    }
}

fn peers_of(inner: &Inner, net: &str, me: u32) -> Vec<PeerInfo> {
    // 我的公网 IP：只有同公网出口（同局域网/NAT 后）的对端才下发内网地址，
    // 否则报文会膨胀到超过 MTU 被分片丢弃
    let my_ip = inner.peers.get(&me).and_then(|p| p.udp).map(|a| a.ip());
    inner
        .peers
        .values()
        .filter(|p| p.net == net && p.id != me)
        .map(|p| PeerInfo {
            id: p.id,
            device: p.device.clone(),
            // 名字限长，避免控制报文过大
            name: p.name.chars().take(24).collect(),
            vip: p.vip.clone(),
            addr: p.udp.map(|a| a.to_string()).unwrap_or_default(),
            tcp: String::new(),
            mode: p.mode.clone(),
            owner: p.owner,
            locals: match (p.udp, my_ip) {
                (Some(a), Some(m)) if a.ip() == m => {
                    p.locals.iter().take(2).cloned().collect::<Vec<_>>()
                }
                _ => Vec::new(),
            },
        })
        .collect()
}

pub fn run(cfg: Cfg) -> Result<()> {
    let udp = Arc::new(UdpSocket::bind(&cfg.bind).with_context(|| format!("绑定 UDP {} 失败", cfg.bind))?);
    udp.set_nonblocking(true)?;
    let tuned = wire::tune_socket(&udp, 8 * 1024 * 1024);
    let port: u16 = cfg.bind.rsplit(':').next().unwrap_or("7777").parse().unwrap_or(7777);

    let inner: Shared = Arc::new(Mutex::new(Inner {
        nets: HashMap::new(),
        peers: HashMap::new(),
        next_id: 1,
        nonces: NonceCache::new(),
    }));
    {
        let mut g = inner.lock().unwrap();
        load(&mut g, &cfg.state_dir);
    }

    let cnt = Arc::new(Counters {
        relayed: AtomicU64::new(0),
        dropped_rate: AtomicU64::new(0),
        regs: AtomicU64::new(0),
        rejected: AtomicU64::new(0),
        auth_failed: AtomicU64::new(0),
        rate_limited: AtomicU64::new(0),
        started: Instant::now(),
    });
    let bucket = Arc::new(Mutex::new(Bucket::new(
        cfg.peer_relay_mbps(),
        cfg.relay_burst_s,
    )));
    let reg_limiter = Arc::new(Mutex::new(RegLimiter::new(cfg.reg_per_min)));
    // 每 IP 的 TCP 回退连接计数
    let conn_counts: Arc<Mutex<HashMap<std::net::IpAddr, usize>>> =
        Arc::new(Mutex::new(HashMap::new()));

    println!(
        "[supernode] udp://{}  tcp://0.0.0.0:{}  中继限速={} Mbps  调优={}",
        cfg.bind, port, cfg.relay_mbps, tuned
    );

    // 本机管理接口（root 可用，用来解封/查状态，不依赖房主在线）
    #[cfg(unix)]
    {
        let i = inner.clone();
        let sd = cfg.state_dir.clone();
        std::thread::spawn(move || admin_socket("/run/veyra-admin.sock", i, sd));
    }

    if cfg.metrics_port > 0 {
        let i = inner.clone();
        let c = cnt.clone();
        // 默认只监听本机：指标包含网络名/设备数等运行信息，不应默认暴露公网
        let addr = cfg
            .metrics_bind
            .clone()
            .unwrap_or_else(|| format!("127.0.0.1:{}", cfg.metrics_port));
        std::thread::spawn(move || metrics_server(addr, i, c));
    }

    // TCP 监听
    {
        let i = inner.clone();
        let u4 = udp.clone();
        let c = cnt.clone();
        let sd = cfg.state_dir.clone();
        let b = bucket.clone();
        let tcp_on = cfg.tcp_fallback;
        let cfg_arc = Arc::new(cfg.clone());
        let rl = reg_limiter.clone();
        let cc = conn_counts.clone();
        let cnt_tcp = cnt.clone();
        // TCP 回退要与 UDP 用同一主机地址：配置成 127.0.0.1 时不应该在 0.0.0.0 上再开一个口
        let tcp_host: String = cfg
            .bind
            .rsplit_once(':')
            .map(|(h, _)| if h.is_empty() { "0.0.0.0".to_string() } else { h.to_string() })
            .unwrap_or_else(|| "0.0.0.0".into());
        std::thread::spawn(move || {
            if !tcp_on {
                println!("[tcp] 已在配置中关闭 TCP 回退");
                return;
            }
            let l = match TcpListener::bind((tcp_host.as_str(), port)) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[tcp] 监听 {tcp_host}:{port} 失败: {e}");
                    return;
                }
            };
            println!("[tcp] listening {tcp_host}:{port}");
            for c2 in l.incoming() {
                let Ok(s) = c2 else { continue };
                let ip = match s.peer_addr() {
                    Ok(a) => a.ip(),
                    Err(_) => continue,
                };
                // 每 IP 并发连接上限：防止单机用大量 TCP 连接耗尽线程
                {
                    let mut g = cc.lock().unwrap();
                    let n = g.entry(ip).or_insert(0);
                    if *n >= cfg_arc.max_conns_per_ip {
                        cnt_tcp.rejected.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    *n += 1;
                }
                let i2 = i.clone();
                let u2 = u4.clone();
                let c3 = c.clone();
                let sd2 = sd.clone();
                let b2 = b.clone();
                let cf2 = cfg_arc.clone();
                let rl2 = rl.clone();
                let cc2 = cc.clone();
                std::thread::spawn(move || {
                    tcp_conn(s, i2, u2, c3, sd2, b2, cf2, rl2);
                    // 连接结束必须归还计数，否则上限会被永久占用
                    let mut g = cc2.lock().unwrap();
                    if let Some(n) = g.get_mut(&ip) {
                        *n = n.saturating_sub(1);
                        if *n == 0 {
                            g.remove(&ip);
                        }
                    }
                });
            }
        });
    }

    let mut buf = vec![0u8; 4096];
    let mut last_gc = Instant::now();
    let mut last_stat = Instant::now();

    loop {
        let mut got = 0u32;
        for _ in 0..256 {
            match udp.recv_from(&mut buf) {
                Ok((n, src)) => {
                    got += 1;
                    // 单包上限：超长报文直接丢弃，防止放大攻击与内存耗尽
                    if n > cfg.max_packet_bytes {
                        cnt.rejected.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let data = buf[..n].to_vec();
                    let text = if data.first() == Some(&b'{') {
                        Some(String::from_utf8_lossy(&data).to_string())
                    } else {
                        None
                    };

                    // 中继
                    if let Some((dest, _)) = wire::parse_route(&data) {
                        let target = {
                            let g = inner.lock().unwrap();
                            g.peers.get(&dest).map(|p| (p.udp, p.tcp.as_ref().map(|t| t.try_clone().ok()).flatten()))
                        };
                        if let Some((udp_addr, tcp_w)) = target {
                            let ok = bucket.lock().unwrap().allow(data.len());
                            if !ok {
                                cnt.dropped_rate.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            if let Some(a) = udp_addr {
                                let _ = udp.send_to(&data, a);
                                cnt.relayed.fetch_add(1, Ordering::Relaxed);
                            } else if let Some(mut t) = tcp_w {
                                let _ = t.write_all(&(data.len() as u32).to_be_bytes());
                                let _ = t.write_all(&data);
                                cnt.relayed.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        continue;
                    }

                    // 控制面
                    if let Some(t) = text {
                        match serde_json::from_str::<Ctrl>(&t) {
                            Ok(Ctrl::Reg {
                                proto,
                                device,
                                name,
                                net,
                                auth,
                                mode,
                                tcp_port: _,
                                create,
                                locals,
                                verify_key,
                                salt,
                            }) => {
                                let reply = handle_reg(
                                    &inner,
                                    &cnt,
                                    &cfg.state_dir,
                                    &cfg,
                                    &reg_limiter,
                                    RegArgs {
                                        proto,
                                        device: &device,
                                        name: &name,
                                        net: &net,
                                        auth: auth.as_ref(),
                                        mode: &mode,
                                        src,
                                        create,
                                        locals,
                                        verify_key: verify_key.as_deref(),
                                        salt: salt.as_deref(),
                                    },
                                );
                                send_ctrl(&udp, src, &reply);
                            }
                            Ok(Ctrl::NetInfo { net }) => {
                                // 只返回公开参数：盐不是秘密，验证密钥绝不外泄
                                let (exists, salt) = {
                                    let g = inner.lock().unwrap();
                                    match g.nets.get(&net) {
                                        Some(n) => (true, n.salt.clone()),
                                        None => (false, String::new()),
                                    }
                                };
                                let reply = Ctrl::NetInfoReply {
                                    net,
                                    exists,
                                    salt,
                                    proto: PROTO_VERSION,
                                };
                                send_ctrl(&udp, src, &reply);
                            }
                            Ok(Ctrl::Kick { device }) => {
                                let mut g = inner.lock().unwrap();
                                let me = g
                                    .peers
                                    .values()
                                    .find(|p| p.udp == Some(src))
                                    .map(|p| (p.owner, p.net.clone(), p.device.clone()));
                                if let Some((is_owner, my_net, my_dev)) = me {
                                    if is_owner {
                                        if let Some(n) = g.nets.get_mut(&my_net) {
                                            n.banned.insert(device.clone());
                                            // 同时吊销已登记的身份：黑名单按设备码，
                                            // 而吊销绑定公钥。两者一起做，避免
                                            // 「换个设备码再来」的绕过路径。
                                            if let Some(e) = n.devices.get_mut(&device) {
                                                e.revoked = true;
                                            }
                                        }
                                        let victim = g.peers.values().find(|q| q.device == device).map(|q| q.id);
                                        if let Some(vid) = victim {
                                            g.peers.remove(&vid);
                                        }
                                        save(&g, &cfg.state_dir);
                                        println!("[kick] {my_dev} 踢出并吊销 {device}");
                                    }
                                }
                            }
                            Ok(Ctrl::Unban { device: target }) => {
                                let mut g = inner.lock().unwrap();
                                let me = g
                                    .peers
                                    .values()
                                    .find(|p| p.udp == Some(src))
                                    .map(|p| (p.owner, p.net.clone(), p.device.clone()));
                                if let Some((is_owner, my_net, my_dev)) = me {
                                    if is_owner {
                                        if let Some(n) = g.nets.get_mut(&my_net) {
                                            n.banned.remove(&target);
                                            // 解封同时解除吊销，否则用户会看到
                                            // 「已解封但仍连不上」的困惑状态
                                            if let Some(e) = n.devices.get_mut(&target) {
                                                e.revoked = false;
                                            }
                                        }
                                        save(&g, &cfg.state_dir);
                                        println!("[unban] {my_dev} 解封并重新授权 {target}");
                                    }
                                }
                            }
                            Ok(Ctrl::Rename { name }) => {
                                let mut g = inner.lock().unwrap();
                                if let Some(p) = g.peers.values_mut().find(|p| p.udp == Some(src)) {
                                    p.name = name.clone();
                                }
                            }
                            Ok(Ctrl::Repl { peers }) => {
                                let mut g = inner.lock().unwrap();
                                for pi in peers {
                                    if let Some(existing) = g.peers.get_mut(&pi.id) {
                                        existing.name = pi.name;
                                        existing.vip = pi.vip;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if got == 0 {
            std::thread::sleep(Duration::from_micros(250));
        }
        if last_gc.elapsed() >= Duration::from_secs(5) {
            let mut g = inner.lock().unwrap();
            let before = g.peers.len();
            g.peers.retain(|_, p| p.last.elapsed() < Duration::from_secs(cfg.peer_idle_s.max(1)));
            if g.peers.len() != before {
                println!("[gc] {before} -> {}", g.peers.len());
            }
            last_gc = Instant::now();
        }
        if last_stat.elapsed() >= Duration::from_secs(10) {
            let g = inner.lock().unwrap();
            println!(
                "[stat] 网络={} 在线={} 中继={} 限速丢={} 拒绝={}",
                g.nets.len(),
                g.peers.len(),
                cnt.relayed.load(Ordering::Relaxed),
                cnt.dropped_rate.load(Ordering::Relaxed),
                cnt.rejected.load(Ordering::Relaxed)
            );
            last_stat = Instant::now();
        }
    }
}

/// 注册请求的参数包（避免函数签名过长）。
struct RegArgs<'a> {
    proto: u16,
    device: &'a str,
    name: &'a str,
    net: &'a str,
    auth: Option<&'a JoinAuth>,
    mode: &'a str,
    src: SocketAddr,
    create: bool,
    locals: Vec<String>,
    verify_key: Option<&'a str>,
    salt: Option<&'a str>,
}

/// 把 hex 解成定长字节数组。
fn hex_fixed<const N: usize>(s: &str, what: &'static str) -> Result<[u8; N], VeyraError> {
    let raw = hex::decode(s.trim()).map_err(|_| VeyraError::Malformed(what))?;
    if raw.len() != N {
        return Err(VeyraError::Malformed(what));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&raw);
    Ok(out)
}

fn handle_reg(
    inner: &Shared,
    cnt: &Arc<Counters>,
    state_dir: &str,
    cfg: &Cfg,
    limiter: &Arc<Mutex<RegLimiter>>,
    a: RegArgs<'_>,
) -> Ctrl {
    let net = a.net;

    // 注册频率限制：按来源 IP，防止注册风暴与暴力猜测密码
    {
        let now_min = now_secs() / 60;
        if !limiter.lock().unwrap().allow(a.src.ip(), now_min) {
            cnt.rate_limited.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "rate_limited", "注册过于频繁，请稍后重试");
        }
    }

    // 协议版本分流：旧客户端得到明确的升级提示，而不是无限重试
    if a.proto < PROTO_VERSION {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::error(net, "upgrade_required", "客户端版本过旧，请升级到 1.0.0 或更新版本");
    }
    if a.proto > PROTO_VERSION {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::error(net, "server_outdated", "服务端版本过旧，请联系服务端管理员升级");
    }

    if net.is_empty() || a.device.is_empty() {
        return Ctrl::error(net, "malformed", "参数不完整");
    }
    let Some(auth) = a.auth else {
        return Ctrl::error(net, "malformed", "缺少签名注册材料");
    };

    // 解析密码学材料
    let pubkey = match hex_fixed::<32>(&auth.pubkey, "设备公钥格式非法") {
        Ok(v) => v,
        Err(e) => return Ctrl::error(net, e.code(), &e.to_string()),
    };
    let nonce = match hex_fixed::<16>(&auth.nonce, "nonce 格式非法") {
        Ok(v) => v,
        Err(e) => return Ctrl::error(net, e.code(), &e.to_string()),
    };
    let proof = match hex_fixed::<32>(&auth.proof, "口令证明格式非法") {
        Ok(v) => v,
        Err(e) => return Ctrl::error(net, e.code(), &e.to_string()),
    };
    let sig = match hex_fixed::<64>(&auth.sig, "签名格式非法") {
        Ok(v) => v,
        Err(e) => return Ctrl::error(net, e.code(), &e.to_string()),
    };

    // 设备码必须由公钥派生（挡住「用别人的设备码配自己的公钥」）
    if device_code_from_public(&pubkey) != a.device {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::error(net, "device_mismatch", "设备标识与公钥不匹配");
    }

    let challenge = JoinChallenge {
        identity_version: veyra_core::identity::IDENTITY_VERSION,
        network: net.to_string(),
        device_code: a.device.to_string(),
        public_key: pubkey,
        timestamp: auth.ts,
        nonce,
    };
    let req = veyra_core::auth::JoinRequest {
        challenge: challenge.clone(),
        password_proof: proof,
        signature: sig,
    };

    let now = now_secs();
    let mut g = inner.lock().unwrap();

    // 网络不存在：要求创建时，登记客户端提交的验证密钥与盐
    if !g.nets.contains_key(net) {
        if !a.create {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "network_not_found", "网络不存在");
        }
        // 容量保护：网络数量
        if g.nets.len() >= cfg.max_networks {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "capacity", "服务端网络数量已达上限");
        }
        let Some(vk_hex) = a.verify_key else {
            return Ctrl::error(net, "malformed", "创建网络必须提交验证密钥");
        };
        let Some(salt_hex) = a.salt else {
            return Ctrl::error(net, "malformed", "创建网络必须提交盐");
        };
        if hex_fixed::<32>(vk_hex, "验证密钥格式非法").is_err() {
            return Ctrl::error(net, "malformed", "验证密钥格式非法");
        }
        if hex_fixed::<16>(salt_hex, "盐格式非法").is_err() {
            return Ctrl::error(net, "malformed", "盐格式非法");
        }
        let mut n = Network {
            verify_key: vk_hex.trim().to_ascii_lowercase(),
            salt: salt_hex.trim().to_ascii_lowercase(),
            cidr: alloc_cidr(&g.nets),
            owner: a.device.to_string(),
            ..Default::default()
        };
        n.vip_of.insert(a.device.to_string(), 2);
        g.nets.insert(net.to_string(), n);
        save(&g, state_dir);
        let c = g.nets.get(net).map(|n| n.cidr).unwrap_or(0);
        println!("[net] 创建 {net} owner={} 网段=100.64.{c}.0/24", a.device);
    }

    let netref = g.nets.get(net).cloned().unwrap();
    let verify_key = match hex_fixed::<32>(&netref.verify_key, "服务端保存的验证密钥已损坏") {
        Ok(v) => v,
        Err(e) => return Ctrl::error(net, e.code(), &e.to_string()),
    };

    // 完整校验：版本 → 设备码 → 签名 → 时间窗 → 口令 → nonce
    if let Err(e) = verify_join_request(&req, &verify_key, now, &mut g.nonces) {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        // 口令错误单独计数，方便运维判断是不是有人在爆破
        if e == VeyraError::BadPassword {
            cnt.auth_failed.fetch_add(1, Ordering::Relaxed);
        }
        println!("[reg] 拒绝 {} net={net}: {e}", a.device);
        return Ctrl::error(net, e.code(), &e.to_string());
    }

    // 设备身份登记：公钥必须与首次登记一致，且未被吊销
    let entry = g
        .nets
        .get(net)
        .and_then(|n| n.devices.get(a.device))
        .cloned();
    match entry {
        Some(e) if e.revoked => {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "device_revoked", "设备已被房主吊销，需要重新授权");
        }
        Some(e) if e.pubkey != hex::encode(pubkey) => {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            println!("[reg] 设备身份冲突 net={net} device={}", a.device);
            return Ctrl::error(net, "device_mismatch", "设备身份与登记记录不一致");
        }
        Some(_) => {}
        None => {
            if let Some(n) = g.nets.get_mut(net) {
                n.devices.insert(
                    a.device.to_string(),
                    DeviceEntry {
                        pubkey: hex::encode(pubkey),
                        revoked: false,
                        first_seen: now,
                    },
                );
            }
        }
    }

    // 黑名单（房主主动移出）优先于一切
    if netref.banned.contains(a.device) {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::error(net, "device_banned", "你已被房主移出该网络");
    }

    // 没带名字的用设备码兜底（避免别人看到空白）
    let name = if a.name.trim().is_empty() { a.device } else { a.name };
    let name = name.to_string();

    // 分配 VIP（长期绑定）
    let vip_last = {
        let n = g.nets.get_mut(net).unwrap();
        if let Some(v) = n.vip_of.get(a.device) {
            *v
        } else {
            let v = next_vip(&mut *n).unwrap_or(2);
            n.vip_of.insert(a.device.to_string(), v);
            v
        }
    };
    let cidr = netref.cidr;
    let vip = format!("100.64.{cidr}.{vip_last}");

    // 复用或新建 peer
    let existing = g.peers.values().any(|p| p.device == a.device && p.net == net);
    if !existing {
        // 容量保护：只对新上线设备计数，重连不受影响
        if g.peers.len() >= cfg.max_peers {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "capacity", "服务端在线设备数已达上限");
        }
        let net_devices = g.nets.get(net).map(|n| n.devices.len()).unwrap_or(0);
        if net_devices > cfg.max_devices_per_net {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::error(net, "capacity", "该网络设备数量已达上限");
        }
    }
    let id = if let Some(p) = g.peers.values_mut().find(|p| p.device == a.device && p.net == net) {
        p.name = name.to_string();
        p.mode = a.mode.to_string();
        p.udp = Some(a.src);
        p.locals = a.locals.clone();
        p.last = Instant::now();
        p.id
    } else {
        let id = g.next_id;
        g.next_id += 1;
        g.peers.insert(id, Peer {
            id,
            device: a.device.to_string(),
            net: net.to_string(),
            name: name.to_string(),
            vip: vip.clone(),
            mode: a.mode.to_string(),
            owner: netref.owner == a.device,
            udp: Some(a.src),
            tcp: None,
            locals: a.locals.clone(),
            last: Instant::now(),
        });
        id
    };
    cnt.regs.fetch_add(1, Ordering::Relaxed);
    save(&g, state_dir);

    let list = peers_of(&g, net, id);
    let is_owner = netref.owner == a.device;
    let banned: Vec<String> = if is_owner {
        g.nets.get(net).map(|n| n.banned.iter().cloned().collect()).unwrap_or_default()
    } else {
        vec![]
    };
    Ctrl::Peers {
        peers: list,
        your_id: id,
        your_vip: Some(vip),
        owner: is_owner,
        net: net.to_string(),
        err: None,
        err_code: None,
        banned,
        salt: Some(netref.salt.clone()),
    }
}

fn tcp_conn(
    mut s: TcpStream,
    inner: Shared,
    udp: Arc<UdpSocket>,
    cnt: Arc<Counters>,
    state_dir: String,
    bucket: Arc<Mutex<Bucket>>,
    cfg: Arc<Cfg>,
    reg_limiter: Arc<Mutex<RegLimiter>>,
) {
    s.set_nodelay(true).ok();
    let peer_addr = s.peer_addr().ok();
    let mut my_id: Option<u32> = None;
    let mut hdr = [0u8; 4];
    loop {
        if s.read_exact(&mut hdr).is_err() {
            break;
        }
        let n = u32::from_be_bytes(hdr) as usize;
        if n == 0 || n > 65536 {
            break;
        }
        let mut buf = vec![0u8; n];
        if s.read_exact(&mut buf).is_err() {
            break;
        }

        if buf[0] == b'{' {
            let t = String::from_utf8_lossy(&buf).to_string();
            if let Ok(Ctrl::Reg {
                proto,
                device,
                name,
                net,
                auth,
                mode,
                tcp_port: _,
                create,
                locals,
                verify_key,
                salt,
            }) = serde_json::from_str::<Ctrl>(&t)
            {
                let src = peer_addr.unwrap_or_else(|| "0.0.0.0:0".parse().unwrap());
                let reply = handle_reg(
                    &inner,
                    &cnt,
                    &state_dir,
                    &cfg,
                    &reg_limiter,
                    RegArgs {
                        proto,
                        device: &device,
                        name: &name,
                        net: &net,
                        auth: auth.as_ref(),
                        mode: &mode,
                        src,
                        create,
                        locals,
                        verify_key: verify_key.as_deref(),
                        salt: salt.as_deref(),
                    },
                );
                // 记录 tcp 写端与 id
                if let Ctrl::Peers { your_id, .. } = &reply {
                    my_id = Some(*your_id);
                    let mut g = inner.lock().unwrap();
                    if let Some(p) = g.peers.get_mut(your_id) {
                        p.tcp = s.try_clone().ok();
                        p.udp = None;
                    }
                }
                if let Ok(b) = serde_json::to_vec(&reply) {
                    let _ = s.write_all(&(b.len() as u32).to_be_bytes());
                    let _ = s.write_all(&b);
                }
            }
            continue;
        }

        if let Some((dest, _)) = wire::parse_route(&buf) {
            let target = {
                let g = inner.lock().unwrap();
                g.peers.get(&dest).and_then(|p| {
                    if p.tcp.is_some() {
                        p.tcp.as_ref().and_then(|t| t.try_clone().ok()).map(|t| (None, Some(t)))
                    } else {
                        p.udp.map(|a| (Some(a), None))
                    }
                })
            };
            if let Some((ua, mut tw)) = target {
                if !bucket.lock().unwrap().allow(buf.len()) {
                    cnt.dropped_rate.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if let Some(a) = ua {
                    let _ = udp.send_to(&buf, a);
                } else if let Some(t) = tw.as_mut() {
                    let _ = t.write_all(&(buf.len() as u32).to_be_bytes());
                    let _ = t.write_all(&buf);
                }
                cnt.relayed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    if let Some(id) = my_id {
        if let Ok(mut g) = inner.lock() {
            g.peers.remove(&id);
        }
    }
    eprintln!("[tcp] 连接关闭 id={my_id:?}");
}

fn metrics_server(addr: String, inner: Shared, cnt: Arc<Counters>) {
    let l = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[metrics] 监听 {addr} 失败: {e}");
            return;
        }
    };
    println!("[metrics] http://{addr}/metrics");
    for c in l.incoming() {
        if let Ok(mut s) = c {
            let i = inner.clone();
            let cn = cnt.clone();
            std::thread::spawn(move || {
                let mut tmp = [0u8; 1024];
                let _ = s.read(&mut tmp);
                let g = i.lock().unwrap();
                let body = format!(
                    "{{\"networks\":{},\"peers\":{},\"relayed\":{},\"dropped_rate\":{},\"regs\":{},\"rejected\":{},\"uptime_s\":{}}}\n",
                    g.nets.len(),
                    g.peers.len(),
                    cn.relayed.load(Ordering::Relaxed),
                    cn.dropped_rate.load(Ordering::Relaxed),
                    cn.regs.load(Ordering::Relaxed),
                    cn.rejected.load(Ordering::Relaxed),
                    cn.started.elapsed().as_secs()
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            });
        }
    }
}

/// 本机管理接口：/run/veyra-admin.sock，一行一个 JSON 请求
#[cfg(unix)]
fn admin_socket(path: &str, inner: Shared, state_dir: String) {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let _ = std::fs::remove_file(path);
    let l = match UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[admin] 绑定 {path} 失败: {e}");
            return;
        }
    };
    let _ = std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    println!("[admin] {path}");

    for conn in l.incoming() {
        let Ok(mut s) = conn else { continue };
        let mut line = String::new();
        if BufReader::new(s.try_clone().unwrap()).read_line(&mut line).is_err() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
        let cmd = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("");
        let net = v.get("net").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let dev = v.get("device").and_then(|x| x.as_str()).unwrap_or("").to_string();

        let out = match cmd {
            "nets" => {
                let g = inner.lock().unwrap();
                let list: Vec<serde_json::Value> = g
                    .nets
                    .iter()
                    .map(|(k, n)| {
                        let online: Vec<serde_json::Value> = g
                            .peers
                            .values()
                            .filter(|p| &p.net == k)
                            .map(|p| {
                                serde_json::json!({
                                    "device": p.device,
                                    "name": p.name,
                                    "vip": p.vip,
                                    "addr": p.udp.map(|a| a.to_string()).unwrap_or_default(),
                                    "idle_s": p.last.elapsed().as_secs(),
                                })
                            })
                            .collect();
                        serde_json::json!({
                            "net": k,
                            "owner": n.owner,
                            "banned": n.banned.iter().cloned().collect::<Vec<_>>(),
                            "vips": n.vip_of,
                            "online": online.len(),
                            "peers": online,
                        })
                    })
                    .collect();
                serde_json::json!({ "nets": list }).to_string()
            }
            "bans" => {
                let g = inner.lock().unwrap();
                match g.nets.get(&net) {
                    Some(n) => serde_json::json!({
                        "net": net,
                        "owner": n.owner,
                        "banned": n.banned.iter().cloned().collect::<Vec<_>>()
                    })
                    .to_string(),
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            "unban" => {
                let mut g = inner.lock().unwrap();
                match g.nets.get_mut(&net) {
                    Some(n) => {
                        let had = n.banned.remove(&dev);
                        save(&g, &state_dir);
                        println!("[admin] 解封 {net}/{dev} (was_banned={had})");
                        serde_json::json!({ "ok": true, "was_banned": had }).to_string()
                    }
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            "ban" => {
                let mut g = inner.lock().unwrap();
                match g.nets.get_mut(&net) {
                    Some(n) => {
                        n.banned.insert(dev.clone());
                        let victim = g.peers.values().find(|q| q.device == dev).map(|q| q.id);
                        if let Some(v) = victim {
                            g.peers.remove(&v);
                        }
                        save(&g, &state_dir);
                        println!("[admin] 封禁 {net}/{dev}");
                        serde_json::json!({ "ok": true }).to_string()
                    }
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            // 吊销设备身份：与「封禁」不同，吊销是绑定公钥的，
            // 换设备码绕不过去。用于设备丢失/疑似被盗的情况。
            "revoke" => {
                let mut g = inner.lock().unwrap();
                match g.nets.get_mut(&net) {
                    Some(n) => {
                        let ok = match n.devices.get_mut(&dev) {
                            Some(e) => {
                                e.revoked = true;
                                true
                            }
                            None => false,
                        };
                        // 吊销后立即踢下线
                        if ok {
                            if let Some(v) = g.peers.values().find(|q| q.device == dev).map(|q| q.id) {
                                g.peers.remove(&v);
                            }
                            save(&g, &state_dir);
                        }
                        println!("[admin] 吊销 {net}/{dev} (ok={ok})");
                        serde_json::json!({ "ok": ok }).to_string()
                    }
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            // 解除吊销：设备找回或误操作后恢复访问
            "reauthorize" => {
                let mut g = inner.lock().unwrap();
                match g.nets.get_mut(&net) {
                    Some(n) => {
                        let ok = match n.devices.get_mut(&dev) {
                            Some(e) => {
                                e.revoked = false;
                                true
                            }
                            None => false,
                        };
                        if ok {
                            save(&g, &state_dir);
                        }
                        println!("[admin] 重新授权 {net}/{dev} (ok={ok})");
                        serde_json::json!({ "ok": ok }).to_string()
                    }
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            // 列出某网络已登记的设备及其吊销状态
            "devices" => {
                let g = inner.lock().unwrap();
                match g.nets.get(&net) {
                    Some(n) => {
                        let list: Vec<serde_json::Value> = n
                            .devices
                            .iter()
                            .map(|(code, e)| {
                                serde_json::json!({
                                    "device": code,
                                    "pubkey": e.pubkey,
                                    "revoked": e.revoked,
                                    "first_seen": e.first_seen,
                                })
                            })
                            .collect();
                        serde_json::json!({ "net": net, "devices": list }).to_string()
                    }
                    None => serde_json::json!({ "err": "网络不存在" }).to_string(),
                }
            }
            _ => serde_json::json!({ "err": "未知命令" }).to_string(),
        };
        let _ = s.write_all(out.as_bytes());
        let _ = s.write_all(b"\n");
    }
}
