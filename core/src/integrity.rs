//! 本地状态文件的完整性校验。
//!
//! # 解决什么问题
//!
//! 服务端把「网络、设备公钥、吊销状态、房主、虚拟 IP 绑定」存进一个 JSON
//! 文件。没有校验时，能写这个文件的进程可以悄悄改掉这些字段——把自己的
//! 设备码设为房主、把被吊销的设备从列表里删掉、把别人的 VIP 抢过来，
//! 服务端重启后完全无法察觉。
//!
//! # 做了什么
//!
//! 用服务端身份种子经 HKDF 派生一把专用 HMAC 密钥，对状态做**确定性**
//! 序列化后签名。加载时校验，不匹配就拒绝启动。
//!
//! 密钥和状态是分离的：能写状态目录但读不到身份文件的场景（降权账号、
//! 配置错误的共享目录、备份误覆盖）会被检出。
//!
//! # 没做什么（如实说明）
//!
//! root 能同时读身份文件和状态文件，因此 **root 仍然可以篡改**，并且能
//! 重新算出合法 MAC。同一权限域内无法用密码学自证，这需要外部审计
//! （远程日志、只读挂载、TPM）。这里不宣称能防 root。

use hmac::{Hmac, Mac};
use hkdf::Hkdf;
use sha2::Sha256;

/// 状态 MAC 密钥长度。
pub const KEY_LEN: usize = 32;

/// 由服务端身份种子派生状态完整性密钥。
///
/// 用 HKDF 而不是直接用种子：种子还用于 Ed25519 签名，不同用途必须域分离，
/// 否则一处泄露会牵连另一处。
pub fn integrity_key(identity_seed: &[u8; 32]) -> [u8; KEY_LEN] {
    let hk = Hkdf::<Sha256>::new(None, identity_seed);
    let mut key = [0u8; KEY_LEN];
    // 32 字节输出对 HKDF-SHA256 永远成立
    let _ = hk.expand(b"veyra/state-integrity/v1", &mut key);
    key
}

/// 对一组「带名字的字节块」计算 HMAC-SHA256，返回小写 hex。
///
/// 每个块都带 4 字节长度前缀，因此 `("ab","c")` 与 `("a","bc")` 不会
/// 产生相同输入。调用方负责按**确定性顺序**传入（通常是名字排序），
/// 否则 `HashMap` 的随机迭代顺序会让每次重启都校验失败。
pub fn hmac_parts_hex(key: &[u8; KEY_LEN], parts: &[&[u8]]) -> String {
    let mut mac = match <Hmac<Sha256> as Mac>::new_from_slice(key) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    for p in parts {
        mac.update(&(p.len() as u32).to_be_bytes());
        mac.update(p);
    }
    hex::encode(mac.finalize().into_bytes())
}

/// 常量时间比较两个 hex 字符串是否相等。
pub fn mac_eq(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && a.as_bytes().ct_eq(b.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> [u8; 32] {
        [5u8; 32]
    }

    #[test]
    fn 同一输入得到同一_mac() {
        let k = integrity_key(&seed());
        let a = hmac_parts_hex(&k, &[b"net1", b"payload"]);
        let b = hmac_parts_hex(&k, &[b"net1", b"payload"]);
        assert_eq!(a, b);
        assert_eq!(a.len(), 64, "SHA256 hex 应为 64 字符");
    }

    #[test]
    fn 换种子换_mac() {
        let k1 = integrity_key(&[1u8; 32]);
        let k2 = integrity_key(&[2u8; 32]);
        assert_ne!(
            hmac_parts_hex(&k1, &[b"x"]),
            hmac_parts_hex(&k2, &[b"x"])
        );
    }

    #[test]
    fn 内容变化会被检出() {
        let k = integrity_key(&seed());
        let base = hmac_parts_hex(&k, &[b"net", b"owner=A"]);
        let tampered = hmac_parts_hex(&k, &[b"net", b"owner=B"]);
        assert_ne!(base, tampered);
        assert!(!mac_eq(&base, &tampered));
    }

    #[test]
    fn 长度前缀避免拼接歧义() {
        let k = integrity_key(&seed());
        // ("ab","c") 与 ("a","bc") 必须产生不同 MAC
        assert_ne!(
            hmac_parts_hex(&k, &[b"ab", b"c"]),
            hmac_parts_hex(&k, &[b"a", b"bc"])
        );
        // ("abc") 与 ("ab","c") 也必须不同
        assert_ne!(
            hmac_parts_hex(&k, &[b"abc"]),
            hmac_parts_hex(&k, &[b"ab", b"c"])
        );
    }

    #[test]
    fn 块顺序影响结果() {
        let k = integrity_key(&seed());
        assert_ne!(
            hmac_parts_hex(&k, &[b"a", b"b"]),
            hmac_parts_hex(&k, &[b"b", b"a"])
        );
    }

    #[test]
    fn mac_eq_对长度不同返回假() {
        assert!(!mac_eq("abcd", "abc"));
        assert!(mac_eq("abcd", "abcd"));
        assert!(!mac_eq("abcd", "abce"));
    }
}
