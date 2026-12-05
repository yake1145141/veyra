//! 服务端身份验证（公钥指纹固定）
//!
//! # 解决什么问题
//!
//! 1.0.0 的客户端只按 `host:port` 连接，**无法确认对面是不是自己想连的那台服务器**。
//! 后果：
//!
//! * DNS 被劫持 / 中间人 → 攻击者可以假冒服务端，收集设备码、实施拒绝服务。
//! * 用户打错一个字符，连到陌生服务器，把网络名和设备码发给了别人。
//!
//! # 方案：服务端 Ed25519 身份 + 指纹固定
//!
//! 服务端首次启动时生成一对 Ed25519 长期密钥，持久化在状态目录里。
//! 对外公布的是**公钥指纹**（`SHA256(公钥)` 的前 32 位 hex，形如
//! `a1b2c3d4:e5f6a7b8:...`），管理员把它告诉用户，或由用户首次连接时确认。
//!
//! 握手流程：
//!
//! 1. 客户端发 `nonce`（随机 32 字节）。
//! 2. 服务端回 `server_pubkey || signature(nonce || server_name)`。
//! 3. 客户端用公钥验签，再比对指纹是否与本地固定的一致。
//!
//! 指纹不一致 → `ServerMismatch`（`Fatal`，不重试），并在错误里同时给出
//! 期望值与实际值，方便用户判断是「换了服务器」还是「被劫持」。
//!
//! # 为什么不是 CA / TLS
//!
//! 自托管场景下没有可信 CA，用户也不会为内网服务器买证书。指纹固定
//! （TOFU，首次使用即信任）是 SSH 用了二十多年的方案，在这里更合适：
//! 不依赖任何第三方，且一旦固定，之后的连接都无法被静默替换。
//!
//! 代价是「首次连接」仍可能被中间人欺骗——这一点在文档里如实说明，
//! 并建议管理员通过带外渠道（聊天、当面）告知指纹。

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::VeyraError;

/// 服务端身份协议版本。
pub const SERVER_ID_VERSION: u16 = 1;

/// 挑战 nonce 长度。
pub const NONCE_LEN: usize = 32;

/// 公钥长度。
pub const PUBKEY_LEN: usize = 32;

/// 指纹长度（hex 字符数）。取 SHA256 前 16 字节 = 32 个 hex 字符。
pub const FINGERPRINT_HEX_LEN: usize = 32;

/// 服务端长期身份（含私钥，只在服务端存在）。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct ServerIdentity {
    secret: [u8; 32],
}

impl std::fmt::Debug for ServerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServerIdentity { secret: <redacted> }")
    }
}

impl ServerIdentity {
    /// 生成新身份。
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut s = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut s);
        ServerIdentity { secret: s }
    }

    /// 从持久化的种子恢复。
    pub fn from_secret_bytes(seed: [u8; 32]) -> Self {
        ServerIdentity { secret: seed }
    }

    /// 导出种子用于持久化（调用方负责加密存储与权限）。
    pub fn secret_bytes(&self) -> [u8; 32] {
        self.secret
    }

    /// 公钥。
    pub fn public(&self) -> [u8; PUBKEY_LEN] {
        SigningKey::from_bytes(&self.secret).verifying_key().to_bytes()
    }

    /// 公钥指纹（32 个 hex 字符，每 8 位用 `:` 分隔便于人眼比对）。
    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.public())
    }

    /// 对挑战 nonce 与服务器名签名。
    pub fn sign_challenge(&self, nonce: &[u8; NONCE_LEN], server_name: &str) -> [u8; 64] {
        let sk = SigningKey::from_bytes(&self.secret);
        let msg = challenge_message(nonce, server_name);
        sk.sign(&msg).to_bytes()
    }
}

/// 计算公钥指纹。
///
/// 格式：`xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:xxxx`（8 组 4 位 hex）。
pub fn fingerprint_of(public: &[u8; PUBKEY_LEN]) -> String {
    let digest = Sha256::digest(public);
    let hex_s = hex::encode(&digest[..FINGERPRINT_HEX_LEN / 2]);
    let mut out = String::with_capacity(39);
    for (i, chunk) in hex_s.as_bytes().chunks(4).enumerate() {
        if i > 0 {
            out.push(':');
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or("????"));
    }
    out
}

/// 校验指纹字符串格式是否合法（供配置解析使用）。
pub fn is_valid_fingerprint(s: &str) -> bool {
    let compact: String = s.chars().filter(|c| *c != ':').collect();
    compact.len() == FINGERPRINT_HEX_LEN
        && compact.chars().all(|c| c.is_ascii_hexdigit())
}

