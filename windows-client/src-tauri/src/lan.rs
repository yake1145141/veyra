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

    let listener = TcpListener::bind(("127.0.0.1", cfg.port))
        .with_context(|| format!("监听 127.0.0.1:{} 失败", cfg.port))?;
    listener.set_nonblocking(true)?;
    println!("[lan] 成员接入端口 127.0.0.1:{}", cfg.port);

    let sw = Arc::new(Mutex::new(LanSwitch::new()));
    let members: Arc<Mutex<Vec<Member>>> = Arc::new(Mutex::new(Vec::new()));

    // 接入线程
    {
        let sw = sw.clone();
        let members = members.clone();
        std::thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nodelay(true).ok();
                    let stream = Arc::new(Mutex::new(stream));
                    let net_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                    // 每个成员一个读线程
                    let (sw2, members2) = (sw.clone(), members.clone());
                    let st2 = stream.clone();
                    let slot2 = net_slot.clone();
                    std::thread::spawn(move || {
                        loop {
                            let msg = {
                                let mut s = match st2.lock() {
                                    Ok(s) => s,
                                    Err(_) => return,
                                };
                                match read_msg(&mut *s) {
                                    Ok(m) => m,
                                    Err(_) => return,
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
                    if let Ok(mut s) = m.stream.lock() {
                        let _ = s.write_all(&packet);
                    }
                }
            }
            // 成员 -> 网卡 在同一循环里做
            if let Ok(mv) = members.lock() {
                for m in mv.iter() {
                    let msg = {
                        let mut s = match m.stream.lock() {
                            Ok(s) => s,
                            Err(_) => continue,
                        };
                        s.set_nonblocking(true).ok();
                        match read_msg(&mut *s) {
                            Ok(v) => v,
                            Err(_) => continue,
                        }
                    };
                    if msg.first() == Some(&MSG_FROM_MEMBER) && msg.len() > 1 {
                        let _ = tun.send(&msg[1..]);
                    }
                }
            }
        }
    }
}

/// 成员进程持有的桥接句柄。
pub struct Bridge {
    stream: TcpStream,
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
        println!("[lan] 已并入共享网卡（网络 {net}）");
        Ok(Self { stream })
    }

    pub fn set_vip(&mut self, vip: &str) -> std::io::Result<()> {
        let mut v = vec![MSG_SET_VIP];
        v.extend_from_slice(vip.as_bytes());
        self.stream.write_all(&pack(&v))
    }

    pub fn send_frame(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let mut v = Vec::with_capacity(frame.len() + 1);
        v.push(MSG_FROM_MEMBER);
        v.extend_from_slice(frame);
        self.stream.write_all(&pack(&v))
    }

    /// 收一个发给本网络的帧（非阻塞，无数据返回 WouldBlock）。
    pub fn recv_frame(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_nonblocking(true)?;
        let msg = read_msg(&mut self.stream)?;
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
