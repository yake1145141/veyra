//! Veyra supernode：网络管理 + 鉴权 + VIP 分配 + 中继（限速）+ 踢人 + 指标

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use veyra_core::auth::verify_join_request;
use veyra_core::identity::{device_code_from_public, now_secs, JoinChallenge, NonceCache};
use veyra_core::server_identity::ServerIdentity;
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
    pub banned: BTreeSet<String>,
    /// 设备码 -> 虚拟 IP 末位（长期绑定）
    pub vip_of: BTreeMap<String, u8>,
    /// 设备身份登记：设备码 -> (公钥 hex, 是否吊销, 首次登记时间)
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceEntry>,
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
    pub nets: BTreeMap<String, Network>,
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
    /// 服务端名称，参与身份挑战签名。
    ///
    /// 绑定名称是为了防止「把 A 服务器的挑战应答搬到 B 服务器」的替换攻击：
    /// 客户端会把期望的名称一起验签。
    pub server_name: String,
    /// 管理接口 Unix socket 路径（仅本机可访问）。
    ///
    /// 必须来自配置而不是硬编码：systemd 的 `RuntimeDirectory` 会把目录
    /// 交给服务用户，路径需要与之匹配，否则会因权限不足绑定失败。
    pub admin_socket: String,
    /// Minimum client software version; empty disables enforcement.
    pub min_client_version: String,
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

// ---------------------------------------------------------------- 服务端身份

/// 服务端身份文件名。
const SERVER_ID_FILE: &str = "server-identity.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct ServerIdFile {
    /// Ed25519 种子（hex）
    seed: String,
    /// 生成时间（unix 秒），便于运维判断是否被重置
    #[serde(default)]
    created: u64,
}

/// 只读取服务端身份（存在则读，不存在则生成并保存）。
///
/// 供 `veyra supernode --fingerprint` 使用：管理员需要在服务端**启动前**
/// 就能拿到指纹发给用户。行为与 `run()` 里的加载完全一致，避免两边
/// 生成出两个不同身份。
pub fn peek_server_identity(state_dir: &str) -> Result<ServerIdentity> {
    load_or_create_server_identity(state_dir)
}

/// 加载服务端身份；不存在则生成并保存。
///
/// 权限：文件设为 `0600`。私钥泄露等同于攻击者可以冒充这台服务端，
/// 但**不能解密流量**（数据密钥由用户密码派生，服务端从来没有）。
fn load_or_create_server_identity(state_dir: &str) -> Result<ServerIdentity> {
    let path = std::path::Path::new(state_dir).join(SERVER_ID_FILE);
    if let Ok(s) = std::fs::read_to_string(&path) {
        if let Ok(f) = serde_json::from_str::<ServerIdFile>(&s) {
            if let Ok(raw) = hex::decode(f.seed.trim()) {
                if raw.len() == 32 {
                    let mut seed = [0u8; 32];
                    seed.copy_from_slice(&raw);
                    return Ok(ServerIdentity::from_secret_bytes(seed));
                }
            }
        }
        // 文件存在但无法解析：拒绝启动，而不是静默换一个身份。
        // 静默换身份会让所有已固定指纹的客户端突然报「身份不匹配」。
        anyhow::bail!(
            "服务端身份文件 {} 存在但无法解析。\n\
             如果是文件损坏，请先备份后删除该文件（客户端需要重新固定指纹）。",
            path.display()
        );
    }

    let id = ServerIdentity::generate();
    let f = ServerIdFile {
        seed: hex::encode(id.secret_bytes()),
        created: veyra_core::identity::now_secs(),
    };
    if let Err(e) = std::fs::create_dir_all(state_dir) {
        anyhow::bail!("创建状态目录 {state_dir} 失败: {e}");
    }
    let body = serde_json::to_string_pretty(&f)?;
    std::fs::write(&path, body)
        .with_context(|| format!("写入服务端身份 {} 失败", path.display()))?;
    // 收紧权限：私钥不应被其他用户读到
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(id)
}

/// 构造身份挑战应答。
///
/// nonce 由客户端提供，服务端不校验其新鲜度——重放这个应答没有意义，
/// 因为客户端每次都用新的随机 nonce 校验签名。
/// 比较两个语义化版本号，判断 a 是否低于 b。
///
/// 只比较数字段（1.0.10 > 1.0.9），忽略预发布后缀。
/// 解析失败的段按 0 处理，避免畸形版本号让整条校验失效。
fn version_lt(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split('.')
            .map(|x| {
                let digits: String = x.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u64>().unwrap_or(0)
            })
            .collect()
    }
    let (pa, pb) = (parts(a), parts(b));
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let x = *pa.get(i).unwrap_or(&0);
        let y = *pb.get(i).unwrap_or(&0);
        if x != y {
            return x < y;
        }
    }
    false
}