/// 归一化指纹（去掉分隔符、转小写），便于比对用户输入。
pub fn normalize_fingerprint(s: &str) -> String {
    s.chars()
        .filter(|c| *c != ':' && *c != ' ')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 判断公钥是否是「弱」的（小阶点 / 全零）。
///
/// `VerifyingKey::from_bytes` 只校验编码合法性，**不拒绝小阶点**：
/// 全零的 32 字节会被解成一个小阶点，对某些消息签名验证可能通过。
/// 服务端公钥必须排除这类值，否则攻击者可以用它构造出可预测的「身份」。
///
/// 这里用 dalek 自带的 `is_weak()`（内部是 libsodium 的同款黑名单），
/// 而不是自己维护一张小阶点表——手写表容易漏项或写错字节序。
fn is_weak_public(public: &[u8; PUBKEY_LEN]) -> bool {
    match VerifyingKey::from_bytes(public) {
        // 全零单独再判一次：语义更清晰，且不依赖 dalek 的实现细节
        Ok(vk) => public.iter().all(|b| *b == 0) || vk.is_weak(),
        Err(_) => true,
    }
}

/// 挑战消息：`version || len(server_name) || server_name || nonce`
fn challenge_message(nonce: &[u8; NONCE_LEN], server_name: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(2 + 4 + server_name.len() + NONCE_LEN);
    m.extend_from_slice(&SERVER_ID_VERSION.to_be_bytes());
    m.extend_from_slice(&(server_name.len() as u32).to_be_bytes());
    m.extend_from_slice(server_name.as_bytes());
    m.extend_from_slice(nonce);
    m
}

/// 客户端持有的「已固定的服务端」记录。
#[derive(Debug, Clone)]
pub struct PinnedServer {
    /// 公钥
    pub public: [u8; PUBKEY_LEN],
    /// 指纹（缓存，便于展示）
    pub fingerprint: String,
}

impl PinnedServer {
    /// 从指纹创建（此时还不知道公钥，首次连接后再补全）。
    pub fn from_fingerprint(fp: &str) -> Result<Self, VeyraError> {
        if !is_valid_fingerprint(fp) {
            return Err(VeyraError::Malformed("指纹格式非法（应为 32 位 hex，可用冒号分隔）"));
        }
        Ok(PinnedServer { public: [0u8; PUBKEY_LEN], fingerprint: normalize_fingerprint(fp) })
    }

    /// 从公钥创建。
    pub fn from_public(public: [u8; PUBKEY_LEN]) -> Self {
        PinnedServer { fingerprint: fingerprint_of(&public), public }
    }

    /// 校验服务端给出的挑战应答。
    ///
    /// 顺序很重要：**先验签，再比指纹**。否则攻击者可以随便编一个公钥，
    /// 让比对失败的信息误导用户以为是「服务器换了」。
    pub fn verify_challenge(
        &self,
        public: &[u8; PUBKEY_LEN],
        nonce: &[u8; NONCE_LEN],
        server_name: &str,
        signature: &[u8; 64],
    ) -> Result<(), VeyraError> {
        // 1. 公钥必须是合法且非弱的曲线点
        if is_weak_public(public) {
            return Err(VeyraError::Malformed("服务端公钥是弱公钥（小阶点或全零）"));
        }
        let vk = VerifyingKey::from_bytes(public)
            .map_err(|_| VeyraError::Malformed("服务端公钥不是合法的 Ed25519 点"))?;

        // 2. 验签
        let sig = Signature::from_bytes(signature);
        let msg = challenge_message(nonce, server_name);
        vk.verify(&msg, &sig)
            .map_err(|_| VeyraError::BadSignature)?;

        // 3. 比对指纹（常量时间，避免逐字符时序泄露）
        let got = normalize_fingerprint(&fingerprint_of(public));
        let want = normalize_fingerprint(&self.fingerprint);
        if got.as_bytes().ct_eq(want.as_bytes()).unwrap_u8() == 0 {
            return Err(VeyraError::ServerMismatch {
                expected: want,
                actual: got,
            });
        }
        Ok(())
    }
}

/// 首次连接（TOFU）：接受并记录服务端公钥。
///
/// 调用方应当把这个结果持久化，之后的连接都走 [`PinnedServer::verify_challenge`]。
pub fn trust_on_first_use(public: &[u8; PUBKEY_LEN]) -> Result<PinnedServer, VeyraError> {
    // 先确认是合法且非弱的曲线点，避免把垃圾存进配置
    if is_weak_public(public) {
        return Err(VeyraError::Malformed("服务端公钥是弱公钥（小阶点或全零）"));
    }
    VerifyingKey::from_bytes(public)
        .map_err(|_| VeyraError::Malformed("服务端公钥不是合法的 Ed25519 点"))?;
    Ok(PinnedServer::from_public(*public))
}

/// 由服务端公钥派生一个「服务器标识」，用于在日志里区分不同服务器
/// 而不泄露公钥本身。
pub fn server_tag(public: &[u8; PUBKEY_LEN]) -> String {
    let hk = Hkdf::<Sha256>::new(None, public);
    let mut out = [0u8; 8];
    let _ = hk.expand(b"veyra/server-tag", &mut out);
    hex::encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nonce() -> [u8; NONCE_LEN] {
        [7u8; NONCE_LEN]
    }

    #[test]
    fn 指纹格式合法且稳定() {
        let id = ServerIdentity::generate();
        let fp = id.fingerprint();
        assert!(is_valid_fingerprint(&fp), "生成的指纹必须通过格式校验: {fp}");
        assert_eq!(fp, id.fingerprint(), "同一身份指纹必须稳定");
        // 8 组，7 个冒号
        assert_eq!(fp.matches(':').count(), 7);
    }

    #[test]
    fn 不同身份指纹不同() {
        let a = ServerIdentity::generate();
        let b = ServerIdentity::generate();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn 归一化去掉分隔符与大小写() {
        assert_eq!(normalize_fingerprint("AABB:CCDD"), "aabbccdd");
        assert_eq!(normalize_fingerprint("aa bb cc"), "aabbcc");
        assert_eq!(normalize_fingerprint("AaBb"), "aabb");
    }

    #[test]
    fn 非法指纹被拒绝() {
        assert!(!is_valid_fingerprint(""));
        assert!(!is_valid_fingerprint("xyz"));
        assert!(!is_valid_fingerprint(&"g".repeat(32))); // g 不是 hex
        assert!(is_valid_fingerprint(&"a".repeat(32)));
        assert!(PinnedServer::from_fingerprint("nope").is_err());
    }

    #[test]
    fn 正确挑战能通过验证() {
        let id = ServerIdentity::generate();
        let pin = PinnedServer::from_public(id.public());
        let n = nonce();
        let sig = id.sign_challenge(&n, "vpn.example.com");
        assert!(pin.verify_challenge(&id.public(), &n, "vpn.example.com", &sig).is_ok());
    }

    #[test]
    fn 换服务器会被指纹拒绝() {
        let real = ServerIdentity::generate();
        let evil = ServerIdentity::generate();
        let pin = PinnedServer::from_public(real.public());
        let n = nonce();
        // 攻击者用自己的密钥签名，签名本身是合法的
        let sig = evil.sign_challenge(&n, "vpn.example.com");
        let err = pin.verify_challenge(&evil.public(), &n, "vpn.example.com", &sig);
        assert!(matches!(err, Err(VeyraError::ServerMismatch { .. })), "必须报 ServerMismatch");
    }

    #[test]
    fn 错误签名被拒绝() {
        let id = ServerIdentity::generate();
        let pin = PinnedServer::from_public(id.public());
        let n = nonce();
        let mut sig = id.sign_challenge(&n, "vpn.example.com");
        sig[0] ^= 0xFF;
        assert!(matches!(
            pin.verify_challenge(&id.public(), &n, "vpn.example.com", &sig),
            Err(VeyraError::BadSignature)
        ));
    }

    #[test]
    fn 换_nonce_后签名失效() {
        let id = ServerIdentity::generate();
        let pin = PinnedServer::from_public(id.public());
        let sig = id.sign_challenge(&nonce(), "vpn.example.com");
        let other = [8u8; NONCE_LEN];
        assert!(pin.verify_challenge(&id.public(), &other, "vpn.example.com", &sig).is_err());
    }

    #[test]
    fn 换服务器名后签名失效() {
        let id = ServerIdentity::generate();
        let pin = PinnedServer::from_public(id.public());
        let n = nonce();
        let sig = id.sign_challenge(&n, "vpn.example.com");
        assert!(pin.verify_challenge(&id.public(), &n, "evil.example.com", &sig).is_err());
    }

    #[test]
    fn tofu_拒绝非法公钥() {
        // 全零不是合法曲线点
        assert!(trust_on_first_use(&[0u8; 32]).is_err());
    }

    #[test]
    fn 种子往返一致() {
        let a = ServerIdentity::generate();
        let seed = a.secret_bytes();
        let b = ServerIdentity::from_secret_bytes(seed);
        assert_eq!(a.public(), b.public());
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn 指纹只由公钥决定() {
        let a = ServerIdentity::generate();
        let pubkey = a.public();
        let p1 = PinnedServer::from_public(pubkey);
        let p2 = PinnedServer::from_public(pubkey);
        assert_eq!(p1.fingerprint, p2.fingerprint);
        assert_eq!(p1.fingerprint, fingerprint_of(&pubkey));
    }

    #[test]
    fn server_tag_稳定且不含公钥() {
        let id = ServerIdentity::generate();
        let t = server_tag(&id.public());
        assert_eq!(t.len(), 16);
        assert_eq!(t, server_tag(&id.public()));
        assert_ne!(t, server_tag(&ServerIdentity::generate().public()));
    }

    #[test]
    fn debug_不泄露私钥() {
        let id = ServerIdentity::generate();
        let s = format!("{id:?}");
        assert!(s.contains("redacted"));
        assert!(!s.contains(&hex::encode(id.secret_bytes())[..16]));
    }

    #[test]
    fn 挑战消息带长度前缀避免歧义() {
        let n = nonce();
        // 不同服务器名必须产生不同消息
        assert_ne!(challenge_message(&n, "ab"), challenge_message(&n, "abc"));
        // 消息里包含版本与长度
        let m = challenge_message(&n, "x");
        assert_eq!(&m[..2], &SERVER_ID_VERSION.to_be_bytes());
        assert_eq!(&m[2..6], &1u32.to_be_bytes());
    }
}
