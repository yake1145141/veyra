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
/// 保留：协议早期用于握手，当前由控制面 JSON 承担。
/// 保留常量是为了不与既有部署的帧编号冲突，不删除。
#[allow(dead_code)]
pub const KIND_HELLO: u8 = 2;

pub const HEADER_LEN: usize = 2 + 1 + 1 + 4 + 12;
pub const TAG_LEN: usize = 16;
/// 单个帧的最大长度。
///
/// 服务端默认按 `max_packet_bytes = 2048` 丢弃超长 UDP 包，所以发送端必须在
/// 加密前就拒绝超限的明文——否则包会被对端或服务端静默丢弃，表现为
/// 「大包丢失但小包正常」这种极难排查的故障。
pub const MAX_FRAME: usize = 2048;

/// 明文负载上限：总帧长减去头部（20 字节）与认证标签（16 字节）。
pub const MAX_PAYLOAD: usize = MAX_FRAME - HEADER_LEN - TAG_LEN;

#[derive(Debug, Clone)]
pub struct Frame {
    pub kind: u8,
    pub src: u32,
    pub body: Vec<u8>,
}

pub fn seal(kind: u8, src: u32, psk: &[u8; 32], body: &[u8]) -> Result<Vec<u8>> {
    // 超限直接报错，而不是生成一个注定被丢弃的包
    if body.len() > MAX_PAYLOAD {
        return Err(anyhow!(
            "负载 {} 字节超过单帧上限 {} 字节（请调小 MTU）",
            body.len(),
            MAX_PAYLOAD
        ));
    }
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

/// 只读报文头里的发送者 id，不解密。
///
/// `src_id` 在头部是明文，且被 AAD 绑定（改了会解密失败），因此可以在
/// 选择解密密钥**之前**就知道这包是谁发的，从而按对端挑会话密钥。
pub fn peek_src(buf: &[u8]) -> Option<u32> {
    if buf.len() < HEADER_LEN + TAG_LEN || &buf[0..2] != MAGIC || buf[2] != VER {
        return None;
    }
    Some(u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]))
}

