//! 控制面消息（客户端 ↔ supernode）
//!
//! # 协议版本
//!
//! `PROTO_VERSION` 是控制面报文的版本号。1.0.0 引入了签名注册（v2），
//! 与 0.7.8 的明文口令证明（v1）不兼容。
//!
//! 客户端在 `Reg` 里带上 `proto`，服务端据此判断：
//!
//! * `proto == PROTO_VERSION` → 走签名校验；
//! * `proto < PROTO_VERSION` → 返回 `err_code = "upgrade_required"`，
//!   客户端应立即提示用户升级，**不要重试**；
//! * `proto > PROTO_VERSION` → 返回 `err_code = "server_outdated"`。
//!
//! 这样新旧客户端不会因为密钥派生规则不同而无限重试。

use serde::{Deserialize, Serialize};

/// 当前控制面协议版本。
///
/// v1 = 0.7.8（sha256 明文口令证明，无设备签名）
/// v2 = 1.0.0（Argon2id + Ed25519 签名注册）
pub const PROTO_VERSION: u16 = 2;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PeerInfo {
    /// 会话内节点号（用于中继路由）
    pub id: u32,
    /// 设备码（由设备公钥派生，展示用）
    pub device: String,
    pub name: String,
    // 1.1.x 服务端不返回该字段，缺省会带动整条 Peers 回复解析失败，
    // 客户端就会静默忽略、永远拿不到虚拟 IP。
    #[serde(default)]
    pub vip: String,
    pub addr: String,
    #[serde(default)]
    pub tcp: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub owner: bool,
    /// 对端上报的局域网地址（同网可直接连，不用打洞）
    #[serde(default)]
    pub locals: Vec<String>,
}

