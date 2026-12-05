//! 密码派生（Argon2id + HKDF 域分离）
//!
//! # 为什么不用原来的方案
//!
//! 0.7.8 用 `sha256("veyra-data" || 密码 || 网络名)` 直接当数据密钥。两个问题：
//!
//! 1. **没有 KDF 成本**。SHA256 每秒能算上亿次，用户设个 6 位密码等于没有加密，
//!    任何拿到一个密文帧的人都能离线爆破。
//! 2. **没有独立盐**。同样的密码在网络 A 和网络 B 下派生出的密钥只是哈希输入不同，
//!    不存在随机性；两张「彩虹表」就能覆盖大量弱口令。
//!
//! # 现在的方案
//!
//! ```text
//!   master  = Argon2id(密码, salt = 网络随机盐, m=19MiB, t=2, p=1)
//!   verify  = HKDF-SHA256(master, info="veyra/v1/verify")   // 服务端只拿这个做 HMAC
//!   data    = HKDF-SHA256(master, info="veyra/v1/data")     // 端到端数据密钥，永不出客户端
//! ```
//!
//! 三条要求逐一对应：
//!
//! * **独立 Salt**：盐由服务端在创建网络时随机生成（16 字节），随网络公开。
//! * **标准 KDF 进一步派生不同用途的密钥**：HKDF-SHA256 做域分离。
//! * **认证密钥与数据加密密钥不复用**：`verify` 与 `data` 是 HKDF 的两条独立输出，
//!   服务端只保存 `verify`，因此**服务端拿不到端到端数据密钥**。
//!
//! # 版本与兼容
//!
//! `KDF_VERSION` 参与 HKDF 的 info 前缀。协议升级时提高版本号，新旧客户端会
//! 派生出不同密钥、直接鉴权失败并得到明确错误，而不是无限重试。
//! Argon2 参数一并写进 `NetworkParams` 并随网络保存在服务端，这样调参不会
//! 让已存在的网络无法加入。

use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::VeyraError;

/// 当前密钥派生协议版本。
///
/// 变更此值会使所有旧客户端鉴权失败（得到明确错误），因此只在协议大改时提升。
pub const KDF_VERSION: u16 = 1;

/// 网络盐长度（字节）。
pub const SALT_LEN: usize = 16;

/// Argon2id 参数。随网络一起持久化，因此可以按网络逐步升级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkParams {
    /// 内存开销，单位 KiB
    pub mem_kib: u32,
    /// 迭代次数
    pub time_cost: u32,
    /// 并行度
    pub lanes: u32,
    /// 派生协议版本
    pub kdf_version: u16,
}

impl NetworkParams {
    /// 默认参数：Argon2id, 19 MiB, t=2, p=1。
    ///
    /// 这是 OWASP 对 Argon2id 给出的最低推荐配置之一，在低端 Android 设备上
    /// 单次约 100~300 ms，用户可感知但不影响使用。
    pub const DEFAULT: NetworkParams = NetworkParams {
        mem_kib: 19 * 1024,
        time_cost: 2,
        lanes: 1,
        kdf_version: KDF_VERSION,
    };

    /// 校验参数是否在允许范围内，防止配置被写成会让服务端 OOM 的值。
    pub fn validate(&self) -> Result<(), VeyraError> {
        // 下限：不允许把成本降到无意义的程度
        if self.mem_kib < 8 * 1024 {
            return Err(VeyraError::Malformed("argon2 mem_kib 过低（最小 8192）"));
        }
        // 上限：防止恶意配置导致内存耗尽
        if self.mem_kib > 1024 * 1024 {
            return Err(VeyraError::Malformed("argon2 mem_kib 过高（最大 1048576）"));
        }
        if !(1..=10).contains(&self.time_cost) {
            return Err(VeyraError::Malformed("argon2 time_cost 必须在 1~10"));
        }
        if !(1..=16).contains(&self.lanes) {
            return Err(VeyraError::Malformed("argon2 lanes 必须在 1~16"));
        }
        if self.kdf_version != KDF_VERSION {
            return Err(VeyraError::Malformed("不支持的 KDF 版本"));
        }
        Ok(())
    }

    fn to_argon2(self) -> Result<Argon2<'static>, VeyraError> {
        self.validate()?;
        let p = Params::new(self.mem_kib, self.time_cost, self.lanes, Some(32))
            .map_err(|_| VeyraError::Malformed("argon2 参数非法"))?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, p))
    }
}

/// 派生出来的密钥集合。
///
/// 所有字段在析构时清零；`data_key` 只在客户端存在。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DerivedKeys {
    /// 服务端用来验证口令的密钥（HMAC key）。**不是**数据密钥。
    pub verify_key: [u8; 32],
    /// 端到端数据加密密钥。永远不会发送给服务端。
    pub data_key: [u8; 32],
}

impl std::fmt::Debug for DerivedKeys {
    /// 手写 Debug，避免密钥进日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DerivedKeys { verify_key: <redacted>, data_key: <redacted> }")
    }
}

