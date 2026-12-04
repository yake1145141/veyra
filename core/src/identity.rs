//! 设备身份：Ed25519 长期密钥 + 挑战应答认证。
//!
//! # 要解决的问题
//!
//! 0.7.8 的设备码是客户端自己生成的普通字符串（`VY-XXXX-XXXX`），注册时
//! 直接作为 `device` 字段发出去。服务端完全信任这个字符串，于是：
//!
//! * 任何人抓到一个设备码就能冒充该设备上线；
//! * 房主「踢人」只是把这个字符串加进黑名单，换一个设备码即可绕回；
//! * 没有吊销手段，也没有「这个设备真的是上次那台机器」的概念。
//!
//! # 现在的方案
//!
//! 每台设备持有一对 Ed25519 密钥：
//!
//! * **公钥**是设备的真实身份，设备码只是公钥的友好短标识（用于展示）。
//! * 服务端为每个网络保存「设备码 → 公钥」的绑定，第一次登记后不可被替换。
//! * 注册时客户端对 `(协议版本, 网络名, 设备码, 公钥, 时间戳, nonce)` 签名；
//!   服务端验签 + 校验时间窗 + 拒绝重复 nonce，因此报文**不可重放、不可篡改**。
//! * 因为签名覆盖了网络名，攻击者无法把 A 网络的注册报文搬到 B 网络。
//! * 吊销是服务端侧的动作，与公钥绑定，换设备码没有用（新公钥 = 新设备，
//!   需要房主重新授权）。
//!
//! 这里只用 ed25519-dalek 的标准 API，没有自创签名或密钥交换算法。

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::VeyraError;

/// 身份协议版本，参与签名域的构造。
pub const IDENTITY_VERSION: u16 = 1;

/// 设备码前缀（与 0.7.8 展示格式保持一致，避免用户困惑）。
const DEVICE_CODE_PREFIX: &str = "VY-";

/// 设备码字母表：去掉容易混淆的 I/O/0/1。
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// 设备的长期身份密钥对。
///
/// 私钥在内存中加密前是可用的明文形式，析构时清零。落盘加密由各平台
/// 的 `keystore` 模块负责（Windows DPAPI / Android Keystore / Linux 0600）。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct DeviceIdentity {
    secret: [u8; 32],
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceIdentity { secret: <redacted> }")
    }
}

impl DeviceIdentity {
    /// 生成全新身份。
    pub fn generate() -> Self {
        let sk = SigningKey::generate(&mut OsRng);
        DeviceIdentity { secret: sk.to_bytes() }
    }

    /// 从 32 字节种子恢复（用于从系统密钥库读回）。
    pub fn from_secret_bytes(secret: [u8; 32]) -> Self {
        DeviceIdentity { secret }
    }

    /// 导出种子，交给平台的密钥库加密保存。
    ///
    /// 调用方必须立刻加密并清零，不要把返回值写进日志。
    pub fn secret_bytes(&self) -> [u8; 32] {
        self.secret
    }

    fn signing_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.secret)
    }

    /// 公钥（设备真实身份）。
    pub fn public_key(&self) -> [u8; 32] {
        self.signing_key().verifying_key().to_bytes()
    }

    /// 设备码：公钥哈希派生的友好标识。
    ///
    /// 注意这是**展示用**的，不是身份本身。身份是公钥。
    pub fn device_code(&self) -> String {
        device_code_from_public(&self.public_key())
    }

    /// 对一条注册挑战签名。
    pub fn sign_join(&self, challenge: &JoinChallenge) -> [u8; 64] {
        self.signing_key().sign(&challenge.signing_message()).to_bytes()
    }
}

/// 由公钥派生设备码。
///
/// 用公钥哈希而不是随机串，是为了让「设备码」和「公钥」有确定关系：
/// 同一台机器重新生成身份会得到不同设备码，冒充者无法用别人的设备码
/// 配上自己的公钥。
pub fn device_code_from_public(public_key: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(b"veyra/v1/device-code");
    h.update(public_key);
    let d = h.finalize();

    let mut s = String::with_capacity(DEVICE_CODE_PREFIX.len() + 9);
    s.push_str(DEVICE_CODE_PREFIX);
    for i in 0..8 {
        if i == 4 {
            s.push('-');
        }
        // 每个字符取 5 bit，正好落在 32 个字符的字母表里
        let idx = (d[i] & 0x1F) as usize % CODE_ALPHABET.len();
        s.push(CODE_ALPHABET[idx] as char);
    }
    s
}