/// 注册请求里携带的密码学材料。
///
/// 单独抽成一个结构，是因为它必须原样参与签名校验：
/// 服务端拿到的字节必须与客户端签名的字节完全一致。
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct JoinAuth {
    /// 设备公钥（hex，32 字节）
    pub pubkey: String,
    /// Unix 秒时间戳
    pub ts: u64,
    /// 一次性 nonce（hex，16 字节）
    pub nonce: String,
    /// 口令证明（hex，32 字节）= HMAC-SHA256(verify_key, ...)
    pub proof: String,
    /// 设备私钥对挑战的签名（hex，64 字节）
    pub sig: String,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
pub enum Ctrl {
    /// 注册/心跳
    #[serde(rename = "reg")]
    Reg {
        /// 控制面协议版本
        #[serde(default)]
        proto: u16,
        /// Client software version, e.g. "1.0.0".
        ///
        /// Used to force outdated clients to upgrade even when the
        /// protocol version still matches.
        #[serde(default)]
        client_ver: String,
        device: String,
        name: String,
        net: String,
        /// 签名注册材料（v2）
        #[serde(default)]
        auth: Option<JoinAuth>,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        tcp_port: u16,
        /// 为 true 时若网络不存在则创建
        #[serde(default)]
        create: bool,
        /// 本机局域网地址（ip:port）
        #[serde(default)]
        locals: Vec<String>,
        /// 创建网络时由客户端一次性提交的验证密钥（hex，32 字节）。
        /// 只有 `create=true` 且网络尚不存在时才需要。
        #[serde(default)]
        verify_key: Option<String>,
        /// 创建网络时的随机盐（hex，16 字节）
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
        /// 机器可读的错误码，客户端据此决定重试策略
        #[serde(default)]
        err_code: Option<String>,
        /// 仅房主可见：该网络被封禁的设备码
        #[serde(default)]
        banned: Vec<String>,
        /// 网络盐（hex），客户端用它派生密钥
        #[serde(default)]
        salt: Option<String>,
    },
    /// 房主踢人
    #[serde(rename = "kick")]
    Kick { device: String },
    /// 改名
    #[serde(rename = "rename")]
    Rename { name: String },
    /// 房主解封
    #[serde(rename = "unban")]
    Unban { device: String },
    /// 查询网络公开参数（盐、协议版本）。
    ///
    /// 盐是 Argon2id 的公开输入，不是秘密：客户端必须先拿到它才能派生密钥。
    /// 单独一个消息，避免注册时出现「先有鸡还是先有蛋」。
    #[serde(rename = "netinfo")]
    NetInfo { net: String },
    /// 网络公开参数的响应
    #[serde(rename = "netinfo_ok")]
    NetInfoReply {
        net: String,
        exists: bool,
        /// 盐（hex，16 字节）。网络不存在时为空。
        #[serde(default)]
        salt: String,
        /// 服务端协议版本
        proto: u16,
    },
    /// 大报文分片（超过 MTU 的控制消息切成多片传输）
    #[serde(rename = "chunk")]
    Chunk { s: usize, n: usize, d: String },
    /// 集群复制
    #[serde(rename = "repl")]
    Repl { peers: Vec<PeerInfo> },

    // ---------- 服务端身份验证（指纹固定） ----------
    /// 索取服务端身份挑战应答。未注册状态也可发，用于首次连接时确认身份。
    #[serde(rename = "srv_chal")]
    ServerChallenge { nonce: String },
    #[serde(rename = "srv_chal_ok")]
    ServerChallengeReply {
        /// 服务端 Ed25519 公钥（hex，32 字节）
        public: String,
        /// 对 (version || name || nonce) 的签名（hex，64 字节）
        signature: String,
        /// 服务端名称，参与签名
        name: String,
        /// 服务端支持的前向保密版本（0 = 不支持）
        #[serde(default)]
        fs_version: u16,
    },

    // ---------- 前向保密握手（服务端在本网络内转发，看不到内容） ----------
    #[serde(rename = "fs_init")]
    FsInit {
        from: String,
        to: String,
        /// 发起方临时 X25519 公钥（hex，32 字节）
        eph: String,
    },
    #[serde(rename = "fs_resp")]
    FsResp {
        from: String,
        to: String,
        eph: String,
        /// HMAC(mac_key, ctx || eph_a || eph_b)
        mac: String,
    },
    #[serde(rename = "fs_confirm")]
    FsConfirm {
        from: String,
        to: String,
        /// HMAC(mac_key, ctx || eph_b || eph_a)
        mac: String,
    },
}

impl Ctrl {
    /// 构造一条带错误码的空 `Peers` 响应。
    pub fn error(net: &str, code: &str, msg: &str) -> Ctrl {
        Ctrl::Peers {
            peers: vec![],
            your_id: 0,
            your_vip: None,
            owner: false,
            net: net.into(),
            err: Some(msg.into()),
            err_code: Some(code.into()),
            banned: vec![],
            salt: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 注册报文可序列化往返() {
        let m = Ctrl::Reg {
            proto: PROTO_VERSION,
            client_ver: "1.0.0".into(),
            device: "VY-ABCD-EFGH".into(),
            name: "pc".into(),
            net: "net".into(),
            auth: Some(JoinAuth {
                pubkey: "00".repeat(32),
                ts: 1,
                nonce: "11".repeat(16),
                proof: "22".repeat(32),
                sig: "33".repeat(64),
            }),
            mode: "l3".into(),
            tcp_port: 0,
            create: true,
            locals: vec![],
            verify_key: Some("44".repeat(32)),
            salt: Some("55".repeat(16)),
        };
        let s = serde_json::to_string(&m).unwrap();
        let back: Ctrl = serde_json::from_str(&s).unwrap();
        match back {
            Ctrl::Reg { proto, auth, .. } => {
                assert_eq!(proto, PROTO_VERSION);
                assert!(auth.is_some());
            }
            _ => panic!("应解析为 Reg"),
        }
    }

    #[test]
    fn 旧版报文缺少签名字段时不应崩溃() {
        // 0.7.8 客户端发来的报文：没有 proto / auth / verify_key
        let old = r#"{"t":"reg","device":"VY-OLD0-OLD0","name":"x","net":"n","auth":"deadbeef","create":false}"#;
        let m: Ctrl = serde_json::from_str(old).unwrap();
        match m {
            Ctrl::Reg { proto, auth, .. } => {
                assert_eq!(proto, 0, "缺省 proto 应视为 0（v1 客户端）");
                assert!(auth.is_none());
            }
            _ => panic!("应解析为 Reg"),
        }
    }

    #[test]
    fn 错误响应带机器可读错误码() {
        let e = Ctrl::error("net", "bad_password", "网络密码错误");
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("bad_password"));
    }
}