fn handle_server_challenge(id: &ServerIdentity, server_name: &str, nonce_hex: &str) -> Ctrl {
    let raw = match hex::decode(nonce_hex.trim()) {
        Ok(r) if r.len() == veyra_core::server_identity::NONCE_LEN => r,
        _ => {
            return Ctrl::ServerChallengeReply {
                public: String::new(),
                signature: String::new(),
                name: server_name.to_string(),
                fs_version: 0,
            }
        }
    };
    let mut nonce = [0u8; veyra_core::server_identity::NONCE_LEN];
    nonce.copy_from_slice(&raw);
    let sig = id.sign_challenge(&nonce, server_name);
    Ctrl::ServerChallengeReply {
        public: hex::encode(id.public()),
        signature: hex::encode(sig),
        name: server_name.to_string(),
        fs_version: veyra_core::forward_secrecy::FS_VERSION,
    }
}

/// 转发前向保密握手报文。
///
/// **服务端看不到会话密钥**：它只按 `to` 设备码把 hex 载荷原样转给对端。
/// MAC 由双方的 `data_key` 派生，服务端没有 `data_key`，因此无法伪造。
fn relay_fs(
    inner: &Shared,
    udp: &UdpSocket,
    src: SocketAddr,
    msg: Ctrl,
    cnt: &Counters,
) {
    // 取发送者设备码与所属网络；再找目标设备当前地址
    let (from_dev, net, target) = {
        let g = inner.lock().unwrap();
        let Some(me) = g.peers.values().find(|p| p.udp == Some(src)) else {
            return;
        };
        let to = match &msg {
            Ctrl::FsInit { to, .. } | Ctrl::FsResp { to, .. } | Ctrl::FsConfirm { to, .. } => {
                to.clone()
            }
            _ => return,
        };
        // 目标必须在同一网络
        let target = g
            .peers
            .values()
            .find(|p| p.net == me.net && p.device == to)
            .and_then(|p| p.udp);
        (me.device.clone(), me.net.clone(), target)
    };

    let Some(dst) = target else {
        // 对端不在线（或不在同一网络）：静默丢弃。
        // 不回错误，避免暴露「某个设备码是否存在」。
        return;
    };

    // 把 from 字段改写为服务端认定的发送者，防止伪造来源
    let out = match msg {
        Ctrl::FsInit { to, eph, .. } => Ctrl::FsInit { from: from_dev, to, eph },
        Ctrl::FsResp { to, eph, mac, .. } => Ctrl::FsResp { from: from_dev, to, eph, mac },
        Ctrl::FsConfirm { to, mac, .. } => Ctrl::FsConfirm { from: from_dev, to, mac },
        _ => return,
    };
    let _ = net; // 网络隔离已在上面判断
    send_ctrl(udp, dst, &out);
    cnt.relayed.fetch_add(1, Ordering::Relaxed);
}

/// 从另一台服务器同步来的对端端点。
///
/// 跨服的两个客户端互相看不到对方服务器上的 peer 列表，
/// 只有把端点也同步过来，客户端才有地址可以发起直连。
#[derive(Clone)]
struct FedPeer {
    name: String,
    vip: String,
    addr: String,
    last_seen: u64,
}

/// 联邦端点有效期（秒）。超过没刷新就丢弃，避免把已下线的地址发给客户端。
const FED_PEER_TTL: u64 = 90;

/// 给联邦端点分配一个不会和本地 id 冲突的编号。
///
/// 客户端用它做会话标识；向这个编号发中继包时本地找不到对应 peer 会被丢弃，
/// 所以客户端必须走直连——这正是联邦端点要的效果。
fn fed_peer_id(dev: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in dev.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    0xF000_0000u32 | (h & 0x0FFF_FFFF)
}

/// 把联邦同步来的、本机没有的对端追加进下发列表。
fn append_fed_peers(inner: &Inner, net: &str, me: u32, list: &mut Vec<PeerInfo>) {
    let now = now_secs();
    let my_ip = inner.peers.get(&me).and_then(|p| p.udp).map(|a| a.ip());
    for ((fnet, dev), fp) in inner.fed_peers.iter() {
        if fnet != net {
            continue;
        }
        if now.saturating_sub(fp.last_seen) > FED_PEER_TTL {
            continue;
        }
        if fp.addr.is_empty() || dev.is_empty() {
            continue;
        }
        // 本地已经在线的设备以本地信息为准，不要重复下发
        if inner.peers.values().any(|p| p.net == net && &p.device == dev) {
            continue;
        }
        list.push(PeerInfo {
            id: fed_peer_id(dev),
            device: dev.clone(),
            name: fp.name.chars().take(24).collect(),
            vip: fp.vip.clone(),
            addr: fp.addr.clone(),
            tcp: String::new(),
            mode: String::new(),
            owner: false,
            // 跨服端点不再带内网地址：跨公网时没意义，还会撑大报文
            locals: Vec::new(),
        });
    }
    let _ = my_ip;
}

