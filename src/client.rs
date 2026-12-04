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

use crate::identity;
use crate::msgs::{Ctrl, PeerInfo};
use crate::tap;
use crate::wire;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct DeviceFile {
    pub device: String,
    pub name: String,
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

pub fn load_device() -> DeviceFile {
    let p = device_path();
    if let Ok(s) = std::fs::read_to_string(&p) {
        if let Ok(mut d) = serde_json::from_str::<DeviceFile>(&s) {
            if !d.device.is_empty() {
                if d.name.trim().is_empty() {
                    d.name = hostname();
                    if d.name.is_empty() {
                        d.name = d.device.clone();
                    }
                    save_device(&d);
                }
                return d;
            }
        }
    }
    let mut d = DeviceFile {
        device: identity::gen_device_code(),
        name: hostname(),
    };
    if d.name.is_empty() {
        d.name = d.device.clone();
    }
    save_device(&d);
    let _ = &mut d;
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

pub fn run(cfg: &crate::config::Config, net: &str, password: &str, create: bool) -> Result<()> {
    let dev_file = load_device();
    let psk = identity::data_key(net, password);
    let auth = identity::auth_proof(net, password);

    let mode = cfg.tap_mode();
    let mut dev = tap::TapDevice::open(&cfg.node.tap, mode)?;
    let mtu = cfg.node.mtu;
    tap::up(&dev.name, mtu)?;
    dev.set_nonblocking(true)?;
    println!("[tap] {} ({:?}) 已起 mtu={}", dev.name, mode, mtu);

    let udp = UdpSocket::bind(("0.0.0.0", cfg.node.port))?;
    udp.set_nonblocking(true)?;
    wire::tune_socket(&udp, 8 * 1024 * 1024);
    let mut sup: SocketAddr = cfg.supernode.addr.to_socket_addrs()?.next().context("supernode 地址无效")?;
    println!("[sup] {sup}  网络={net}  设备={}", dev_file.device);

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
    let route_hdr = 6usize;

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
            let m = Ctrl::Reg {
                device: dev_file.device.clone(),
                name: dev_file.name.clone(),
                net: net.to_string(),
                auth: auth.clone(),
                mode: if mode == tap::Mode::L3 { "l3".into() } else { "l2".into() },
                tcp_port: cfg.node.port + 1,
                create,
                locals: local_addrs(cfg.node.port),
            };
            if let Ok(b) = serde_json::to_vec(&m) {
                let _ = udp.send_to(&b, sup);
            }
            last_reg = now;
        }

        // 测延迟
        for p in peers.values_mut() {
            // 探测超时未回则重置，避免再也不发
            if let Some(t0) = p.ping_sent {
                if t0.elapsed() > Duration::from_secs(5) {
                    p.ping_sent = None;
                }
            }
            if p.last_ping.elapsed() >= Duration::from_secs(2) && p.ping_sent.is_none() {
                let seq = p.ping_seq.wrapping_add(1);
                p.ping_seq = seq;
                let body = seq.to_be_bytes().to_vec();
                if let Ok(sealed) = wire::seal(wire::KIND_PING, my_id.max(1), &psk, &body) {
                    // 先试局域网地址（同网可直连，等价 Radmin 的"本地直连"）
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
                        if let Ok(sealed) = wire::seal(kind, my_id.max(1), &psk, &payload) {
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
                            if let Some(f) = wire::open(&psk, inner) {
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
                                    let _ = tap::add_addr(&dev.name, &format!("{my_vip}/24"));
                                    println!("[tap] 虚拟 IP {my_vip}");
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
                        continue;
                    }
                    if let Some(f) = wire::open(&psk, data) {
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

fn deliver(dev: &mut tap::TapDevice, mac_table: &mut HashMap<[u8; 6], u32>, f: &wire::Frame) {
    if dev.mode == tap::Mode::L3 {
        if f.kind == wire::KIND_DATA_L3 {
            let _ = dev.send_frame(&f.body);
        } else if let Some(ip) = wire::eth_to_ip(&f.body) {
            let _ = dev.send_frame(ip);
        }
        return;
    }
    if f.kind == wire::KIND_DATA_L3 {
        let mac = wire::synthetic_mac(f.src);
        let my = wire::iface_mac(&dev.name).unwrap_or([2, 0, 0, 0, 0, 1]);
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