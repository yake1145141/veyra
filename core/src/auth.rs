//! 加入网络的完整认证：口令证明 + 设备签名。
//!
//! # 报文认证的组成
//!
//! 一次注册请求同时要证明两件事：
//!
//! 1. **知道网络密码** —— 用 KDF 派生的 `verify_key` 做 HMAC；
//! 2. **持有该设备的私钥** —— 用 Ed25519 对挑战签名。
//!
//! 两者缺一不可：
//!
//! * 只有口令证明 → 抓到报文的人可以冒充任意设备；
//! * 只有设备签名 → 任何设备都能加入任意网络。
//!
//! 两个证明都覆盖了 `(网络名, 设备码, 时间戳, nonce)`，所以报文既不能跨网络
//! 搬运，也不能重复使用。

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::error::VeyraError;
use crate::identity::{check_timestamp, JoinChallenge, NonceCache, IDENTITY_VERSION};
use crate::kdf::DerivedKeys;

type HmacSha256 = Hmac<Sha256>;

/// 口令证明的域前缀。
const PROOF_DOMAIN: &[u8] = b"veyra/v1/password-proof";

/// 计算口令证明：`HMAC-SHA256(verify_key, domain || network || device || ts || nonce)`。
///
/// 与设备签名覆盖同一组字段，但用不同密钥，避免两者互相替代。
///
/// # 为什么按「验证密钥」而不是按「派生结果」传参
///
/// 服务端**没有也不应该有用户密码**：创建网络时客户端只把 `verify_key`
/// 交给服务端保存，服务端之后用这个密钥验 HMAC 即可。这样服务端既不掌握
/// 密码，也永远拿不到 `data_key`。
pub fn password_proof_with_key(
    verify_key: &[u8; 32],
    network: &str,
    device_code: &str,
    timestamp: u64,
    nonce: &[u8; 16],
) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(verify_key).expect("HMAC 接受任意长度密钥");
    mac.update(PROOF_DOMAIN);
    mac.update(&(network.len() as u32).to_be_bytes());
    mac.update(network.as_bytes());
    mac.update(&(device_code.len() as u32).to_be_bytes());
    mac.update(device_code.as_bytes());
    mac.update(&timestamp.to_be_bytes());
    mac.update(nonce);
    let out = mac.finalize().into_bytes();
    let mut r = [0u8; 32];
    r.copy_from_slice(&out);
    r
}

/// 客户端便捷封装：从派生结果里取验证密钥。
pub fn password_proof(
    keys: &DerivedKeys,
    network: &str,
    device_code: &str,
    timestamp: u64,
    nonce: &[u8; 16],
) -> [u8; 32] {
    password_proof_with_key(&keys.verify_key, network, device_code, timestamp, nonce)
}

/// 服务端校验口令证明，使用常数时间比较。
pub fn verify_password_proof_with_key(
    verify_key: &[u8; 32],
    network: &str,
    device_code: &str,
    timestamp: u64,
    nonce: &[u8; 16],
    claimed: &[u8; 32],
) -> Result<(), VeyraError> {
    let expected = password_proof_with_key(verify_key, network, device_code, timestamp, nonce);
    // 常数时间比较，避免通过响应时间猜 MAC
    if expected.ct_eq(claimed).into() {
        Ok(())
    } else {
        Err(VeyraError::BadPassword)
    }
}

/// 客户端侧校验封装。
pub fn verify_password_proof(
    keys: &DerivedKeys,
    network: &str,
    device_code: &str,
    timestamp: u64,
    nonce: &[u8; 16],
    claimed: &[u8; 32],
) -> Result<(), VeyraError> {
    verify_password_proof_with_key(
        &keys.verify_key,
        network,
        device_code,
        timestamp,
        nonce,
        claimed,
    )
}

/// 客户端构造的一次完整注册请求。
#[derive(Debug, Clone)]
pub struct JoinRequest {
    /// 要签名的挑战字段
    pub challenge: JoinChallenge,
    /// 口令证明
    pub password_proof: [u8; 32],
    /// 设备私钥对挑战的签名
    pub signature: [u8; 64],
}

