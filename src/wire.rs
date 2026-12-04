//! 自建数据面报文格式
//!
//! 点对点/UDP 帧：
//!   "RV" | ver(1) | kind(1) | src_id(4,BE) | nonce(12) | ChaCha20-Poly1305 密文
//! 经 supernode 中继时再套一层路由头：
//!   "RR" | dest_id(4,BE) | <上面的帧>
//!
//! AAD = kind || src_id，绑定了头部字段，防止被改。

use anyhow::{anyhow, Result};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;

pub const MAGIC: &[u8; 2] = b"RV";
pub const ROUTE_MAGIC: &[u8; 2] = b"RR";
pub const VER: u8 = 1;

pub const KIND_DATA: u8 = 1;
pub const KIND_HELLO: u8 = 2;

pub const HEADER_LEN: usize = 2 + 1 + 1 + 4 + 12;
pub const TAG_LEN: usize = 16;
pub const MAX_FRAME: usize = 2048;

#[derive(Debug, Clone)]
pub struct Frame {
    pub kind: u8,
    pub src: u32,
    pub body: Vec<u8>,
}

pub fn seal(kind: u8, src: u32, psk: &[u8; 32], body: &[u8]) -> Result<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(psk));
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let sb = src.to_be_bytes();
    let aad = [kind, sb[0], sb[1], sb[2], sb[3]];
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), Payload { msg: body, aad: &aad })
        .map_err(|_| anyhow!("encrypt failed"))?;
    let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.push(VER);
    out.push(kind);
    out.extend_from_slice(&sb);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn open(psk: &[u8; 32], buf: &[u8]) -> Option<Frame> {
    if buf.len() < HEADER_LEN + TAG_LEN || &buf[0..2] != MAGIC || buf[2] != VER {
        return None;
    }
    let kind = buf[3];
    let src = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let nonce = &buf[8..20];
    let ct = &buf[20..];
    let sb = src.to_be_bytes();
    let aad = [kind, sb[0], sb[1], sb[2], sb[3]];
    let cipher = ChaCha20Poly1305::new(Key::from_slice(psk));
    let pt = cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &aad })
        .ok()?;
    Some(Frame { kind, src, body: pt })
}

/// 包一层中继路由头
pub fn wrap_route(dest: u32, inner: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + inner.len());
    out.extend_from_slice(ROUTE_MAGIC);
    out.extend_from_slice(&dest.to_be_bytes());
    out.extend_from_slice(inner);
    out
}

pub fn parse_route(buf: &[u8]) -> Option<(u32, &[u8])> {
    if buf.len() >= 6 && &buf[0..2] == ROUTE_MAGIC {
        let d = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]);
        Some((d, &buf[6..]))
    } else {
        None
    }
}

/// MAC 工具
pub fn is_broadcast_or_multicast(mac: &[u8]) -> bool {
    mac.len() >= 6 && (mac[0] & 0x01) != 0
}
pub const KIND_PUNCH: u8 = 3;
pub const KIND_PING: u8 = 6;
pub const KIND_PONG: u8 = 7;
pub const KIND_ECHO: u8 = 4;

/// 打洞包：密封的空负载（带 src id，接收方据此确认直连可用）
pub fn punch(psk: &[u8; 32], src: u32) -> Vec<u8> {
    seal(KIND_PUNCH, src, psk, b"").unwrap_or_default()
}

/// 放大 UDP 收发缓冲（吞吐关键，跨平台）
pub fn tune_socket(sock: &std::net::UdpSocket, bytes: i32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = sock.as_raw_fd();
        unsafe {
            let mut ok = true;
            if libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                &bytes as *const i32 as *const libc::c_void,
                std::mem::size_of::<i32>() as libc::socklen_t,
            ) < 0
            {
                ok = false;
            }
            if libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                &bytes as *const i32 as *const libc::c_void,
                std::mem::size_of::<i32>() as libc::socklen_t,
            ) < 0
            {
                ok = false;
            }
            ok
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        let s = sock.as_raw_socket() as usize;
        extern "system" {
            fn setsockopt(s: usize, level: i32, name: i32, val: *const i8, len: i32) -> i32;
        }
        unsafe {
            let mut ok = true;
            if setsockopt(s, -1, 0x1002, &bytes as *const i32 as *const i8, 4) != 0 {
                ok = false;
            }
            if setsockopt(s, -1, 0x1001, &bytes as *const i32 as *const i8, 4) != 0 {
                ok = false;
            }
            ok
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (sock, bytes);
        false
    }
}
pub const KIND_DATA_L3: u8 = 5;