/// 注册挑战：客户端要签名的全部字段。
///
/// 字段顺序固定，编码固定，避免不同实现产生不同字节导致验签失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinChallenge {
    /// 协议版本
    pub identity_version: u16,
    /// 网络名（绑定网络，防止跨网络重放）
    pub network: String,
    /// 设备码
    pub device_code: String,
    /// 设备公钥
    pub public_key: [u8; 32],
    /// Unix 秒时间戳（防重放窗口）
    pub timestamp: u64,
    /// 一次性随机数（防重放）
    pub nonce: [u8; 16],
}

impl JoinChallenge {
    /// 构造待签名字节串。
    ///
    /// 用长度前缀编码，避免 `("ab","c")` 和 `("a","bc")` 拼出同样的字节。
    pub fn signing_message(&self) -> Vec<u8> {
        let mut m = Vec::with_capacity(96);
        m.extend_from_slice(b"veyra-join");
        m.extend_from_slice(&self.identity_version.to_be_bytes());

        let net = self.network.as_bytes();
        m.extend_from_slice(&(net.len() as u32).to_be_bytes());
        m.extend_from_slice(net);

        let dev = self.device_code.as_bytes();
        m.extend_from_slice(&(dev.len() as u32).to_be_bytes());
        m.extend_from_slice(dev);

        m.extend_from_slice(&self.public_key);
        m.extend_from_slice(&self.timestamp.to_be_bytes());
        m.extend_from_slice(&self.nonce);
        m
    }

    /// 用公钥验证签名。
    pub fn verify(&self, signature: &[u8; 64]) -> Result<(), VeyraError> {
        let vk = VerifyingKey::from_bytes(&self.public_key)
            .map_err(|_| VeyraError::BadSignature)?;
        let sig = Signature::from_bytes(signature);
        vk.verify(&self.signing_message(), &sig)
            .map_err(|_| VeyraError::BadSignature)
    }
}

/// 服务端为某个网络保存的设备登记项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    /// 设备公钥：真正的身份
    pub public_key: [u8; 32],
    /// 是否已被房主吊销
    pub revoked: bool,
    /// 首次登记时间（Unix 秒）
    pub first_seen: u64,
}

impl DeviceRecord {
    pub fn new(public_key: [u8; 32], now: u64) -> Self {
        DeviceRecord { public_key, revoked: false, first_seen: now }
    }
}

/// 服务端登记/校验设备身份的决策结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceDecision {
    /// 首次见到该设备码，登记之。
    Registered,
    /// 已登记且公钥一致，正常放行。
    Known,
}

/// 服务端侧的设备登记表（按网络隔离）。
///
/// 这是一个纯数据结构，不含锁和 IO，便于单元测试；实际服务端把它放在
/// `Mutex` 里并持久化。
#[derive(Debug, Clone, Default)]
pub struct DeviceRegistry {
    devices: std::collections::HashMap<String, DeviceRecord>,
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// 登记或校验设备。
    ///
    /// 这是防冒充的核心：
    /// * 设备码已存在但公钥不同 → `DeviceMismatch`，拒绝；
    /// * 已吊销 → `DeviceRevoked`，拒绝；
    /// * 全新 → 登记。
    pub fn authorize(
        &mut self,
        device_code: &str,
        public_key: [u8; 32],
        now: u64,
    ) -> Result<DeviceDecision, VeyraError> {
        match self.devices.get(device_code) {
            Some(rec) => {
                if rec.public_key != public_key {
                    return Err(VeyraError::DeviceMismatch);
                }
                if rec.revoked {
                    return Err(VeyraError::DeviceRevoked);
                }
                Ok(DeviceDecision::Known)
            }
            None => {
                self.devices
                    .insert(device_code.to_string(), DeviceRecord::new(public_key, now));
                Ok(DeviceDecision::Registered)
            }
        }
    }

