//! 协议层：RV 帧 + ChaCha20-Poly1305 + 控制面消息 + 密钥派生（与 Linux 端一致）

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 2] = b"RV";
pub const ROUTE_MAGIC: &[u8; 2] = b"RR";
pub const VER: u8 = 1;
pub const KIND_DATA: u8 = 1;
pub const KIND_PUNCH: u8 = 3;
pub const KIND_DATA_L3: u8 = 5;
pub const KIND_PING: u8 = 6;
pub const KIND_PONG: u8 = 7;
pub const HEADER_LEN: usize = 20;
pub const TAG_LEN: usize = 16;

pub fn seal(kind: u8, src: u32, psk: &[u8; 32], body: &[u8]) -> Option<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(psk));
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let sb = src.to_be_bytes();
    let aad = [kind, sb[0], sb[1], sb[2], sb[3]];
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: body, aad: &aad }).ok()?;
    let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.push(VER);
    out.push(kind);
    out.extend_from_slice(&sb);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Some(out)
}

pub struct Frame {
    pub kind: u8,
    pub src: u32,
    pub body: Vec<u8>,
}

pub fn open(psk: &[u8; 32], buf: &[u8]) -> Option<Frame> {
    if buf.len() < HEADER_LEN + TAG_LEN || &buf[0..2] != MAGIC || buf[2] != VER {
        return None;
    }
    let kind = buf[3];
    let src = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let sb = src.to_be_bytes();
    let aad = [kind, sb[0], sb[1], sb[2], sb[3]];
    let cipher = ChaCha20Poly1305::new(Key::from_slice(psk));
    let pt = cipher.decrypt(Nonce::from_slice(&buf[8..20]), Payload { msg: &buf[20..], aad: &aad }).ok()?;
    Some(Frame { kind, src, body: pt })
}

pub fn wrap_route(dest: u32, inner: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(6 + inner.len());
    o.extend_from_slice(ROUTE_MAGIC);
    o.extend_from_slice(&dest.to_be_bytes());
    o.extend_from_slice(inner);
    o
}

pub fn parse_route(b: &[u8]) -> Option<(u32, &[u8])> {
    if b.len() >= 6 && &b[0..2] == ROUTE_MAGIC {
        Some((u32::from_be_bytes([b[2], b[3], b[4], b[5]]), &b[6..]))
    } else {
        None
    }
}

pub fn dst_ip(p: &[u8]) -> Option<[u8; 4]> {
    if p.len() >= 20 && p[0] >> 4 == 4 {
        Some([p[16], p[17], p[18], p[19]])
    } else {
        None
    }
}

pub fn is_bcast(p: &[u8]) -> bool {
    match dst_ip(p) {
        Some(d) => d == [255, 255, 255, 255] || (d[0] & 0xF0) == 0xE0,
        None => false,
    }
}

// ---------- 身份与密钥派生 ----------

pub fn data_key(net: &str, password: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"veyra-data");
    h.update(password.as_bytes());
    h.update(net.as_bytes());
    let d = h.finalize();
    let mut k = [0u8; 32];
    k.copy_from_slice(&d);
    k
}

pub fn auth_proof(net: &str, password: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"veyra-auth");
    h.update(password.as_bytes());
    h.update(net.as_bytes());
    hex::encode(h.finalize())
}

pub fn gen_device_code() -> String {
    use rand::Rng;
    const ALPH: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut r = rand::thread_rng();
    let mut s = String::from("VY-");
    for i in 0..8 {
        if i == 4 {
            s.push('-');
        }
        s.push(ALPH[r.gen_range(0..ALPH.len())] as char);
    }
    s
}

// ---------- 控制面 ----------

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PeerInfo {
    pub id: u32,
    pub device: String,
    pub name: String,
    pub vip: String,
    pub addr: String,
    #[serde(default)]
    pub tcp: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub owner: bool,
    #[serde(default)]
    pub locals: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
pub enum Ctrl {
    #[serde(rename = "reg")]
    Reg {
        device: String,
        name: String,
        net: String,
        auth: String,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        tcp_port: u16,
        #[serde(default)]
        create: bool,
        #[serde(default)]
        locals: Vec<String>,
    },
    #[serde(rename = "peers")]
    Peers {
        peers: Vec<PeerInfo>,
        #[serde(default)]
        your_id: u32,
        #[serde(default)]
        your_vip: Option<String>,
        #[serde(default)]
        owner: bool,
        #[serde(default)]
        net: String,
        #[serde(default)]
        err: Option<String>,
        #[serde(default)]
        banned: Vec<String>,
    },
    #[serde(rename = "kick")]
    Kick { device: String },
    #[serde(rename = "rename")]
    Rename { name: String },
    #[serde(rename = "unban")]
    Unban { device: String },
    #[serde(rename = "repl")]
    Repl { peers: Vec<PeerInfo> },
}
