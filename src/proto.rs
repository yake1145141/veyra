//! Radmin VPN 帧与 TLV 编解码
//!
//! 传输层：`u32 BE length | payload`
//! 应用层：`tag(u8) | length(u24 BE) | payload` 的记录序列

use anyhow::{bail, Result};
use std::io::{Read, Write};

/// 一帧的最大长度（防御性上限）
pub const MAX_FRAME: usize = 1 << 20;

/// 从流里读一帧（长度前缀）
pub fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    if len > MAX_FRAME {
        bail!("frame too large: {}", len);
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// 写一帧
pub fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> Result<()> {
    w.write_all(&(payload.len() as u32).to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

/// 一条 TLV 记录
#[derive(Debug, Clone)]
pub struct Record {
    pub tag: u8,
    pub data: Vec<u8>,
}

impl Record {
    pub fn new(tag: u8, data: Vec<u8>) -> Self {
        Self { tag, data }
    }

    /// 构造记录（tag + u24 长度 + 数据）
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(4 + self.data.len());
        v.push(self.tag);
        let l = self.data.len() as u32;
        v.extend_from_slice(&l.to_be_bytes()[1..]); // 取低 3 字节
        v.extend_from_slice(&self.data);
        v
    }

    pub fn as_u32(&self) -> Option<u32> {
        if self.data.len() == 4 {
            Some(u32::from_be_bytes([self.data[0], self.data[1], self.data[2], self.data[3]]))
        } else {
            None
        }
    }

    pub fn as_u32_le(&self) -> Option<u32> {
        if self.data.len() == 4 {
            Some(u32::from_le_bytes([self.data[0], self.data[1], self.data[2], self.data[3]]))
        } else {
            None
        }
    }
}

/// 解析记录序列
pub fn parse_records(buf: &[u8]) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        if i + 4 > buf.len() {
            bail!("truncated record header at {}", i);
        }
        let tag = buf[i];
        let len = ((buf[i + 1] as usize) << 16) | ((buf[i + 2] as usize) << 8) | (buf[i + 3] as usize);
        i += 4;
        if i + len > buf.len() {
            bail!("truncated record body: tag=0x{:02x} len={} avail={}", tag, len, buf.len() - i);
        }
        out.push(Record::new(tag, buf[i..i + len].to_vec()));
        i += len;
    }
    Ok(out)
}

/// 已知 tag（实测）
pub mod tag {
    /// 消息类型 / 标志（4 字节）
    pub const KIND: u8 = 0x10;
    /// RID(4) + 保留(4)
    pub const RID: u8 = 0x20;
    /// 密钥交换块（0xC0）
    pub const KEYX: u8 = 0x30;
    /// 加密载荷块（0xC0）
    pub const SEALED: u8 = 0x60;
    /// 校验/MAC（0x14）
    pub const MAC: u8 = 0x70;
}

/// 把未知结构打成可读的 hexdump + 递归 TLV 试探
pub fn dump(buf: &[u8], indent: usize) -> String {
    let pad = " ".repeat(indent);
    let mut s = String::new();
    match parse_records(buf) {
        Ok(recs) if !recs.is_empty() && recs.iter().all(|r| r.data.len() <= buf.len()) => {
            for r in recs {
                s.push_str(&format!("{}tag=0x{:02x} len={}\n", pad, r.tag, r.data.len()));
                if let Some(v) = r.as_u32() {
                    s.push_str(&format!("{}  u32={} (0x{:08x})\n", pad, v, v));
                }
                if r.data.len() > 8 {
                    s.push_str(&format!("{}  {}", pad, hex::encode(&r.data[..r.data.len().min(48)])));
                    s.push('\n');
                }
                // 尝试把子块当记录再解一层
                if let Ok(inner) = parse_records(&r.data) {
                    if inner.len() > 1 {
                        s.push_str(&dump(&r.data, indent + 4));
                    }
                }
            }
        }
        _ => {
            s.push_str(&format!("{}{}\n", pad, hex::encode(&buf[..buf.len().min(64)])));
        }
    }
    s
}
