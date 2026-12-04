//! 控制面会话：TCP 连接 + 版本握手 + 帧收发
//!
//! 实测建立序列（Windows 侧抓包 + Frida 对照）：
//!   C->S  00 00 00 04 | 03 00 00 00        版本号 = 3（u32 LE）
//!   C->S  00 00 00 c0 | <192B 密钥交换块>
//!   S->C  ...                              服务器握手（加密）
//!   C<->S 00 00 00 20 | <32B>              保活

use crate::proto::{self, Record};
use anyhow::{Context, Result};
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// 控制端口（ServerAddress 直连用）
pub const PORT_DIRECT: u16 = 17301;
/// 代理/失败服务器端口（与 HTTPS 同端口）
pub const PORT_PROXY: u16 = 443;

pub fn version_payload() -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&3u32.to_le_bytes());
    v
}

pub struct Session {
    stream: TcpStream,
    pub peer: SocketAddr,
}

impl Session {
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self> {
        let sa: SocketAddr = addr
            .to_socket_addrs()
            .with_context(|| format!("解析 {addr} 失败"))?
            .next()
            .context("无可用地址")?;
        let stream =
            TcpStream::connect_timeout(&sa, timeout).with_context(|| format!("连接 {sa} 失败"))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        let mut s = Self { stream, peer: sa };
        s.send(&version_payload())?;
        Ok(s)
    }

    pub fn send(&mut self, payload: &[u8]) -> Result<()> {
        proto::write_frame(&mut self.stream, payload)
    }

    pub fn recv(&mut self) -> Result<Vec<u8>> {
        proto::read_frame(&mut self.stream)
    }

    /// 读若干帧并打印（探针模式）
    pub fn drain(&mut self, dur: Duration) -> Result<usize> {
        let start = Instant::now();
        let mut n = 0;
        while start.elapsed() < dur {
            match self.recv() {
                Ok(f) => {
                    n += 1;
                    println!("  [{}B] {}", f.len(), hex::encode(&f[..f.len().min(64)]));
                    if let Ok(recs) = proto::parse_records(&f) {
                        for r in &recs {
                            println!("      tag=0x{:02x} len={}", r.tag, r.data.len());
                        }
                    }
                }
                Err(e) => {
                    if let Some(io) = e.downcast_ref::<std::io::Error>() {
                        if io.kind() == std::io::ErrorKind::WouldBlock
                            || io.kind() == std::io::ErrorKind::TimedOut
                        {
                            continue;
                        }
                    }
                    return Err(e);
                }
            }
        }
        Ok(n)
    }
}

pub fn build_keepalive(rid: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend(Record::new(proto::tag::KIND, 1u32.to_be_bytes().to_vec()).encode());
    let mut body = Vec::new();
    body.extend_from_slice(&rid.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes());
    v.extend(Record::new(proto::tag::RID, body).encode());
    v
}

pub fn write_handshake<W: Write>(w: &mut W) -> Result<()> {
    proto::write_frame(w, &version_payload())
}