    /// 吊销设备。设备码不存在时返回 false。
    pub fn revoke(&mut self, device_code: &str) -> bool {
        match self.devices.get_mut(device_code) {
            Some(rec) => {
                rec.revoked = true;
                true
            }
            None => false,
        }
    }

    /// 重新授权（房主解除吊销）。公钥绑定保持不变。
    pub fn reauthorize(&mut self, device_code: &str) -> bool {
        match self.devices.get_mut(device_code) {
            Some(rec) => {
                rec.revoked = false;
                true
            }
            None => false,
        }
    }

    /// 让设备重新生成身份：删除旧登记，下次以新公钥重新登记。
    ///
    /// 用于「设备私钥泄露 / 换机」场景。调用后该设备码暂时无人占用，
    /// 但攻击者要重新登记仍然需要知道网络密码。
    pub fn forget(&mut self, device_code: &str) -> bool {
        self.devices.remove(device_code).is_some()
    }

    pub fn is_revoked(&self, device_code: &str) -> bool {
        self.devices.get(device_code).map(|r| r.revoked).unwrap_or(false)
    }

    pub fn public_key_of(&self, device_code: &str) -> Option<[u8; 32]> {
        self.devices.get(device_code).map(|r| r.public_key)
    }

    /// 导出为可持久化的形式。
    pub fn snapshot(&self) -> Vec<(String, [u8; 32], bool, u64)> {
        self.devices
            .iter()
            .map(|(k, v)| (k.clone(), v.public_key, v.revoked, v.first_seen))
            .collect()
    }

    /// 从持久化形式恢复。
    pub fn restore(snapshot: Vec<(String, [u8; 32], bool, u64)>) -> Self {
        let mut r = DeviceRegistry::new();
        for (code, pk, revoked, first_seen) in snapshot {
            r.devices.insert(code, DeviceRecord { public_key: pk, revoked, first_seen });
        }
        r
    }
}

/// 服务端检查注册报文的时间戳是否在允许窗口内。
///
/// 窗口不能太大（给重放留空间），也不能太小（时钟漂移会误伤）。
pub const TIMESTAMP_WINDOW_SECS: u64 = 120;

pub fn check_timestamp(ts: u64, now: u64) -> Result<(), VeyraError> {
    let skew = now.abs_diff(ts);
    if skew > TIMESTAMP_WINDOW_SECS {
        return Err(VeyraError::ClockSkew);
    }
    Ok(())
}

/// 服务端用来拒绝重复 nonce 的滑动窗口。
///
/// 只保留时间窗内的 nonce，内存占用有界。
#[derive(Debug, Default)]
pub struct NonceCache {
    seen: std::collections::HashMap<[u8; 16], u64>,
}

impl NonceCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录 nonce；若已存在则返回 `Err(Replay)`。
    pub fn check_and_insert(&mut self, nonce: [u8; 16], now: u64) -> Result<(), VeyraError> {
        // 顺手清理过期条目，保证内存有界
        let cutoff = now.saturating_sub(TIMESTAMP_WINDOW_SECS * 2);
        self.seen.retain(|_, t| *t >= cutoff);

        if self.seen.contains_key(&nonce) {
            return Err(VeyraError::Replay);
        }
        self.seen.insert(nonce, now);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

/// 生成一次性 nonce。
pub fn gen_nonce() -> [u8; 16] {
    use rand::RngCore;
    let mut n = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut n);
    n
}

