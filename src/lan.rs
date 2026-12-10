//! 单网卡多网络的汇聚进程（Linux）。
//!
//! ## 为什么单独一个进程
//!
//! 现有客户端是「一个进程管一个网络、开一张网卡」。要让多个网络共用一张
//! 网卡，有两条路：
//!
//! 1. 把引擎改成单进程多成员 —— 要重写 `client.rs` 的主循环，改动极大
//! 2. 保留每个网络一个进程，但把网卡的读写换成与汇聚进程通信
//!
//! 这里选第 2 条：`client.rs` 只需把「读网卡/写网卡」改成「读/写本地套接字」，
//! 其余注册、加密、打洞逻辑一行不改。汇聚进程独占网卡，按目标地址在
//! 网络之间转发，用的正是 [`veyra_core::switch::LanSwitch`]。
//!
//! ## 线协议
//!
//! 成员进程首次发包前先注册，之后收发的都是裸以太网帧：
//!
//! ```text
//! 成员 -> 汇聚：  0x01 || 网络名          （注册）
//! 成员 -> 汇聚：  0x02 || 以太网帧         （要发出去）
//! 汇聚 -> 成员：  0x03 || 以太网帧         （收到的包）
//! ```
//!
//! 单个数据报就是一条消息，不做分片：虚拟网卡 MTU 1400，加上 1 字节类型
//! 远小于 Unix 数据报上限。

#![cfg(unix)]

use std::io;
use std::net::Ipv4Addr;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use veyra_core::router::PeerRoute;
use veyra_core::switch::{dst_ipv4, LanSwitch};

use crate::tap;

/// 消息类型
pub const MSG_HELLO: u8 = 0x01;
pub const MSG_FROM_MEMBER: u8 = 0x02;
pub const MSG_TO_MEMBER: u8 = 0x03;
/// 成员上报自己的虚拟地址，汇聚进程据此建立单播路由
pub const MSG_SET_VIP: u8 = 0x04;

/// 汇聚进程的运行参数
pub struct LanCfg {
    /// 本地套接字路径，成员进程连这个
    pub socket: String,
    /// 网卡名
    pub tap: String,
    /// 给共享网卡配的地址（虚拟 IP），形如 100.99.191.94
    pub addr: Option<String>,
}

/// 成员在网络里的登记信息。汇聚进程靠它反查「这个套接字是哪个网络」。
struct Member {
    net: String,
    /// 成员自己的套接字路径（Unix 数据报只能按路径发送）
    path: std::path::PathBuf,
}

/// 解析成员发来的注册包。返回网络名。
pub fn parse_hello(msg: &[u8]) -> Option<String> {
    if msg.len() < 2 || msg[0] != MSG_HELLO {
        return None;
    }
    let net = std::str::from_utf8(&msg[1..]).ok()?.trim();
    if net.is_empty() {
        return None;
    }
    Some(net.to_string())
}

/// 打包一条「发往成员」的帧。
pub fn pack_to_member(frame: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(frame.len() + 1);
    v.push(MSG_TO_MEMBER);
    v.extend_from_slice(frame);
    v
}

/// 拆出「来自成员」的帧。
pub fn unpack_from_member(msg: &[u8]) -> Option<&[u8]> {
    if msg.len() < 2 || msg[0] != MSG_FROM_MEMBER {
        return None;
    }
    Some(&msg[1..])
}