/// 由密码 + 网络名 + 盐派生密钥。
///
/// `network` 参与盐的构造，因此同名密码在不同网络下不会得到相同密钥
/// （即使盐被意外复用）。
pub fn derive_keys(
    network: &str,
    password: &str,
    salt: &[u8; SALT_LEN],
    params: NetworkParams,
) -> Result<DerivedKeys, VeyraError> {
    if network.is_empty() {
        return Err(VeyraError::Malformed("网络名不能为空"));
    }
    if password.is_empty() {
        return Err(VeyraError::Malformed("密码不能为空"));
    }
    let argon = params.to_argon2()?;

    // Argon2 的 salt 需要 >= 8 字节；把网络名哈希进去，让盐与网络绑定。
    let mut salt_input = Zeroizing::new(Vec::with_capacity(SALT_LEN + network.len()));
    salt_input.extend_from_slice(salt);
    salt_input.extend_from_slice(network.as_bytes());

    let mut master = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), &salt_input, master.as_mut())
        .map_err(|_| VeyraError::Malformed("argon2 派生失败"))?;

    Ok(derive_from_master(&master, params.kdf_version))
}

/// 从已算好的 master 继续派生（拆出来便于测试与复用）。
fn derive_from_master(master: &[u8; 32], kdf_version: u16) -> DerivedKeys {
    // HKDF 用 master 作 IKM，盐留空（master 已经是均匀随机），
    // 域分离靠 info 前缀 + 用途标签。
    let prefix = format!("veyra/v{kdf_version}/");
    let hk = Hkdf::<Sha256>::new(None, master);

    let mut verify_key = [0u8; 32];
    let mut data_key = [0u8; 32];

    let info_verify = format!("{prefix}verify");
    let info_data = format!("{prefix}data");

    // 32 字节输出对 HKDF-SHA256 永远成立（上限 255*32），因此不会失败。
    hk.expand(info_verify.as_bytes(), &mut verify_key)
        .expect("HKDF 输出 32 字节不可能失败");
    hk.expand(info_data.as_bytes(), &mut data_key)
        .expect("HKDF 输出 32 字节不可能失败");

    DerivedKeys { verify_key, data_key }
}

/// 生成网络盐。
pub fn gen_salt() -> [u8; SALT_LEN] {
    use rand::RngCore;
    let mut s = [0u8; SALT_LEN];
    rand::thread_rng().fill_bytes(&mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn salt() -> [u8; SALT_LEN] {
        let mut s = [0u8; SALT_LEN];
        for (i, b) in s.iter_mut().enumerate() {
            *b = i as u8;
        }
        s
    }

    #[test]
    fn 相同输入派生相同密钥() {
        let a = derive_keys("net", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        let b = derive_keys("net", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        assert_eq!(a.verify_key, b.verify_key);
        assert_eq!(a.data_key, b.data_key);
    }

    #[test]
    fn 认证密钥与数据密钥必须不同() {
        // 任务书 4.2：避免认证密钥与数据加密密钥直接复用
        let k = derive_keys("net", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        assert_ne!(k.verify_key, k.data_key, "两条 HKDF 输出绝不能相同");
    }

    #[test]
    fn 换密码得到不同密钥() {
        let a = derive_keys("net", "pass1", &salt(), NetworkParams::DEFAULT).unwrap();
        let b = derive_keys("net", "pass2", &salt(), NetworkParams::DEFAULT).unwrap();
        assert_ne!(a.verify_key, b.verify_key);
        assert_ne!(a.data_key, b.data_key);
    }

    #[test]
    fn 换盐得到不同密钥() {
        // 这是原方案缺的能力：同一密码在不同盐下必须完全不同
        let mut s2 = salt();
        s2[0] ^= 0xFF;
        let a = derive_keys("net", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        let b = derive_keys("net", "pass", &s2, NetworkParams::DEFAULT).unwrap();
        assert_ne!(a.data_key, b.data_key);
    }

    #[test]
    fn 换网络名得到不同密钥() {
        let a = derive_keys("netA", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        let b = derive_keys("netB", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        assert_ne!(a.data_key, b.data_key);
    }

    #[test]
    fn 拒绝空密码与空网络名() {
        assert!(derive_keys("", "pass", &salt(), NetworkParams::DEFAULT).is_err());
        assert!(derive_keys("net", "", &salt(), NetworkParams::DEFAULT).is_err());
    }

    #[test]
    fn 拒绝危险的argon2参数() {
        let mut p = NetworkParams::DEFAULT;
        p.mem_kib = 1; // 低到没有防护意义
        assert!(p.validate().is_err());

        let mut p = NetworkParams::DEFAULT;
        p.mem_kib = 4 * 1024 * 1024; // 4 GiB，足以打爆服务端
        assert!(p.validate().is_err());

        let mut p = NetworkParams::DEFAULT;
        p.time_cost = 0;
        assert!(p.validate().is_err());

        assert!(NetworkParams::DEFAULT.validate().is_ok());
    }

    #[test]
    fn debug_输出不泄露密钥() {
        let k = derive_keys("net", "pass", &salt(), NetworkParams::DEFAULT).unwrap();
        let s = format!("{k:?}");
        assert!(s.contains("redacted"));
        // 不能出现任何一段真实密钥的 hex
        assert!(!s.contains(&hex::encode(k.data_key)[..16]));
        assert!(!s.contains(&hex::encode(k.verify_key)[..16]));
    }

    #[test]
    fn 不同_kdf_版本产生不同密钥() {
        let master = [7u8; 32];
        let v1 = derive_from_master(&master, 1);
        let v2 = derive_from_master(&master, 2);
        assert_ne!(v1.verify_key, v2.verify_key);
        assert_ne!(v1.data_key, v2.data_key);
    }
}