/// 当前 Unix 时间戳（秒）。
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 生成的设备码格式稳定() {
        let id = DeviceIdentity::generate();
        let code = id.device_code();
        assert!(code.starts_with("VY-"), "{code}");
        assert_eq!(code.len(), 12, "VY-XXXX-XXXX 应为 12 字符，实际 {code}");
        assert_eq!(code.chars().filter(|c| *c == '-').count(), 2);
        // 不含易混淆字符
        assert!(!code.contains('I') && !code.contains('O'));
        assert!(!code.contains('0') && !code.contains('1'));
    }

    #[test]
    fn 设备码由公钥确定() {
        let id = DeviceIdentity::generate();
        assert_eq!(id.device_code(), device_code_from_public(&id.public_key()));
        // 不同身份得到不同设备码
        let other = DeviceIdentity::generate();
        assert_ne!(id.device_code(), other.device_code());
    }

    #[test]
    fn 签名可以被公钥验证() {
        let id = DeviceIdentity::generate();
        let ch = JoinChallenge {
            identity_version: IDENTITY_VERSION,
            network: "net".into(),
            device_code: id.device_code(),
            public_key: id.public_key(),
            timestamp: 1_700_000_000,
            nonce: [9u8; 16],
        };
        let sig = id.sign_join(&ch);
        assert!(ch.verify(&sig).is_ok());
    }

    #[test]
    fn 篡改任何字段都会导致验签失败() {
        let id = DeviceIdentity::generate();
        let base = JoinChallenge {
            identity_version: IDENTITY_VERSION,
            network: "net".into(),
            device_code: id.device_code(),
            public_key: id.public_key(),
            timestamp: 1_700_000_000,
            nonce: [9u8; 16],
        };
        let sig = id.sign_join(&base);

        // 改网络名
        let mut c = base.clone();
        c.network = "other".into();
        assert!(c.verify(&sig).is_err(), "跨网络重放必须被拒绝");

        // 改时间戳
        let mut c = base.clone();
        c.timestamp += 1;
        assert!(c.verify(&sig).is_err());

        // 改 nonce
        let mut c = base.clone();
        c.nonce = [8u8; 16];
        assert!(c.verify(&sig).is_err());

        // 改公钥（冒充者换成自己的公钥）
        let attacker = DeviceIdentity::generate();
        let mut c = base.clone();
        c.public_key = attacker.public_key();
        assert!(c.verify(&sig).is_err(), "换公钥必须验签失败");
    }

    #[test]
    fn 伪造签名被拒绝() {
        let id = DeviceIdentity::generate();
        let ch = JoinChallenge {
            identity_version: IDENTITY_VERSION,
            network: "net".into(),
            device_code: id.device_code(),
            public_key: id.public_key(),
            timestamp: 1,
            nonce: [0u8; 16],
        };
        assert!(ch.verify(&[0u8; 64]).is_err());
        assert!(ch.verify(&[0xFFu8; 64]).is_err());
    }

    #[test]
    fn 长度前缀编码不会拼接歧义() {
        // ("ab","c") 与 ("a","bc") 不能产生相同签名串
        let a = JoinChallenge {
            identity_version: 1,
            network: "ab".into(),
            device_code: "c".into(),
            public_key: [0u8; 32],
            timestamp: 0,
            nonce: [0u8; 16],
        };
        let b = JoinChallenge {
            identity_version: 1,
            network: "a".into(),
            device_code: "bc".into(),
            public_key: [0u8; 32],
            timestamp: 0,
            nonce: [0u8; 16],
        };
        assert_ne!(a.signing_message(), b.signing_message());
    }

    #[test]
    fn 首次登记后可用() {
        let mut reg = DeviceRegistry::new();
        let id = DeviceIdentity::generate();
        let d = reg.authorize(&id.device_code(), id.public_key(), 100).unwrap();
        assert_eq!(d, DeviceDecision::Registered);
        let d = reg.authorize(&id.device_code(), id.public_key(), 200).unwrap();
        assert_eq!(d, DeviceDecision::Known);
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn 冒用设备码被拒绝() {
        let mut reg = DeviceRegistry::new();
        let victim = DeviceIdentity::generate();
        let attacker = DeviceIdentity::generate();

        reg.authorize(&victim.device_code(), victim.public_key(), 100).unwrap();
        // 攻击者拿到设备码，但用自己的公钥
        let err = reg.authorize(&victim.device_code(), attacker.public_key(), 200).unwrap_err();
        assert_eq!(err, VeyraError::DeviceMismatch);
    }

    #[test]
    fn 吊销后无法再次加入() {
        let mut reg = DeviceRegistry::new();
        let id = DeviceIdentity::generate();
        reg.authorize(&id.device_code(), id.public_key(), 100).unwrap();

        assert!(reg.revoke(&id.device_code()));
        let err = reg.authorize(&id.device_code(), id.public_key(), 200).unwrap_err();
        assert_eq!(err, VeyraError::DeviceRevoked);
    }

    #[test]
    fn 重新授权后可以恢复() {
        let mut reg = DeviceRegistry::new();
        let id = DeviceIdentity::generate();
        reg.authorize(&id.device_code(), id.public_key(), 100).unwrap();
        reg.revoke(&id.device_code());
        assert!(reg.reauthorize(&id.device_code()));
        // 重新授权保留原公钥绑定，冒充者依旧进不来
        assert_eq!(
            reg.authorize(&id.device_code(), id.public_key(), 300).unwrap(),
            DeviceDecision::Known
        );
    }

    #[test]
    fn 吊销未知设备返回_false() {
        let mut reg = DeviceRegistry::new();
        assert!(!reg.revoke("VY-NOPE-NOPE"));
        assert!(!reg.reauthorize("VY-NOPE-NOPE"));
        assert!(!reg.forget("VY-NOPE-NOPE"));
    }

    #[test]
    fn 遗忘后可重新生成身份() {
        let mut reg = DeviceRegistry::new();
        let old = DeviceIdentity::generate();
        reg.authorize(&old.device_code(), old.public_key(), 100).unwrap();
        assert!(reg.forget(&old.device_code()));

        // 设备重新生成身份 -> 新公钥 + 新设备码
        let new = DeviceIdentity::generate();
        assert_ne!(old.device_code(), new.device_code());
        let d = reg.authorize(&new.device_code(), new.public_key(), 200).unwrap();
        assert_eq!(d, DeviceDecision::Registered);
    }

    #[test]
    fn 快照往返保持一致() {
        let mut reg = DeviceRegistry::new();
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::generate();
        reg.authorize(&a.device_code(), a.public_key(), 1).unwrap();
        reg.authorize(&b.device_code(), b.public_key(), 2).unwrap();
        reg.revoke(&b.device_code());

        let restored = DeviceRegistry::restore(reg.snapshot());
        assert_eq!(restored.len(), 2);
        assert!(restored.is_revoked(&b.device_code()));
        assert!(!restored.is_revoked(&a.device_code()));
        assert_eq!(restored.public_key_of(&a.device_code()), Some(a.public_key()));
    }

    #[test]
    fn 时间戳窗口() {
        let now = 1_000_000u64;
        assert!(check_timestamp(now, now).is_ok());
        assert!(check_timestamp(now - 60, now).is_ok());
        assert!(check_timestamp(now + 60, now).is_ok());
        assert!(check_timestamp(now - TIMESTAMP_WINDOW_SECS - 1, now).is_err());
        assert!(check_timestamp(now + TIMESTAMP_WINDOW_SECS + 1, now).is_err());
    }

    #[test]
    fn 重放_nonce_被拒绝() {
        let mut c = NonceCache::new();
        let n = [5u8; 16];
        assert!(c.check_and_insert(n, 1000).is_ok());
        assert_eq!(c.check_and_insert(n, 1000).unwrap_err(), VeyraError::Replay);
    }

    #[test]
    fn nonce_缓存有界() {
        let mut c = NonceCache::new();
        // 塞入大量 nonce，远超窗口
        for i in 0..1000u64 {
            let mut n = [0u8; 16];
            n[0..8].copy_from_slice(&i.to_be_bytes());
            c.check_and_insert(n, 10_000).unwrap();
        }
        // 时间大幅前进后再插入，旧条目应被清理
        let mut n = [0u8; 16];
        n[0..8].copy_from_slice(&999_999u64.to_be_bytes());
        c.check_and_insert(n, 10_000 + TIMESTAMP_WINDOW_SECS * 3).unwrap();
        assert!(c.len() < 1000, "过期 nonce 必须被清理，实际 {}", c.len());
    }

    #[test]
    fn 身份种子可往返() {
        let a = DeviceIdentity::generate();
        let seed = a.secret_bytes();
        let b = DeviceIdentity::from_secret_bytes(seed);
        assert_eq!(a.public_key(), b.public_key());
        assert_eq!(a.device_code(), b.device_code());
    }

    #[test]
    fn debug_不泄露私钥() {
        let id = DeviceIdentity::generate();
        let s = format!("{id:?}");
        assert!(s.contains("redacted"));
        assert!(!s.contains(&hex::encode(id.secret_bytes())[..16]));
    }
}
