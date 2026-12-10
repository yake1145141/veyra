//! 单网卡多网络的汇聚进程（Windows）。
//!
//! 与 Linux 版同一套思路：一个进程独占 Wintun 网卡，各个网络成员通过本地
//! 连接接入，网卡上收到的帧按目标地址分派到对应网络。
//!
//! 传输层用 **TCP 回环** 而不是命名管道：不需要额外开 windows-sys 的
//! pipe feature，回环延迟与命名管道同级，代码还能和 Linux 版对照着读。
//!
//! ## 线协议（长度前缀）
//!
//! ```text
//! u32 长度(大端) || 载荷
//! 载荷首字节：
//!   0x01 || 网络名        注册
//!   0x02 || 以太网帧      成员要发出去
//!   0x03 || 以太网帧      汇聚转发给成员
//!   0x04 || 虚拟 IP       成员上报自己的地址
//! ```

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use veyra_core::router::PeerRoute;
use veyra_core::switch::LanSwitch;

use crate::wintun::Wintun;

pub const MSG_HELLO: u8 = 0x01;
pub const MSG_FROM_MEMBER: u8 = 0x02;
pub const MSG_TO_MEMBER: u8 = 0x03;
pub const MSG_SET_VIP: u8 = 0x04;

// ---------------------------------------------------------------- 观测计数
//
// 排查延迟/丢包时必须知道帧卡在哪一段，否则只能盲改。
// 四个计数分别对应数据面的四个关口。
use std::sync::atomic::{AtomicU64, Ordering};

static C_TUN_IN: AtomicU64 = AtomicU64::new(0);   // 从网卡读到的帧
static C_TUN_FWD: AtomicU64 = AtomicU64::new(0);  // 分派并写给成员的帧
static C_MEM_IN: AtomicU64 = AtomicU64::new(0);   // 成员交上来的帧
static C_TUN_OUT: AtomicU64 = AtomicU64::new(0);  // 写回网卡的帧

struct Stats;
impl Drop for Stats {
    fn drop(&mut self) {}
}

fn spawn_stats() {
    std::thread::spawn(|| {
        let mut last = (0u64, 0u64, 0u64, 0u64);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let cur = (
                C_TUN_IN.load(Ordering::Relaxed),
                C_TUN_FWD.load(Ordering::Relaxed),
                C_MEM_IN.load(Ordering::Relaxed),
                C_TUN_OUT.load(Ordering::Relaxed),
            );
            println!(
                "[stat] 5s 内: 网卡入 {} 转发 {} 成员入 {} 写回网卡 {}",
                cur.0 - last.0,
                cur.1 - last.1,
                cur.2 - last.2,
                cur.3 - last.3
            );
            last = cur;
        }
    });
}



pub struct LanCfg {
    /// 本地监听端口，成员连 127.0.0.1:port
    pub port: u16,
    /// 网卡名（Wintun 适配器）
    pub adapter: String,
    /// 给网卡配的地址，形如 100.99.191.94
    pub addr: Option<String>,
}

/// 打包一条消息：u32 长度 + 载荷
pub fn pack(msg: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(msg.len() + 4);
    v.extend_from_slice(&(msg.len() as u32).to_be_bytes());
    v.extend_from_slice(msg);
    v
}

/// 从一个字节流里读一条完整消息
pub fn read_msg<S: Read>(s: &mut S) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 || n > 65535 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "消息长度非法",
        ));
    }
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)?;
    Ok(buf)
}

/// 解析注册包
pub fn parse_hello(msg: &[u8]) -> Option<String> {
    if msg.len() < 2 || msg[0] != MSG_HELLO {
        return None;
    }
    let net = std::str::from_utf8(&msg[1..]).ok()?.trim();
    if net.is_empty() {
        None
    } else {
        Some(net.to_string())
    }
}

struct Member {
    net: String,
    /// 只用于写。读线程用独立句柄在另一侧阻塞，
    /// 所以这把锁永远不会被「阻塞中的读」占住，不会死锁。
    stream: Arc<Mutex<TcpStream>>,
}