/// 客户端侧：构造注册请求。
pub fn build_join_request(
    identity: &crate::identity::DeviceIdentity,
    keys: &DerivedKeys,
    network: &str,
    now: u64,
) -> JoinRequest {
    let nonce = crate::identity::gen_nonce();
    let public_key = identity.public_key();
    let device_code = identity.device_code();

    let challenge = JoinChallenge {
        identity_version: IDENTITY_VERSION,
        network: network.to_string(),
        device_code,
        public_key,
        timestamp: now,
        nonce,
    };

    let password_proof = password_proof(
        keys,
        &challenge.network,
        &challenge.device_code,
        challenge.timestamp,
        &nonce,
    );
    let signature = identity.sign_join(&challenge);

    JoinRequest { challenge, password_proof, signature }
}

/// 服务端校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedJoin {
    pub device_code: String,
    pub public_key: [u8; 32],
}

/// 服务端侧：完整校验一条注册请求。
///
/// `verify_key` 是网络创建时登记的验证密钥；服务端不持有密码。
///
/// 顺序很重要，并且**错误信息不能泄露过多**：
/// 先验签（便宜且能立刻拒绝伪造报文），再校时间/nonce，最后验口令。
pub fn verify_join_request(
    req: &JoinRequest,
    verify_key: &[u8; 32],
    now: u64,
    nonces: &mut NonceCache,
) -> Result<VerifiedJoin, VeyraError> {
    let ch = &req.challenge;

    // 1. 协议版本必须完全一致，否则密钥派生规则可能不同
    if ch.identity_version != IDENTITY_VERSION {
        return Err(VeyraError::Malformed("身份协议版本不匹配"));
    }

    // 2. 设备码必须确实由该公钥派生，防止「用别人的设备码配自己的公钥」
    let expected_code = crate::identity::device_code_from_public(&ch.public_key);
    if expected_code != ch.device_code {
        return Err(VeyraError::DeviceMismatch);
    }

    // 3. 设备签名
    ch.verify(&req.signature)?;

    // 4. 时间窗
    check_timestamp(ch.timestamp, now)?;

    // 5. 口令证明（放最后：最贵的一步之前先把明显的伪造挡掉）
    verify_password_proof_with_key(
        verify_key,
        &ch.network,
        &ch.device_code,
        ch.timestamp,
        &ch.nonce,
        &req.password_proof,
    )?;

    // 6. nonce 只能使用一次。放在全部校验通过之后，
    //    避免攻击者用伪造报文把合法 nonce 提前占用。
    nonces.check_and_insert(ch.nonce, now)?;

    Ok(VerifiedJoin {
        device_code: ch.device_code.clone(),
        public_key: ch.public_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{now_secs, DeviceIdentity};
    use crate::kdf::{derive_keys, NetworkParams};

    fn keys(pw: &str) -> DerivedKeys {
        let mut salt = [0u8; 16];
        salt[0] = 42;
        derive_keys("testnet", pw, &salt, NetworkParams::DEFAULT).unwrap()
    }

    fn setup() -> (DeviceIdentity, DerivedKeys, NonceCache) {
        (DeviceIdentity::generate(), keys("correct-horse"), NonceCache::new())
    }

    #[test]
    fn 正常请求可以通过() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let req = build_join_request(&id, &k, "testnet", now);
        let v = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap();
        assert_eq!(v.device_code, id.device_code());
        assert_eq!(v.public_key, id.public_key());
    }

    #[test]
    fn 密码错误被拒绝() {
        let (id, k, mut n) = setup();
        let wrong = keys("wrong-password");
        let now = now_secs();
        let req = build_join_request(&id, &k, "testnet", now);
        let err = verify_join_request(&req, &wrong.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::BadPassword);
    }

    #[test]
    fn 重放同一请求被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let req = build_join_request(&id, &k, "testnet", now);

        // 第一次通过
        assert!(verify_join_request(&req, &k.verify_key, now, &mut n).is_ok());
        // 原样重放：nonce 已被记录
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::Replay);
    }

    #[test]
    fn 过期请求被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        // 签名正确但时间戳很旧
        let old = now - 3600;
        let req = build_join_request(&id, &k, "testnet", old);
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::ClockSkew);
    }

    #[test]
    fn 未来时间戳被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let req = build_join_request(&id, &k, "testnet", now + 3600);
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::ClockSkew);
    }

    #[test]
    fn 设备码与公钥不匹配被拒绝() {
        let (id, k, mut n) = setup();
        let attacker = DeviceIdentity::generate();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        // 攻击者把公钥换成自己的，但保留受害者的设备码
        req.challenge.public_key = attacker.public_key();
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::DeviceMismatch);
    }

    #[test]
    fn 跨网络重放被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        // 把报文搬到另一个网络：签名与口令证明都会失效
        req.challenge.network = "othernet".into();
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert!(
            err == VeyraError::BadSignature || err == VeyraError::BadPassword,
            "跨网络重放必须失败，实际 {err:?}"
        );
    }

    #[test]
    fn 篡改签名被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        req.signature[0] ^= 0xFF;
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::BadSignature);
    }

    #[test]
    fn 篡改口令证明被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        req.password_proof[31] ^= 0x01;
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert_eq!(err, VeyraError::BadPassword);
    }

    #[test]
    fn 协议版本不匹配被拒绝() {
        let (id, k, mut n) = setup();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        req.challenge.identity_version = IDENTITY_VERSION + 1;
        let err = verify_join_request(&req, &k.verify_key, now, &mut n).unwrap_err();
        assert!(matches!(err, VeyraError::Malformed(_)));
    }

    #[test]
    fn 伪造报文不会污染nonce缓存() {
        // 攻击者伪造报文时不能把合法客户端的 nonce 占掉，
        // 否则就成了拒绝服务手段。
        let (id, k, mut n) = setup();
        let now = now_secs();
        let mut req = build_join_request(&id, &k, "testnet", now);
        let good_nonce = req.challenge.nonce;
        req.signature = [0u8; 64]; // 坏签名

        assert!(verify_join_request(&req, &k.verify_key, now, &mut n).is_err());
        assert!(n.is_empty(), "验签失败时不应写入 nonce");

        // 合法请求仍然能用同一个 nonce 成功
        let mut good = build_join_request(&id, &k, "testnet", now);
        good.challenge.nonce = good_nonce;
        // 重新签名以匹配改过的 nonce
        good.signature = id.sign_join(&good.challenge);
        good.password_proof = password_proof(
            &k,
            &good.challenge.network,
            &good.challenge.device_code,
            good.challenge.timestamp,
            &good.challenge.nonce,
        );
        assert!(verify_join_request(&good, &k.verify_key, now, &mut n).is_ok());
    }

    #[test]
    fn 不同设备的证明互不通用() {
        let (a, k, _) = setup();
        let b = DeviceIdentity::generate();
        let now = now_secs();
        let mut req = build_join_request(&a, &k, "testnet", now);
        // 用 b 的设备码替换，签名和口令证明都对不上
        req.challenge.device_code = b.device_code();
        req.challenge.public_key = b.public_key();
        let mut n = NonceCache::new();
        assert!(verify_join_request(&req, &k.verify_key, now, &mut n).is_err());
    }

    #[test]
    fn 服务端只靠验证密钥即可校验() {
        // 服务端没有密码，只有 verify_key，也必须能校验通过
        let (id, k, mut n) = setup();
        let now = now_secs();
        let req = build_join_request(&id, &k, "testnet", now);
        let stored_verify_key = k.verify_key; // 只有这一份被持久化
        assert!(verify_join_request(&req, &stored_verify_key, now, &mut n).is_ok());
    }
}