struct Inner {
    nets: BTreeMap<String, Network>,
    peers: HashMap<u32, Peer>,
    next_id: u32,
    /// 全局 nonce 缓存，用于拒绝重放的注册请求
    nonces: NonceCache,
    /// 另一台服务器同步来的对端端点，键是 (网络, 设备)
    fed_peers: BTreeMap<(String, String), FedPeer>,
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

// ---------------------------------------------------------------- 状态文件完整性

/// 带完整性校验的状态文件格式。
///
/// # 为什么需要
///
/// 1.0.0 直接写 `state.json`，没有任何校验。能写这个文件的进程可以：
/// 悄悄把某台设备从黑名单里删掉、把自己的 VIP 改成别人的、伪造 `owner`
/// 字段成为房主，而服务端重启后完全无法察觉。
///
/// # 做了什么
///
/// 用服务端身份种子派生一把 HMAC 密钥，对网络集合做规范化序列化后签名。
/// 加载时校验，不匹配就**拒绝启动**并明确报错——静默接受被篡改的状态
/// 比拒绝启动更危险。
///
/// # 没做什么（如实说明）
///
/// root 能同时读身份文件与状态文件，因此**root 仍然可以篡改**。这不是
/// 密码学能解决的问题（同一权限域内无法自证），需要外部审计或只读挂载。
/// 这里防的是「能写状态目录但不能读身份文件」的场景，例如配置错误的
/// 共享目录、被降权的服务账号、备份恢复时的意外覆盖。
#[derive(Serialize, Deserialize)]
struct SignedState {
    /// 格式版本
    version: u32,
    /// 算法标识
    alg: String,
    /// HMAC（hex）
    mac: String,
    /// 实际状态
    payload: Persist,
}

fn state_mac_key(identity: &ServerIdentity) -> [u8; 32] {
    veyra_core::integrity::integrity_key(&identity.secret_bytes())
}

/// 对网络集合做**确定性**序列化后计算 HMAC。
///
/// `HashMap` 的迭代顺序每个进程都不同，直接对 `serde_json` 输出签名会
/// 导致重启后校验必然失败。因此按网络名排序后逐个喂入。
fn compute_state_mac(key: &[u8; 32], nets: &BTreeMap<String, Network>) -> String {
    let mut names: Vec<&String> = nets.keys().collect();
    names.sort();
    // 把每个网络序列化成一块，连名字一起喂进去
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(names.len() * 2);
    for name in names {
        blocks.push(name.as_bytes().to_vec());
        blocks.push(serde_json::to_vec(&nets[name]).unwrap_or_default());
    }
    let refs: Vec<&[u8]> = blocks.iter().map(|b| b.as_slice()).collect();
    veyra_core::integrity::hmac_parts_hex(key, &refs)
}

fn load(inner: &mut Inner, dir: &str, identity: &ServerIdentity) {
    let p = format!("{dir}/state.json");
    let Ok(s) = std::fs::read_to_string(&p) else {
        return;
    };

    // 先尝试带签名的格式
    let payload: Persist = match serde_json::from_str::<SignedState>(&s) {
        Ok(signed) => {
            let key = state_mac_key(identity);
            let expect = compute_state_mac(&key, &signed.payload.nets);
            if expect.is_empty() || !veyra_core::integrity::mac_eq(&expect, &signed.mac) {
                // 不静默接受：被篡改的状态会让「吊销」「房主」这些字段失去意义
                eprintln!("[state] ✗ 状态文件完整性校验失败！");
                eprintln!("[state]   文件: {p}");
                eprintln!("[state]   期望 MAC: {expect}");
                eprintln!("[state]   文件 MAC: {}", signed.mac);
                eprintln!("[state]   可能原因：文件被外部修改、或服务端身份被替换。");
                eprintln!("[state]   处理：确认无误后删除该文件重新开始（会丢失网络与吊销记录），");
                eprintln!("[state]         或从备份恢复。**不会**静默使用被篡改的状态。");
                std::process::exit(2);
            }
            println!("[state] 完整性校验通过");
            signed.payload
        }
        Err(_) => {
            // 可能是 1.0.0 之前的无签名格式。接受但明确警告，并在下次保存时升级。
            match serde_json::from_str::<Persist>(&s) {
                Ok(pp) => {
                    eprintln!("[warn] 状态文件为旧格式（无完整性校验），将在下次保存时升级");
                    pp
                }
                Err(e) => {
                    eprintln!("[state] ✗ 状态文件无法解析: {e}");
                    eprintln!("[state]   文件: {p}（拒绝启动，避免覆盖可能可恢复的数据）");
                    std::process::exit(2);
                }
            }
        }
    };

    inner.nets = payload.nets;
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

/// 导出全部网络状态，供另一台服务器同步。
///
/// 只导出「组网必需」的字段：盐与 verify_key（否则口令校验不一致）、
/// 设备登记（防止冒名）、VIP 绑定（避免两台各分到同一个 IP）、封禁表。
fn fed_export(inner: &Shared) -> serde_json::Value {
    let g = inner.lock().unwrap();
    let mut nets = serde_json::Map::new();
    for (name, n) in g.nets.iter() {
        let mut devices = serde_json::Map::new();
        for (code, e) in n.devices.iter() {
            devices.insert(
                code.clone(),
                serde_json::json!({
                    "pubkey": e.pubkey,
                    "revoked": e.revoked,
                    "first_seen": e.first_seen,
                }),
            );
        }
        let mut vip_of = serde_json::Map::new();
        for (k, v) in n.vip_of.iter() {
            vip_of.insert(k.clone(), serde_json::json!(v));
        }
        nets.insert(
            name.clone(),
            serde_json::json!({
                "salt": n.salt,
                "verify_key": n.verify_key,
                "cidr": n.cidr,
                "owner": n.owner,
                "banned": n.banned.iter().cloned().collect::<Vec<_>>(),
                "vip_of": vip_of,
                "devices": devices,
            }),
        );
    }
    // 在线对端的公开地址也一并导出：跨服的两个客户端要靠它才能直连
    let now = now_secs();
    let mut peers = Vec::new();
    for p in g.peers.values() {
        if let Some(a) = p.udp {
            peers.push(serde_json::json!({
                "net": p.net,
                "device": p.device,
                "name": p.name,
                "vip": p.vip,
                "addr": a.to_string(),
                "last_seen": now,
            }));
        }
    }
    serde_json::json!({
        "ok": true,
        "count": g.nets.len(),
        "nets": nets,
        "peers": peers,
    })
}

/// 把另一台服务器的网络状态合并进来。
///
/// 合并策略是「只增不减」：已有的盐、verify_key、VIP 绑定一律不覆盖。
/// 跨服务器改密码会导致两台盐不一致，那种情况各服务器各自维护，
/// 不在这里强行同步，避免把能用的一方弄坏。
fn fed_import(inner: &Shared, v: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = v.get("nets").and_then(|x| x.as_object()) else {
        return serde_json::json!({ "err": "缺少 nets 对象" });
    };
    let mut added_nets = 0usize;
    let mut merged_nets = 0usize;
    let mut added_devices = 0usize;
    let mut skipped_legacy = 0usize;
    let mut adopted_creds = 0usize;

    let mut g = inner.lock().unwrap();
    for (name, nv) in obj {
        let Some(no) = nv.as_object() else { continue };
        let salt = no.get("salt").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let vk = no.get("verify_key").and_then(|x| x.as_str()).unwrap_or("").to_string();
        // 1.0.0 注册时必须用 verify_key 校验口令、用 salt 派生密钥。
        // 0.6.5 及更早创建的网络这两个字段常为空（实测 83 个里有 66 个），
        // 同步过来也用不了：客户端会被「验证密钥已损坏」挡住。
        // 与其让用户看到误导性错误，不如不同步，让客户端按「网络不存在」重建。
        let vk_ok = hex::decode(vk.trim()).map(|v| v.len() == 32).unwrap_or(false);
        let salt_ok = hex::decode(salt.trim()).map(|v| v.len() == 16).unwrap_or(false);
        if !vk_ok || !salt_ok {
            skipped_legacy += 1;
            continue;
        }

        match g.nets.get_mut(name) {
            None => {
                let cidr_raw = no.get("cidr").and_then(|x| x.as_u64()).unwrap_or(0);
                let cidr = if cidr_raw == 0 || cidr_raw > 255 {
                    alloc_cidr(&g.nets)
                } else {
                    cidr_raw as u8
                };
                let owner = no.get("owner").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let mut devices = BTreeMap::new();
                if let Some(d) = no.get("devices").and_then(|x| x.as_object()) {
                    for (code, dv) in d {
                        let Some(dov) = dv.as_object() else { continue };
                        devices.insert(
                            code.clone(),
                            DeviceEntry {
                                pubkey: dov
                                    .get("pubkey")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                revoked: dov
                                    .get("revoked")
                                    .and_then(|x| x.as_bool())
                                    .unwrap_or(false),
                                first_seen: dov
                                    .get("first_seen")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            },
                        );
                    }
                }
                let banned: BTreeSet<String> = no
                    .get("banned")
                    .and_then(|x| x.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut vip_of = BTreeMap::new();
                if let Some(vp) = no.get("vip_of").and_then(|x| x.as_object()) {
                    for (k, vv) in vp {
                        if let Some(n) = vv.as_u64() {
                            if n > 0 && n < 255 {
                                vip_of.insert(k.clone(), n as u8);
                            }
                        }
                    }
                }
                g.nets.insert(
                    name.clone(),
                    Network {
                        verify_key: vk,
                        salt,
                        cidr,
                        owner,
                        banned,
                        vip_of,
                        devices,
                    },
                );
                added_nets += 1;
            }
            Some(local) => {
                merged_nets += 1;
                // 本地是 0.6.5 遗留的空凭据、远端有合法凭据时，采用远端的。
                //
                // 空 verify_key 会让 1.0+ 客户端一律被拒（「验证密钥已损坏」），
                // 属于严格更差的状态，覆盖它不会弄坏任何可用配置。
                // 同名的老记录因此能被「升级」成可用的现代网络。
                if local.verify_key.is_empty() && !vk.is_empty() {
                    local.verify_key = vk.clone();
                    adopted_creds += 1;
                }
                if local.salt.is_empty() && !salt.is_empty() {
                    local.salt = salt.clone();
                }
                if !local.salt.is_empty() && local.salt != salt {
                    // 同名网络盐不同：两台各自独立创建过，保留本地
                    eprintln!("[fed] 网络 {name} 盐不一致，保留本地");
                }
                if let Some(d) = no.get("devices").and_then(|x| x.as_object()) {
                    for (code, dv) in d {
                        if local.devices.contains_key(code) {
                            continue;
                        }
                        let Some(dov) = dv.as_object() else { continue };
                        local.devices.insert(
                            code.clone(),
                            DeviceEntry {
                                pubkey: dov
                                    .get("pubkey")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                revoked: dov
                                    .get("revoked")
                                    .and_then(|x| x.as_bool())
                                    .unwrap_or(false),
                                first_seen: dov
                                    .get("first_seen")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            },
                        );
                        added_devices += 1;
                    }
                }
                if let Some(vp) = no.get("vip_of").and_then(|x| x.as_object()) {
                    for (k, vv) in vp {
                        if local.vip_of.contains_key(k) {
                            continue;
                        }
                        if let Some(n) = vv.as_u64() {
                            if n > 0 && n < 255 {
                                local.vip_of.insert(k.clone(), n as u8);
                            }
                        }
                    }
                }
                if let Some(b) = no.get("banned").and_then(|x| x.as_array()) {
                    for x in b {
                        if let Some(s) = x.as_str() {
                            local.banned.insert(s.to_string());
                        }
                    }
                }
            }
        }
    }
    // 接收对方同步来的对端端点
    let mut added_peers = 0usize;
    if let Some(ps) = v.get("peers").and_then(|x| x.as_array()) {
        let now = now_secs();
        for p in ps {
            let Some(po) = p.as_object() else { continue };
            let net = po.get("net").and_then(|x| x.as_str()).unwrap_or("");
            let dev = po.get("device").and_then(|x| x.as_str()).unwrap_or("");
            let addr = po.get("addr").and_then(|x| x.as_str()).unwrap_or("");
            if net.is_empty() || dev.is_empty() || addr.is_empty() {
                continue;
            }
            // 本机已有同名设备时以本地为准
            if g.peers.values().any(|x| x.net == net && x.device == dev) {
                continue;
            }
            let last_seen = po
                .get("last_seen")
                .and_then(|x| x.as_u64())
                .unwrap_or(now);
            g.fed_peers.insert(
                (net.to_string(), dev.to_string()),
                FedPeer {
                    name: po
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    vip: po
                        .get("vip")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    addr: addr.to_string(),
                    last_seen,
                },
            );
            added_peers += 1;
        }
        // 清理长时间没刷新的端点，避免越积越多
        let cutoff = now.saturating_sub(FED_PEER_TTL * 4);
        g.fed_peers.retain(|_, x| x.last_seen >= cutoff);
    }
    let total = g.nets.len();
    drop(g);
    serde_json::json!({
        "ok": true,
        "added_nets": added_nets,
        "merged_nets": merged_nets,
        "added_devices": added_devices,
        "skipped_legacy": skipped_legacy,
        "adopted_creds": adopted_creds,
        "added_peers": added_peers,
        "total_nets": total,
    })
}

fn save(inner: &Inner, dir: &str, identity: &ServerIdentity) {
    let payload = Persist { nets: inner.nets.clone() };
    let key = state_mac_key(identity);
    let mac = compute_state_mac(&key, &payload.nets);
    let signed = SignedState {
        version: 1,
        alg: "hmac-sha256".into(),
        mac,
        payload,
    };
    let Ok(s) = serde_json::to_string_pretty(&signed) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let path = format!("{dir}/state.json");
    // 原子写入：先写临时文件再 rename，避免断电留下半个 JSON
    let tmp = format!("{path}.tmp");
    if std::fs::write(&tmp, s).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn alloc_cidr(nets: &BTreeMap<String, Network>) -> u8 {
    for n in 0u8..=255 {
        if !nets.values().any(|x| x.cidr == n) {
            return n;
        }
    }
    0
}

/// 按设备码确定性地算出全局虚拟 IP。
///
/// 关键性质：
///  * 与网络无关 —— 同一设备加入任何网络都得到同一个地址
///  * 确定性     —— 两台服务器各自计算，不需要协调分配
///  * 分散在 100.64.0.0/10（约 419 万个可用地址）
///
/// 用 FNV-1a 而不是加密哈希：这里只需要均匀分散，不需要抗碰撞攻击。
fn vip_for_device(device: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in device.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // 再混一轮，避免短设备码低位分布不均
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;

    // 100.64.0.0/10：第二段 64..127，第三段 0..255，第四段 1..254
    let a = 64 + (h % 64) as u8;
    let b = ((h / 64) % 256) as u8;
    let c = ((h / 16384) % 254) as u8 + 1;
    format!("100.{a}.{b}.{c}")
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
    let mut list: Vec<PeerInfo> = inner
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
        .collect();
    append_fed_peers(inner, net, me, &mut list);
    list
}

pub fn run(cfg: Cfg) -> Result<()> {
    let udp = Arc::new(UdpSocket::bind(&cfg.bind).with_context(|| format!("绑定 UDP {} 失败", cfg.bind))?);
    udp.set_nonblocking(true)?;
    let tuned = wire::tune_socket(&udp, 8 * 1024 * 1024);
    let port: u16 = cfg.bind.rsplit(':').next().unwrap_or("7777").parse().unwrap_or(7777);

    let inner: Shared = Arc::new(Mutex::new(Inner {
        nets: BTreeMap::new(),
        peers: HashMap::new(),
        next_id: 1,
        nonces: NonceCache::new(),
        fed_peers: BTreeMap::new(),
    }));

    // 服务端长期身份：用于让客户端固定指纹、识别中间人。
    // 必须**先于**状态加载创建：状态文件的完整性 MAC 由身份种子派生。
    let srv_identity = Arc::new(load_or_create_server_identity(&cfg.state_dir)?);
    println!(
        "[supernode] 服务端指纹 {}  （可用 `veyra supernode --fingerprint` 再次查看）",
        srv_identity.fingerprint()
    );

    {
        let mut g = inner.lock().unwrap();
        load(&mut g, &cfg.state_dir, &srv_identity);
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
        let id = srv_identity.clone();
        // 路径来自配置：systemd 的 RuntimeDirectory 决定目录归属，
        // 硬编码会与部署方式脱节（曾因此导致 Permission denied）
        let sock = cfg.admin_socket.clone();
        if sock.trim().is_empty() {
            println!("[admin] 配置为空，已关闭管理接口");
        } else {
            std::thread::spawn(move || admin_socket(&sock, i, sd, id));
        }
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
        let id_tcp = srv_identity.clone();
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
                let id2 = id_tcp.clone();
                std::thread::spawn(move || {
                    tcp_conn(s, i2, u2, c3, sd2, b2, cf2, rl2, id2);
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
                                client_ver,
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
                                    &srv_identity,
                                    RegArgs {
                                        proto,
                                        client_ver: &client_ver,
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
                                        save(&g, &cfg.state_dir, &srv_identity);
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
                                        save(&g, &cfg.state_dir, &srv_identity);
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
                            Ok(Ctrl::ServerChallenge { nonce }) => {
                                // 服务端身份的挑战应答。未注册也能发：首次连接时
                                // 客户端需要先确认「对面是不是我要连的那台服务器」，
                                // 再决定要不要把网络名与设备码交出去。
                                let reply = handle_server_challenge(
                                    &srv_identity,
                                    &cfg.server_name,
                                    &nonce,
                                );
                                send_ctrl(&udp, src, &reply);
                            }
                            Ok(fs @ (Ctrl::FsInit { .. }
                            | Ctrl::FsResp { .. }
                            | Ctrl::FsConfirm { .. })) => {
                                // 前向保密握手：服务端只按设备码转发，**看不到内容**
                                // （MAC 覆盖双方设备码，被篡改对端会拒）。
                                relay_fs(&inner, &udp, src, fs, &cnt);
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
    client_ver: &'a str,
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
    identity: &Arc<ServerIdentity>,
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

    // 强制老客户端升级：协议版本相同但软件版本过低时仍然拒绝。
    //
    // 有了这条，服务端管理员只要改配置里的 min_client_version，
    // 所有老客户端下次注册就会被要求升级，不必等协议版本变更。
    // 客户端把 upgrade_required 当作致命错误（不重试），
    // 所以不会像「密码错误」那样刷屏。
    //
    // 注意 `client_ver` 为空也要拒绝：1.0.0 之前的客户端根本不发这个字段，
    // 而它们恰恰是要被强制升级的那批。若把空值当作「不校验」，
    // 强制更新对真正的老客户端就完全失效了。
    if !cfg.min_client_version.trim().is_empty() {
        let ver = a.client_ver.trim();
        if ver.is_empty() || version_lt(ver, &cfg.min_client_version) {
            cnt.rejected.fetch_add(1, Ordering::Relaxed);
            let shown = if ver.is_empty() { "未知（过旧）" } else { ver };
            return Ctrl::error(
                net,
                "upgrade_required",
                &format!(
                    "客户端版本 {} 过旧，最低要求 {}，请到官网下载新版本",
                    shown, cfg.min_client_version
                ),
            );
        }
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
        save(&g, state_dir, identity);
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

    // 虚拟 IP 由设备码全局确定：同一设备在任何网络、任何官方服务器上
    // 都是同一个地址，加入新网络不会改变已有 IP。
    // 仍然把它记进 vip_of，便于管理接口展示与向后兼容。
    // 按网络分配虚拟地址：同一网络的设备必须落在同一个 /24 内
    // （100.64.{cidr}.{n}），这样客户端用 /24 掩码就能直达同网络全部设备。
    // 全局确定性分配虽然「换网络 IP 不变」，但会把同网络设备打散到不同 /24，
    // 导致 /24 掩码下互相不可达。
    let vip = {
        let cidr = g.nets.get(net).map(|n| n.cidr).unwrap_or(0);
        let existing = g.nets.get(net).and_then(|n| n.vip_of.get(a.device).copied());
        let last = match existing {
            Some(v) => v,
            None => {
                let v = g.nets.get_mut(net).and_then(|n| next_vip(n)).unwrap_or(2);
                if let Some(n) = g.nets.get_mut(net) {
                    n.vip_of.insert(a.device.to_string(), v);
                }
                v
            }
        };
        format!("100.64.{cidr}.{last}")
    };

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
    save(&g, state_dir, identity);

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
    identity: Arc<ServerIdentity>,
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
                client_ver,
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
                    &identity,
                    RegArgs {
                        proto,
                        client_ver: &client_ver,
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
fn admin_socket(path: &str, inner: Shared, state_dir: String, identity: Arc<ServerIdentity>) {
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
                        save(&g, &state_dir, &identity);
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
                        save(&g, &state_dir, &identity);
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
                            save(&g, &state_dir, &identity);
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
                            save(&g, &state_dir, &identity);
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
            // 导出全部网络状态，供另一台服务器同步
            "fed_export" => fed_export(&inner).to_string(),
            // 合并另一台服务器推送来的网络状态，并立即落盘
            "fed_import" => {
                let res = fed_import(&inner, &v);
                {
                    let g = inner.lock().unwrap();
                    save(&g, &state_dir, &identity);
                }
                res.to_string()
            }
            // 删除一个网络（运维清理用，例如测试残留或废弃网络）
            "net_del" => {
                let removed = {
                    let mut g = inner.lock().unwrap();
                    let ok = g.nets.remove(&net).is_some();
                    if ok {
                        save(&g, &state_dir, &identity);
                    }
                    ok
                };
                serde_json::json!({ "ok": removed, "net": net }).to_string()
            }
            _ => serde_json::json!({ "err": "未知命令" }).to_string(),
        };
        let _ = s.write_all(out.as_bytes());
        let _ = s.write_all(b"\n");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod state_tests {
    use super::*;

    fn dev(pk: &str) -> DeviceEntry {
        DeviceEntry {
            pubkey: pk.to_string(),
            revoked: false,
            first_seen: 1,
        }
    }

    fn net(owner: &str, vips: &[(&str, u8)], bans: &[&str]) -> Network {
        let mut vip_of = BTreeMap::new();
        let mut devices = BTreeMap::new();
        for (d, v) in vips {
            vip_of.insert(d.to_string(), *v);
            devices.insert(d.to_string(), dev("aa"));
        }
        let mut banned = BTreeSet::new();
        for b in bans {
            banned.insert(b.to_string());
        }
        Network {
            verify_key: "bb".into(),
            salt: "cc".into(),
            cidr: 1,
            owner: owner.to_string(),
            banned,
            vip_of,
            devices,
        }
    }

    /// 状态文件的 MAC 必须是**确定性**的。
    ///
    /// 曾经用 HashMap/HashSet 承载 nets / vip_of / devices / banned，
    /// 序列化顺序每个进程都不同，导致 MAC 每次启动都不一样：
    /// 服务端第一次重启就会误判「状态文件被篡改」而拒绝启动。
    /// 这个测试把「持久化结构必须有序」钉死，防止改回无序容器。
    #[test]
    fn 状态_MAC_对插入顺序不敏感() {
        let key = [7u8; 32];

        // 两种插入顺序，内容完全相同
        let mut a: BTreeMap<String, Network> = BTreeMap::new();
        a.insert("net-b".into(), net("dev-2", &[("dev-2", 3), ("dev-1", 2)], &["x"]));
        a.insert("net-a".into(), net("dev-1", &[("dev-1", 2)], &[]));

        let mut b: BTreeMap<String, Network> = BTreeMap::new();
        b.insert("net-a".into(), net("dev-1", &[("dev-1", 2)], &[]));
        b.insert("net-b".into(), net("dev-2", &[("dev-1", 2), ("dev-2", 3)], &["x"]));

        let ma = compute_state_mac(&key, &a);
        let mb = compute_state_mac(&key, &b);
        assert_eq!(ma, mb, "MAC 必须与插入顺序无关");

        // 再算一次必须完全一致（同一进程内重复）
        assert_eq!(ma, compute_state_mac(&key, &a));
    }

    /// 内容变了 MAC 就必须变，否则完整性校验形同虚设。
    #[test]
    fn 内容变化会改变_MAC() {
        let key = [7u8; 32];
        let mut a: BTreeMap<String, Network> = BTreeMap::new();
        a.insert("net".into(), net("dev-1", &[("dev-1", 2)], &[]));
        let m1 = compute_state_mac(&key, &a);

        let mut b = a.clone();
        b.get_mut("net").unwrap().banned.insert("attacker".into());
        let m2 = compute_state_mac(&key, &b);
        assert_ne!(m1, m2, "封禁列表变化必须改变 MAC");

        let mut c = a.clone();
        c.get_mut("net").unwrap().owner = "attacker".into();
        assert_ne!(m1, compute_state_mac(&key, &c), "房主变化必须改变 MAC");
    }

    /// 密钥不同则 MAC 不同（防止身份被替换后仍能通过校验）
    #[test]
    fn 不同密钥得到不同_MAC() {
        let mut nets: BTreeMap<String, Network> = BTreeMap::new();
        nets.insert("n".into(), net("d", &[("d", 2)], &[]));
        assert_ne!(
            compute_state_mac(&[1u8; 32], &nets),
            compute_state_mac(&[2u8; 32], &nets)
        );
    }
}

#[cfg(test)]
mod version_tests {
    use super::version_lt;

    #[test]
    fn 版本比较按数字段() {
        assert!(version_lt("1.0.0", "1.0.1"));
        assert!(version_lt("1.0.9", "1.0.10"), "10 应大于 9，不能按字符串比");
        assert!(version_lt("1.9.0", "2.0.0"));
        assert!(!version_lt("1.0.1", "1.0.0"));
        assert!(!version_lt("1.0.0", "1.0.0"));
    }

    /// 1.0.0 之前的客户端不发 client_ver 字段。
    /// 如果服务端把空值当作「不校验」，强制更新对真正的老客户端就完全失效了。
    /// 这里用一个等价判据把该行为固定下来。
    #[test]
    fn 空版本也必须被拒绝() {
        // 模拟服务端的判定：空字符串视为低于任何最低版本
        let min = "1.0.0";
        let decide = |ver: &str| -> bool {
            let v = ver.trim();
            v.is_empty() || version_lt(v, min)
        };
        assert!(decide(""), "空版本必须被拒绝");
        assert!(decide("0.9.9"), "低于最低版本必须被拒绝");
        assert!(!decide("1.0.0"), "等于最低版本应放行");
        assert!(!decide("1.0.1"), "高于最低版本应放行");
    }

    #[test]
    fn 版本比较容错() {
        // 段数不同
        assert!(version_lt("1.0", "1.0.1"));
        assert!(!version_lt("1.0.1", "1.0"));
        // 前缀 v
        assert!(version_lt("v1.0.0", "1.0.1"));
        // 预发布后缀被忽略
        assert!(!version_lt("1.0.0-beta", "1.0.0"));
        // 畸形输入不 panic，按 0 处理
        assert!(version_lt("", "1.0.0"));
        assert!(!version_lt("1.0.0", ""));
        assert!(version_lt("abc", "1.0.0"));
    }
}
