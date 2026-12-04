//! 协议层：RV 帧 + ChaCha20-Poly1305 + 控制面消息 + 密钥派生（与 Linux 端一致）

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};

pub const MAGIC: &[u8; 2] = b"RV";
pub const ROUTE_MAGIC: &[u8; 2] = b"RR";
pub const VER: u8 = 1;
pub const KIND_DATA: u8 = 1;
/// 保留：独立打洞帧。当前直连探测复用 `KIND_PING`，该常量未接入主路径。
/// 保留是为了不与 Linux 端、服务端的帧编号冲突。
#[allow(dead_code)]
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
//
// 1.0.0 起密钥派生统一由 `veyra-core` 提供（Argon2id + HKDF 域分离），
// 不再在客户端里各写一份 SHA256。这里只保留数据面的封装。

pub use veyra_core::kdf::{derive_keys, gen_salt, NetworkParams, SALT_LEN};

// ---------- 控制面 ----------

/// 控制面协议版本（与 Linux 端、服务端保持一致）。
pub const PROTO_VERSION: u16 = 2;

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

/// 签名注册材料（与服务端 `JoinAuth` 字段一一对应）。
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct JoinAuth {
    pub pubkey: String,
    pub ts: u64,
    pub nonce: String,
    pub proof: String,
    pub sig: String,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
pub enum Ctrl {
    #[serde(rename = "reg")]
    Reg {
        #[serde(default)]
        proto: u16,
        device: String,
        name: String,
        net: String,
        #[serde(default)]
        auth: Option<JoinAuth>,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        tcp_port: u16,
        #[serde(default)]
        create: bool,
        #[serde(default)]
        locals: Vec<String>,
        #[serde(default)]
        verify_key: Option<String>,
        #[serde(default)]
        salt: Option<String>,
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
        err_code: Option<String>,
        #[serde(default)]
        banned: Vec<String>,
        #[serde(default)]
        salt: Option<String>,
    },
    /// 查询网络公开参数（盐）
    #[serde(rename = "netinfo")]
    NetInfo { net: String },
    #[serde(rename = "netinfo_ok")]
    NetInfoReply {
        net: String,
        exists: bool,
        #[serde(default)]
        salt: String,
        proto: u16,
    },
    #[serde(rename = "kick")]
    Kick { device: String },
    #[serde(rename = "rename")]
    Rename { name: String },
    #[serde(rename = "unban")]
    Unban { device: String },
    #[serde(rename = "repl")]
    Repl { peers: Vec<PeerInfo> },

    // ---------- 服务端身份验证（指纹固定） ----------
    /// 客户端索取服务端身份挑战应答（未注册状态也可发）。
    #[serde(rename = "srv_chal")]
    ServerChallenge { nonce: String },
    #[serde(rename = "srv_chal_ok")]
    ServerChallengeReply {
        /// 服务端 Ed25519 公钥（hex）
        public: String,
        /// 对 (nonce || server_name) 的签名（hex）
        signature: String,
        /// 服务端名称，参与签名，防止应答被搬到别的服务器
        name: String,
        /// 服务端支持的前向保密版本（0 = 不支持）
        #[serde(default)]
        fs_version: u16,
    },

    // ---------- 前向保密握手（服务端在本网络内转发） ----------
    /// A → B：我的临时公钥
    #[serde(rename = "fs_init")]
    FsInit {
        from: String,
        to: String,
        /// 发起方临时 X25519 公钥（hex，32 字节）
        eph: String,
    },
    /// B → A：我的临时公钥 + 握手确认 MAC
    #[serde(rename = "fs_resp")]
    FsResp {
        from: String,
        to: String,
        eph: String,
        /// HMAC(mac_key, ctx || eph_a || eph_b)
        mac: String,
    },
    /// A → B：反向确认 MAC，让 B 也确认 A 持有正确口令
    #[serde(rename = "fs_confirm")]
    FsConfirm {
        from: String,
        to: String,
        /// HMAC(mac_key, ctx || eph_b || eph_a) —— 注意顺序与 FsResp 相反
        mac: String,
    },
}