/// 运行汇聚进程。
pub fn run(cfg: &LanCfg) -> Result<()> {
    let tun = Wintun::create(&cfg.adapter).context("创建 Wintun 网卡失败")?;
    if let Some(a) = cfg.addr.as_deref() {
        let a = a.trim();
        if !a.is_empty() {
            // 共享网卡承载整个 100.64.0.0/10
            #[cfg(windows)]
            let mut c = {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let mut c = std::process::Command::new("netsh");
                c.creation_flags(CREATE_NO_WINDOW);
                c
            };
            #[cfg(not(windows))]
            let mut c = std::process::Command::new("netsh");
            c.args(["interface", "ip", "set", "address", "name=", &cfg.adapter, "static", a,
                    "255.192.0.0"]);
            let _ = c.status();
            println!("[lan] 网卡 {} 地址 {}/10", cfg.adapter, a);
        }
    }
    println!("[lan] 单网卡 {} 已就绪（所有网络共用）", cfg.adapter);

    spawn_stats();
    let listener = TcpListener::bind(("127.0.0.1", cfg.port))
        .with_context(|| format!("监听 127.0.0.1:{} 失败", cfg.port))?;
    listener.set_nonblocking(true)?;
    println!("[lan] 成员接入端口 127.0.0.1:{}", cfg.port);

    let sw = Arc::new(Mutex::new(LanSwitch::new()));
    let members: Arc<Mutex<Vec<Member>>> = Arc::new(Mutex::new(Vec::new()));
    // 成员发来的帧经此通道交给主循环写网卡。
    // 不能主循环和读线程同时读同一个流——那会互相抢字节，帧被吞或错位。
    let (tx_tun, rx_tun) = std::sync::mpsc::channel::<Vec<u8>>();

    // 接入线程
    {
        let sw = sw.clone();
        let members = members.clone();
        std::thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Windows 上 accept 出来的套接字会继承监听套接字的非阻塞模式。
                    // 监听是非阻塞的（为了 accept 轮询），成员连接必须显式改回阻塞，
                    // 否则 read_exact 在数据未到时立刻报 WSAEWOULDBLOCK(10035)，
                    // 读线程直接退出 —— 表现为「HELLO 能收到、后续消息全丢」。
                    if let Err(e) = stream.set_nonblocking(false) {
                        eprintln!("[lan] 设置阻塞模式失败: {e}");
                        continue;
                    }
                    stream.set_nodelay(true).ok();
                    let reader = match stream.try_clone() {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                    let writer = Arc::new(Mutex::new(stream));
                    let net_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                    // 每个成员一个读线程
                    let (sw2, members2) = (sw.clone(), members.clone());
                    let st2 = writer;
                    let slot2 = net_slot.clone();
                    let tx2 = tx_tun.clone();
                    let mut rd = reader;
                    std::thread::spawn(move || {
                        loop {
                            let msg = match read_msg(&mut rd) {
                                Ok(m) => m,
                                Err(e) => {
                                    // 不能在出错时静默退出：读侧停了就再也收不到
                                    // 成员的任何消息（VIP 上报、帧），却毫无线索。
                                    eprintln!("[lan] 成员读取结束: {e}");
                                    return;
                                }
                            };
                            if let Some(net) = parse_hello(&msg) {
                                if let Ok(mut g) = sw2.lock() {
                                    g.add_member(&net);
                                }
                                if let Ok(mut slot) = slot2.lock() {
                                    *slot = Some(net.clone());
                                }
                                if let Ok(mut mv) = members2.lock() {
                                    mv.retain(|m| m.net != net);
                                    mv.push(Member {
                                        net: net.clone(),
                                        stream: st2.clone(),
                                    });
                                }
                                println!("[lan] 网络 {net} 已并入");
                                continue;
                            }
                            if msg.first() == Some(&MSG_FROM_MEMBER) && msg.len() > 1 {
                                // 成员解出来的帧：交给主循环写进网卡
                                C_MEM_IN.fetch_add(1, Ordering::Relaxed);
                                if tx2.send(msg[1..].to_vec()).is_err() {
                                    return;
                                }
                                continue;
                            }
                            if msg.first() == Some(&MSG_SET_VIP) {
                                let vip = std::str::from_utf8(&msg[1..]).unwrap_or("").trim();
                                if let (Ok(ip), Ok(slot)) = (vip.parse(), slot2.lock()) {
                                    if let Some(net) = slot.as_ref() {
                                        if let Ok(mut g) = sw2.lock() {
                                            g.upsert_peer(
                                                ip,
                                                PeerRoute {
                                                    net: net.clone(),
                                                    peer_id: 0,
                                                    device: String::new(),
                                                },
                                            );
                                        }
                                        println!("[lan] {net} 的地址 {ip}");
                                    }
                                }
                                continue;
                            }
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => return,
            }
        });
    }

    // 主循环：网卡 -> 成员
    loop {
        let frames = tun.recv_batch(50);
        if !frames.is_empty() {
            C_TUN_IN.fetch_add(frames.len() as u64, Ordering::Relaxed);
        }
        if frames.is_empty() {
            continue;
        }
        for frame in frames {
            let targets = {
                match sw.lock() {
                    Ok(g) => g.fanout(&frame),
                    Err(_) => continue,
                }
            };
            if targets.is_empty() {
                continue;
            }
            let mut payload = Vec::with_capacity(frame.len() + 1);
            payload.push(MSG_TO_MEMBER);
            payload.extend_from_slice(&frame);
            let packet = pack(&payload);
            if let Ok(mv) = members.lock() {
                for m in mv.iter().filter(|m| targets.contains(&m.net)) {
                    if let Ok(mut w) = m.stream.lock() {
                        if w.write_all(&packet).is_ok() {
                            C_TUN_FWD.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            // 成员 -> 网卡：只从通道取，不去碰成员的流
            while let Ok(frame) = rx_tun.try_recv() {
                if tun.send(&frame) {
                    C_TUN_OUT.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}


// ---------------------------------------------------------------- 进程内通道
//
// 实测：旧的「汇聚进程 + TCP 回环」方案比独占网卡多出约 360ms 延迟
// （独占 55ms vs 桥接 417ms），全部来自进程边界与数据拷贝。
//
// 这里把汇聚逻辑搬进调用进程：引擎线程与网卡同进程，帧走内存通道。
// Android 端一直就是这个结构（Hub + 管道），所以没有该问题。

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

struct LocalHub {
    sw: LanSwitch,
    tx: HashMap<String, Sender<Vec<u8>>>,
    tun: Option<std::sync::Arc<Wintun>>,
}

static LOCAL: std::sync::OnceLock<std::sync::Mutex<LocalHub>> = std::sync::OnceLock::new();

fn local() -> &'static std::sync::Mutex<LocalHub> {
    LOCAL.get_or_init(|| {
        std::sync::Mutex::new(LocalHub {
            sw: LanSwitch::new(),
            tx: HashMap::new(),
            tun: None,
        })
    })
}

/// 进程内桥接：引擎侧用它替代 TCP 连接。
pub struct LocalBridge {
    net: String,
    /// Receiver 不是 Sync，包一层 Mutex 才能让 Arc<BridgeAny> 跨线程共享
    rx: std::sync::Mutex<Receiver<Vec<u8>>>,
}

impl LocalBridge {
    pub fn connect(net: &str, adapter: &str) -> anyhow::Result<Self> {
        let (tx, rx) = channel::<Vec<u8>>();
        // 先建网卡（只建一次），再注册通道
        {
            let mut h = local().lock().map_err(|_| anyhow::anyhow!("锁中毒"))?;
            if h.tun.is_none() {
                let w = Wintun::create(adapter)?;
                h.tun = Some(std::sync::Arc::new(w));
                println!("[lan] 进程内网卡 {adapter} 已就绪（所有网络共用）");
            }
            h.sw.add_member(net);
            h.tx.insert(net.to_string(), tx);
        }
        spawn_local_dispatcher();
        println!("[lan] 已并入进程内共享网卡（网络 {net}）");
        Ok(Self {
            net: net.to_string(),
            rx: std::sync::Mutex::new(rx),
        })
    }

    pub fn set_vip(&self, vip: &str) {
        self.set_vips(&[vip.to_string()]);
    }

    pub fn set_vips(&self, vips: &[String]) {
        if let Ok(mut h) = local().lock() {
            for v in vips.iter().filter(|v| !v.is_empty()) {
                if let Ok(ip) = v.parse::<std::net::Ipv4Addr>() {
                    h.sw.upsert_peer(
                        ip,
                        PeerRoute {
                            net: self.net.clone(),
                            peer_id: 0,
                            device: String::new(),
                        },
                    );
                }
            }
        }
    }

    pub fn send_frame(&self, frame: &[u8]) -> std::io::Result<()> {
        let h = local().lock().map_err(|_| std::io::Error::other("锁中毒"))?;
        match h.tun.as_ref() {
            Some(t) if t.send(frame) => Ok(()),
            _ => Err(std::io::Error::other("网卡未就绪")),
        }
    }

    pub fn recv_frame(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        // 阻塞等待分派线程投递；读线程本就该阻塞
        let rx = match self.rx.lock() {
            Ok(r) => r,
            Err(_) => return Err(std::io::Error::other("锁中毒")),
        };
        match rx.recv() {
            Ok(f) => {
                let n = f.len().min(buf.len());
                buf[..n].copy_from_slice(&f[..n]);
                Ok(n)
            }
            Err(_) => Err(std::io::Error::other("通道已关闭")),
        }
    }
}

fn spawn_local_dispatcher() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if ONCE.set(()).is_err() {
        return;
    }
    std::thread::spawn(|| loop {
        let tun = match local().lock() {
            Ok(h) => h.tun.clone(),
            Err(_) => return,
        };
        let tun = match tun {
            Some(t) => t,
            None => {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
        };
        let frames = tun.recv_batch(5);
        if frames.is_empty() {
            continue;
        }
        if let Ok(h) = local().lock() {
            for frame in frames {
                let targets = h.sw.fanout(&frame);
                for t in targets {
                    if let Some(s) = h.tx.get(&t) {
                        let _ = s.send(frame.clone());
                    }
                }
            }
        }
    });
}

/// 引擎侧统一入口：有 VEYRA_LAN_PORT 走 TCP（兼容外部汇聚进程），
/// 否则走进程内通道（低延迟，推荐）。
pub enum BridgeAny {
    Tcp(Bridge),
    Local(LocalBridge),
}

impl BridgeAny {
    pub fn connect(net: &str, adapter: &str) -> anyhow::Result<Self> {
        match std::env::var("VEYRA_LAN_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
        {
            Some(port) => Ok(BridgeAny::Tcp(Bridge::connect(port, net)?)),
            None => Ok(BridgeAny::Local(LocalBridge::connect(net, adapter)?)),
        }
    }
    pub fn set_vip(&self, vip: &str) -> std::io::Result<()> {
        match self {
            BridgeAny::Tcp(b) => b.set_vip(vip),
            BridgeAny::Local(b) => {
                b.set_vip(vip);
                Ok(())
            }
        }
    }
    pub fn set_vips(&self, vips: &[String]) {
        if let BridgeAny::Local(b) = self {
            b.set_vips(vips);
        }
    }
    pub fn send_frame(&self, frame: &[u8]) -> std::io::Result<()> {
        match self {
            BridgeAny::Tcp(b) => b.send_frame(frame),
            BridgeAny::Local(b) => b.send_frame(frame),
        }
    }
    pub fn recv_frame(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            BridgeAny::Tcp(b) => b.recv_frame(buf),
            BridgeAny::Local(b) => b.recv_frame(buf),
        }
    }
}

/// 成员进程持有的桥接句柄。
pub struct Bridge {
    /// 读句柄：只有读线程用，永不与写方争锁
    reader: Mutex<TcpStream>,
    /// 写句柄：上报 VIP、发送帧都走这里
    writer: Mutex<TcpStream>,
    /// 共享网卡名（Windows 下用于 netsh 配地址）
    tap_name: String,
}

impl Bridge {
    /// 连接汇聚进程并注册网络。
    pub fn connect(port: u16, net: &str) -> Result<Self> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .with_context(|| format!("连接汇聚进程 127.0.0.1:{port} 失败"))?;
        stream.set_nodelay(true).ok();
        let mut hello = vec![MSG_HELLO];
        hello.extend_from_slice(net.as_bytes());
        stream.write_all(&pack(&hello))?;
        // 读写各用一个句柄：读线程会长时间阻塞在 read_msg，
        // 若与写方共用一把锁，set_vip 之类的写操作会被饿死 ——
        // 这正是之前「HELLO 能到、SET_VIP 到不了」的根因。
        let reader = stream.try_clone()?;
        println!("[lan] 已并入共享网卡（网络 {net}）");
        Ok(Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(stream),
            tap_name: std::env::var("VEYRA_LAN_TAP")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "lan0".to_string()),
        })
    }

    pub fn set_vip(&self, vip: &str) -> std::io::Result<()> {
        let mut v = vec![MSG_SET_VIP];
        v.extend_from_slice(vip.as_bytes());
        self.writer.lock().map_err(|_| std::io::Error::other("锁中毒"))?.write_all(&pack(&v))
    }

    pub fn send_frame(&self, frame: &[u8]) -> std::io::Result<()> {
        let mut v = Vec::with_capacity(frame.len() + 1);
        v.push(MSG_FROM_MEMBER);
        v.extend_from_slice(frame);
        self.writer.lock().map_err(|_| std::io::Error::other("锁中毒"))?.write_all(&pack(&v))
    }

    /// 收一个发给本网络的帧（非阻塞，无数据返回 WouldBlock）。
    pub fn recv_frame(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        // 必须阻塞读：TCP 是字节流，非阻塞下 read_exact 可能只读到半条消息，
        // 剩下的字节留在流里，之后所有消息都会错位。
        // 只锁 reader，写方用 writer，两者互不影响。
        let mut rd = self.reader.lock().map_err(|_| std::io::Error::other("锁中毒"))?;
        let msg = read_msg(&mut *rd)?;
        if msg.len() < 2 || msg[0] != MSG_TO_MEMBER {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "非帧消息",
            ));
        }
        let n = msg.len() - 1;
        buf[..n].copy_from_slice(&msg[1..]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 长度前缀往返() {
        let msg = b"\x01hello";
        let packed = pack(msg);
        assert_eq!(&packed[..4], &(6u32).to_be_bytes());
        let mut cur = std::io::Cursor::new(packed);
        assert_eq!(read_msg(&mut cur).unwrap(), msg.to_vec());
    }

    #[test]
    fn 非法长度被拒() {
        let mut cur = std::io::Cursor::new(vec![0u8, 0, 0, 0]);
        assert!(read_msg(&mut cur).is_err());
        let mut cur2 = std::io::Cursor::new(vec![0xffu8, 0xff, 0xff, 0xff]);
        assert!(read_msg(&mut cur2).is_err());
    }

    #[test]
    fn 注册消息解析() {
        let mut v = vec![MSG_HELLO];
        v.extend_from_slice(b"yake114514");
        assert_eq!(parse_hello(&v).as_deref(), Some("yake114514"));
        assert_eq!(parse_hello(&[MSG_HELLO]), None);
        assert_eq!(parse_hello(&[MSG_TO_MEMBER, b'a']), None);
    }
}