/// 运行汇聚进程。
pub fn run(cfg: &LanCfg) -> Result<()> {
    let _ = std::fs::remove_file(&cfg.socket);
    let sock = UnixDatagram::bind(&cfg.socket)
        .with_context(|| format!("绑定汇聚套接字 {} 失败", cfg.socket))?;
    // 必须非阻塞：主循环靠 WouldBlock 退出排空循环。
    // 设成阻塞的话，处理完第一条消息后第二次 recv_from 会永久阻塞，
    // 整个汇聚停摆——两个方向都断。
    sock.set_nonblocking(true)?;
    println!("[lan] 汇聚套接字 {}", cfg.socket);

    let mut dev = tap::TapDevice::open(&cfg.tap, tap::Mode::L3)?;
    tap::up(&dev.name, 1400)?;
    dev.set_nonblocking(false)?;
    if let Some(a) = cfg.addr.as_deref() {
        if !a.trim().is_empty() {
            // 一张网卡承载整个 100.64.0.0/10，不再按网络划 /24
            match tap::add_addr(&dev.name, &format!("{}/10", a.trim())) {
                Ok(()) => println!("[lan] 地址 {}/10 已配置", a.trim()),
                Err(e) => eprintln!("[lan] 配置地址失败: {e}"),
            }
        }
    }
    println!("[lan] 单网卡 {} 已就绪（所有网络共用）", dev.name);

    let mut sw = LanSwitch::new();
    let mut members: Vec<Member> = Vec::new();
    let mut buf = vec![0u8; 65536];

    loop {
        let mut fds = vec![
            libc::pollfd {
                fd: dev.fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: sock.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 200) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }

        // ---- 网卡 -> 成员：按目标地址决定发给哪几个网络 ----
        if fds[0].revents & libc::POLLIN != 0 {
            // 一次 poll 可能有多帧待读。只读一帧会让突发流量排队等下一次
            // poll，表现为延迟抖动与丢包。
            for _ in 0..64 {
                let len = match dev.recv_frame(&mut buf) {
                    Ok(n) if n > 0 => n,
                    _ => break,
                };
                let frame = &buf[..len];
                let targets = sw.fanout(frame);
                for net in targets {
                    if let Some(m) = members.iter().find(|m| m.net == net) {
                        let _ = sock.send_to(&pack_to_member(frame), &m.path);
                    }
                }
            }
        }

        // ---- 成员 -> 网卡 ----
        if fds[1].revents & libc::POLLIN != 0 {
            loop {
                match sock.recv_from(&mut buf) {
                    Ok((len, addr)) => {
                        let msg = &buf[..len];
                        if let Some(net) = parse_hello(msg) {
                            let Some(path) = addr.as_pathname().map(|p| p.to_path_buf()) else {
                                continue;
                            };
                            members.retain(|m| m.net != net);
                            members.push(Member {
                                net: net.clone(),
                                path,
                            });
                            sw.add_member(&net);
                            println!("[lan] 网络 {net} 已并入（共 {} 个）", members.len());
                            continue;
                        }
                        if msg.first() == Some(&MSG_SET_VIP) {
                            // 成员拿到虚拟 IP 后上报，汇聚才能把单播路由到它
                            let vip = std::str::from_utf8(&msg[1..]).ok().unwrap_or("").trim();
                            if let Ok(ip) = vip.parse::<Ipv4Addr>() {
                                if let Some(m) = members
                                    .iter()
                                    .find(|m| Some(&m.path) == addr.as_pathname().map(|p| p.to_path_buf()).as_ref())
                                {
                                    sw.upsert_peer(
                                        ip,
                                        PeerRoute {
                                            net: m.net.clone(),
                                            peer_id: 0,
                                            device: String::new(),
                                        },
                                    );
                                    println!("[lan] {} 的地址 {}", m.net, ip);
                                }
                            }
                            continue;
                        }
                        if let Some(frame) = unpack_from_member(msg) {
                            // 顺手把这个网络的单播地址登记进交换表，
                            // 未知目标才算真正未知
                            if let Some(dst) = dst_ipv4(frame) {
                                let sender = addr.as_pathname().map(|p| p.to_path_buf());
                                let net = members
                                    .iter()
                                    .find(|m| Some(&m.path) == sender.as_ref())
                                    .map(|m| m.net.clone());
                                if let Some(net) = net {
                                    sw.upsert_peer(
                                        dst,
                                        PeerRoute {
                                            net,
                                            peer_id: 0,
                                            device: String::new(),
                                        },
                                    );
                                }
                            }
                            // 交付失败必须可见：之前是 let _ 吞掉，
                            // 导致「引擎说交付了、网卡上却什么都没抓到」而无从排查
                            if let Err(e) = dev.send_frame(frame) {
                                eprintln!("[lan] 写网卡失败: {e}");
                            }
                        }
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        std::thread::sleep(Duration::from_millis(0));
    }
}

/// 一个成员进程持有的桥接句柄：替代直接读写网卡。
pub struct Bridge {
    sock: UnixDatagram,
    /// 共享网卡名（成员要往它上面加自己的虚拟 IP）
    tap_name: String,
}

impl Bridge {
    /// 连接汇聚进程并完成注册。
    pub fn connect(path: &Path, net: &str) -> Result<Self> {
        // 必须绑定自己的路径：Unix 数据报无法回发到匿名地址
        let my_path = path.with_extension(format!("m.{}", std::process::id()));
        let _ = std::fs::remove_file(&my_path);
        let sock = UnixDatagram::bind(&my_path)?;
        sock.connect(path)
            .with_context(|| format!("连接汇聚套接字 {} 失败", path.display()))?;
        let mut hello = vec![MSG_HELLO];
        hello.extend_from_slice(net.as_bytes());
        sock.send(&hello)?;
        let tap_name = std::env::var("VEYRA_LAN_TAP")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "lan0".to_string());
        // 必须非阻塞：客户端的主循环靠 recv 返回 WouldBlock 才会继续跑，
        // 阻塞在这里就再也处理不了服务端的 Peers 回复（VIP 就永远拿不到）
        sock.set_nonblocking(true)?;
        println!("[lan] 已并入汇聚网卡 {tap_name}（网络 {net}）");
        Ok(Self { sock, tap_name })
    }

    /// 把网卡上要发的帧交给汇聚进程。
    pub fn send_frame(&self, frame: &[u8]) -> io::Result<()> {
        let mut v = Vec::with_capacity(frame.len() + 1);
        v.push(MSG_FROM_MEMBER);
        v.extend_from_slice(frame);
        self.sock.send(&v).map(|_| ())
    }

    /// 收一个发给本网络的帧。
    pub fn recv_frame(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut tmp = vec![0u8; buf.len() + 1];
        let n = self.sock.recv(&mut tmp)?;
        if n < 2 || tmp[0] != MSG_TO_MEMBER {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "非帧消息"));
        }
        let len = n - 1;
        buf[..len].copy_from_slice(&tmp[1..n]);
        Ok(len)
    }

    pub fn fd(&self) -> i32 {
        self.sock.as_raw_fd()
    }

    /// 上报自己的虚拟地址，让汇聚进程建立单播路由。
    pub fn set_vip(&self, vip: &str) -> io::Result<()> {
        let mut v = Vec::with_capacity(vip.len() + 1);
        v.push(MSG_SET_VIP);
        v.extend_from_slice(vip.as_bytes());
        self.sock.send(&v).map(|_| ())
    }

    /// 共享网卡名
    pub fn tap_name(&self) -> &str {
        &self.tap_name
    }
}

/// 供客户端判断某个地址是否落在大局域网段内。
pub fn in_big_lan(ip: Ipv4Addr) -> bool {
    veyra_core::router::in_big_lan(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 注册消息往返() {
        let mut v = vec![MSG_HELLO];
        v.extend_from_slice(b"yake114514");
        assert_eq!(parse_hello(&v).as_deref(), Some("yake114514"));
        // 空网络名不接受
        assert_eq!(parse_hello(&[MSG_HELLO]), None);
        // 类型不对不接受
        assert_eq!(parse_hello(&[MSG_TO_MEMBER, b'a']), None);
    }

    #[test]
    fn 帧消息往返() {
        let frame = vec![1u8, 2, 3, 4, 5];
        let packed = pack_to_member(&frame);
        assert_eq!(packed[0], MSG_TO_MEMBER);
        assert_eq!(&packed[1..], &frame[..]);

        let mut from = vec![MSG_FROM_MEMBER];
        from.extend_from_slice(&frame);
        assert_eq!(unpack_from_member(&from), Some(&frame[..]));
        // 空帧不接受
        assert_eq!(unpack_from_member(&[MSG_FROM_MEMBER]), None);
    }
}