/// 先用会话密钥试解，失败再回落到长期密钥。
///
/// 回退是必须的：握手有先后，对端可能已切到会话密钥而本端刚建立会话，
/// 或反过来。只认一种会丢包，而且丢的是"突然开始不通"这种最难查的故障。
pub fn open_either(session: Option<&[u8; 32]>, psk: &[u8; 32], buf: &[u8]) -> Option<Frame> {
    if let Some(k) = session {
        if let Some(f) = open(k, buf) {
            return Some(f);
        }
    }
    open(psk, buf)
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
/// 保留：独立打洞帧。当前直连探测复用 `KIND_PING`（见 client.rs），
/// 该常量与 `punch()` 暂未接入主路径。保留是为了不与既有帧编号冲突。
#[allow(dead_code)]
pub const KIND_PUNCH: u8 = 3;
pub const KIND_PING: u8 = 6;
pub const KIND_PONG: u8 = 7;
/// 保留：回显帧，当前未使用。
#[allow(dead_code)]
pub const KIND_ECHO: u8 = 4;

/// 打洞包：密封的空负载（带 src id，接收方据此确认直连可用）。
/// 当前未接入主路径，见 `KIND_PUNCH` 的说明。
#[allow(dead_code)]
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

#[cfg(test)]
mod tests {
    use super::*;

    fn psk() -> [u8; 32] {
        [7u8; 32]
    }

    #[test]
    fn 封包与解包可往返() {
        let body = b"hello veyra".to_vec();
        let sealed = seal(KIND_DATA, 42, &psk(), &body).expect("seal 应成功");
        let f = open(&psk(), &sealed).expect("open 应成功");
        assert_eq!(f.kind, KIND_DATA);
        assert_eq!(f.src, 42);
        assert_eq!(f.body, body);
    }

    #[test]
    fn 错误的密钥无法解包() {
        let sealed = seal(KIND_DATA, 1, &psk(), b"secret").expect("seal 应成功");
        let mut wrong = psk();
        wrong[0] ^= 0xFF;
        assert!(open(&wrong, &sealed).is_none(), "错误密钥必须解不开");
    }

    #[test]
    fn 可以在解密前读到发送者() {
        let sealed = seal(KIND_DATA, 0xDEAD_BEEF, &psk(), b"x").expect("seal 应成功");
        assert_eq!(peek_src(&sealed), Some(0xDEAD_BEEF));
        // 太短或魔数不对时不给结论，避免把垃圾数据当帧
        assert!(peek_src(&sealed[..10]).is_none());
        let mut bad = sealed.clone();
        bad[0] = b'X';
        assert!(peek_src(&bad).is_none());
    }

    #[test]
    fn 会话密钥优先且可回落到长期密钥() {
        let long_term = psk();
        let session = [9u8; 32];
        let body = b"payload".to_vec();

        // 用会话密钥封的包：给了会话密钥就能解
        let sealed_session = seal(KIND_DATA, 5, &session, &body).expect("seal 应成功");
        let f = open_either(Some(&session), &long_term, &sealed_session).expect("应解出");
        assert_eq!(f.body, body);

        // 用长期密钥封的包：即使本端已有会话，也必须能回落解开。
        // 这是握手时序不一致时不丢包的保证。
        let sealed_long = seal(KIND_DATA, 5, &long_term, &body).expect("seal 应成功");
        let f2 = open_either(Some(&session), &long_term, &sealed_long).expect("应回落到 psk");
        assert_eq!(f2.body, body);

        // 没有会话时就是普通 psk 解包
        let f3 = open_either(None, &long_term, &sealed_long).expect("应解出");
        assert_eq!(f3.body, body);

        // 两个密钥都不对时必须失败，不能"解出"垃圾
        let mut wrong = long_term;
        wrong[1] ^= 0xFF;
        assert!(open_either(Some(&session), &wrong, &sealed_long).is_none());
    }

    #[test]
    fn 篡改密文会被认证标签拒绝() {
        let mut sealed = seal(KIND_DATA, 1, &psk(), b"secret").expect("seal 应成功");
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(open(&psk(), &sealed).is_none(), "篡改必须被检测到");
    }

    #[test]
    fn 篡改帧类型会被_aad_拒绝() {
        let mut sealed = seal(KIND_DATA, 1, &psk(), b"secret").expect("seal 应成功");
        // kind 在头部第 4 字节（MAGIC 2 + VER 1）
        sealed[3] = KIND_DATA_L3;
        assert!(open(&psk(), &sealed).is_none(), "AAD 绑定 kind，改类型必须失败");
    }

    #[test]
    fn 篡改来源_id_会被_aad_拒绝() {
        let mut sealed = seal(KIND_DATA, 1, &psk(), b"secret").expect("seal 应成功");
        sealed[4] ^= 0xFF;
        assert!(open(&psk(), &sealed).is_none(), "AAD 绑定 src，改来源必须失败");
    }

    #[test]
    fn 超长负载在发送端就被拒绝() {
        // 刚好等于上限：应成功
        let ok = vec![0u8; MAX_PAYLOAD];
        assert!(seal(KIND_DATA, 1, &psk(), &ok).is_ok(), "上限内应成功");

        // 超过一字节：应失败，而不是生成注定被丢弃的包
        let too_big = vec![0u8; MAX_PAYLOAD + 1];
        let err = seal(KIND_DATA, 1, &psk(), &too_big);
        assert!(err.is_err(), "超限必须报错，不能静默生成包");
    }

    #[test]
    fn 帧长常量自洽() {
        assert_eq!(MAX_FRAME, HEADER_LEN + MAX_PAYLOAD + TAG_LEN);
        assert_eq!(HEADER_LEN, 20);
        assert_eq!(TAG_LEN, 16);
    }

    #[test]
    fn 过短的包被安全拒绝() {
        assert!(open(&psk(), b"").is_none());
        assert!(open(&psk(), b"RV").is_none());
        assert!(open(&psk(), &[0u8; HEADER_LEN + TAG_LEN - 1]).is_none());
    }

    #[test]
    fn 错误魔数被拒绝() {
        let mut sealed = seal(KIND_DATA, 1, &psk(), b"x").expect("seal 应成功");
        sealed[0] = b'X';
        assert!(open(&psk(), &sealed).is_none());
    }

    #[test]
    fn 每次加密的_nonce_不同() {
        let a = seal(KIND_DATA, 1, &psk(), b"same").expect("seal 应成功");
        let b = seal(KIND_DATA, 1, &psk(), b"same").expect("seal 应成功");
        // 相同明文 + 相同密钥，密文必须不同（nonce 随机）
        assert_ne!(a, b, "nonce 必须每次随机，否则 ChaCha20-Poly1305 会被攻破");
        // nonce 位于 [8..20]，两次必须不同
        assert_ne!(&a[8..20], &b[8..20], "nonce 不得重复");
    }
}


