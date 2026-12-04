//! Veyra supernode：网络管理 + 鉴权 + VIP 分配 + 中继（限速）+ 踢人 + 指标

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::identity;
use crate::msgs::{Ctrl, PeerInfo};
use crate::wire;

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Network {
    /// 控制面鉴权验证值
    pub auth: String,
    /// 本网络占用的 100.64.X.0/24 里的 X
    #[serde(default)]
    pub cidr: u8,
    /// 房主设备码
    pub owner: String,
    pub banned: HashSet<String>,
    /// 设备码 -> 虚拟 IP 末位（长期绑定）
    pub vip_of: HashMap<String, u8>,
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
}

impl Bucket {
    fn new(mbps: f64) -> Self {
        let rate = mbps * 1_000_000.0 / 8.0;
        Bucket { rate_bps: rate, tokens: rate * 0.1, last: Instant::now() }
    }
    fn allow(&mut self, n: usize) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        let cap = self.rate_bps * 0.1;
        self.tokens = (self.tokens + dt * self.rate_bps).min(cap);
        if self.tokens >= n as f64 {
            self.tokens -= n as f64;
            true
        } else {
            false
        }
    }
}

pub struct Cfg {
    pub bind: String,
    pub net_key: Option<Vec<u8>>,
    pub cluster: Vec<String>,
    pub metrics_port: u16,
    pub relay_mbps: f64,
    pub state_dir: String,
    /// 指标接口完整监听地址；None 时默认 127.0.0.1:metrics_port（不暴露公网）
    pub metrics_bind: Option<String>,
    /// 对端空闲超时（秒）
    pub peer_idle_s: u64,
    /// 是否启用 TCP 回退监听
    pub tcp_fallback: bool,
}

struct Inner {
    nets: HashMap<String, Network>,
    peers: HashMap<u32, Peer>,
    next_id: u32,
}

struct Counters {
    relayed: AtomicU64,
    dropped_rate: AtomicU64,
    regs: AtomicU64,
    rejected: AtomicU64,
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
        started: Instant::now(),
    });
    let bucket = Arc::new(Mutex::new(Bucket::new(cfg.relay_mbps)));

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
                if let Ok(s) = c2 {
                    let i2 = i.clone();
                    let u2 = u4.clone();
                    let c3 = c.clone();
                    let sd2 = sd.clone();
                    let b2 = b.clone();
                    std::thread::spawn(move || tcp_conn(s, i2, u2, c3, sd2, b2));
                }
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
                            Ok(Ctrl::Reg { device, name, net, auth, mode, tcp_port, create, locals }) => {
                                let reply = handle_reg(
                                    &inner, &cnt, &cfg.state_dir, &device, &name, &net, &auth,
                                    &mode, src, tcp_port, create, locals,
                                );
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
                                        }
                                        let victim = g.peers.values().find(|q| q.device == device).map(|q| q.id);
                                        if let Some(vid) = victim {
                                            g.peers.remove(&vid);
                                        }
                                        save(&g, &cfg.state_dir);
                                        println!("[kick] {my_dev} 踢出 {device}");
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
                                        }
                                        save(&g, &cfg.state_dir);
                                        println!("[unban] {my_dev} 解封 {target}");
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

fn handle_reg(
    inner: &Shared,
    cnt: &Arc<Counters>,
    state_dir: &str,
    device: &str,
    name: &str,
    net: &str,
    auth: &str,
    mode: &str,
    src: SocketAddr,
    _tcp_port: u16,
    create: bool,
    locals: Vec<String>,
) -> Ctrl {
    if net.is_empty() || device.is_empty() {
        return Ctrl::Peers { peers: vec![], your_id: 0, your_vip: None, owner: false, net: net.into(), err: Some("参数不完整".into()), banned: vec![] };
    }
    let mut g = inner.lock().unwrap();

    // 没带名字的用设备码兜底（避免别人看到空白）
    let name = if name.trim().is_empty() { device } else { name };
    let name = name.to_string();

    // 网络不存在
    if !g.nets.contains_key(net) {
        if !create {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            return Ctrl::Peers { peers: vec![], your_id: 0, your_vip: None, owner: false, net: net.into(), err: Some("网络不存在".into()), banned: vec![] };
        }
        let mut n = Network::default();
        n.auth = auth.to_string();
        n.owner = device.to_string();
        n.cidr = alloc_cidr(&g.nets);
        n.vip_of.insert(device.to_string(), 2);
        g.nets.insert(net.to_string(), n);
        save(&g, state_dir);
        let c = g.nets.get(net).map(|n| n.cidr).unwrap_or(0);
        println!("[net] 创建 {net} owner={device} 网段=100.64.{c}.0/24");
    }

    let netref = g.nets.get(net).cloned().unwrap();
    if netref.banned.contains(device) {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::Peers { peers: vec![], your_id: 0, your_vip: None, owner: false, net: net.into(), err: Some("你已被房主移出该网络".into()), banned: vec![] };
    }
    if netref.auth != auth {
        cnt.rejected.fetch_add(1, Ordering::Relaxed);
        return Ctrl::Peers { peers: vec![], your_id: 0, your_vip: None, owner: false, net: net.into(), err: Some("网络密码错误".into()), banned: vec![] };
    }

    // 分配 VIP（长期绑定）
    let vip_last = {
        let n = g.nets.get_mut(net).unwrap();
        if let Some(v) = n.vip_of.get(device) {
            *v
        } else {
            let v = next_vip(&mut *n).unwrap_or(2);
            n.vip_of.insert(device.to_string(), v);
            v
        }
    };
    let cidr = netref.cidr;
    let vip = format!("100.64.{cidr}.{vip_last}");

    // 复用或新建 peer
    let id = if let Some(p) = g.peers.values_mut().find(|p| p.device == device && p.net == net) {
        p.name = name.to_string();
        p.mode = mode.to_string();
        p.udp = Some(src);
        p.last = Instant::now();
        p.id
    } else {
        let id = g.next_id;
        g.next_id += 1;
        g.peers.insert(id, Peer {
            id,
            device: device.to_string(),
            net: net.to_string(),
            name: name.to_string(),
            vip: vip.clone(),
            mode: mode.to_string(),
            owner: netref.owner == device,
            udp: Some(src),
            tcp: None,
            locals: locals.clone(),
            last: Instant::now(),
        });
        id
    };
    cnt.regs.fetch_add(1, Ordering::Relaxed);
    save(&g, state_dir);

    let list = peers_of(&g, net, id);
    let is_owner = netref.owner == device;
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
        banned,
    }
}

fn tcp_conn(
    mut s: TcpStream,
    inner: Shared,
    udp: Arc<UdpSocket>,
    cnt: Arc<Counters>,
    state_dir: String,
    bucket: Arc<Mutex<Bucket>>,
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
            if let Ok(Ctrl::Reg { device, name, net, auth, mode, tcp_port, create, locals }) = serde_json::from_str::<Ctrl>(&t) {
                let src = peer_addr.unwrap_or_else(|| "0.0.0.0:0".parse().unwrap());
                let reply = handle_reg(&inner, &cnt, &state_dir, &device, &name, &net, &auth, &mode, src, tcp_port, create, locals);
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

// 让 identity 模块的派生函数参与编译检查（服务端不保存密码，仅校验 auth）
#[allow(dead_code)]
fn _unused() {
    let _ = identity::auth_proof("n", "p");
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
            _ => serde_json::json!({ "err": "未知命令" }).to_string(),
        };
        let _ = s.write_all(out.as_bytes());
        let _ = s.write_all(b"\n");
    }
}