/// 从 IP 包里取目的地址
pub fn dst_ip(pkt: &[u8]) -> Option<Vec<u8>> {
    if pkt.is_empty() {
        return None;
    }
    match pkt[0] >> 4 {
        4 if pkt.len() >= 20 => Some(pkt[16..20].to_vec()),
        6 if pkt.len() >= 40 => Some(pkt[24..40].to_vec()),
        _ => None,
    }
}

/// 是否广播/组播（L3 视角）
pub fn is_bcast_ip(pkt: &[u8]) -> bool {
    if pkt.is_empty() {
        return false;
    }
    match pkt[0] >> 4 {
        4 if pkt.len() >= 20 => {
            let d = &pkt[16..20];
            d == [255, 255, 255, 255] || (d[0] & 0xF0) == 0xE0
        }
        6 if pkt.len() >= 40 => pkt[24] == 0xFF,
        _ => false,
    }
}

/// 以太帧 → IP 包（仅 IPv4/IPv6 有效载荷）
pub fn eth_to_ip(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() < 34 {
        return None;
    }
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    match ethertype {
        0x0800 | 0x86DD => Some(&frame[14..]),
        _ => None,
    }
}

/// IP 包 → 以太帧（L2 节点收到 L3 对端数据时用；dst 用广播，内核照样处理）
pub fn ip_to_eth(ip: &[u8], src_mac: [u8; 6], dst_mac: [u8; 6]) -> Vec<u8> {
    let mut f = Vec::with_capacity(14 + ip.len());
    f.extend_from_slice(&dst_mac);
    f.extend_from_slice(&src_mac);
    let ethertype: u16 = if ip.first().map(|b| b >> 4) == Some(6) { 0x86DD } else { 0x0800 };
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(ip);
    f
}

/// 节点专属虚拟 MAC：02:52:<id 4 字节>
pub fn synthetic_mac(id: u32) -> [u8; 6] {
    let b = id.to_be_bytes();
    [0x02, 0x52, b[0], b[1], b[2], b[3]]
}

/// 解析 ARP 请求：(发送方 MAC, 发送方 IP, 目标 IP)
pub fn parse_arp_request(frame: &[u8]) -> Option<([u8; 6], [u8; 4], [u8; 4])> {
    if frame.len() < 42 {
        return None;
    }
    if u16::from_be_bytes([frame[12], frame[13]]) != 0x0806 {
        return None;
    }
    if u16::from_be_bytes([frame[20], frame[21]]) != 1 {
        return None;
    }
    let mut smac = [0u8; 6];
    smac.copy_from_slice(&frame[22..28]);
    let sip = [frame[28], frame[29], frame[30], frame[31]];
    let tip = [frame[38], frame[39], frame[40], frame[41]];
    Some((smac, sip, tip))
}

/// 构造 ARP 应答帧
pub fn arp_reply(
    our_mac: [u8; 6],
    reply_mac: [u8; 6],
    reply_ip: [u8; 4],
    peer_mac: [u8; 6],
    peer_ip: [u8; 4],
) -> Vec<u8> {
    let mut f = Vec::with_capacity(42);
    f.extend_from_slice(&peer_mac);
    f.extend_from_slice(&our_mac);
    f.extend_from_slice(&[0x08, 0x06]);
    f.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
    f.extend_from_slice(&reply_mac);
    f.extend_from_slice(&reply_ip);
    f.extend_from_slice(&peer_mac);
    f.extend_from_slice(&peer_ip);
    f
}

/// 取网卡 MAC
pub fn iface_mac(ifname: &str) -> Option<[u8; 6]> {
    let s = std::fs::read_to_string(format!("/sys/class/net/{ifname}/address")).ok()?;
    let mut out = [0u8; 6];
    for (i, part) in s.trim().split(':').enumerate() {
        if i >= 6 {
            return None;
        }
        out[i] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(out)
}
