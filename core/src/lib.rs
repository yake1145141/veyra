//! Veyra 共享核心。
//!
//! 这个 crate 被服务端、Windows 客户端、Android 核心和 Linux 客户端同时使用，
//! 目的是让**协议、密钥派生、设备身份只有一份实现**。0.7.8 里同样的逻辑
//! 在 `src/client.rs`、`windows-client/src/engine.rs`、`android/core/src/lib.rs`
//! 各写了一遍，改一处漏两处是迟早的事。
//!
//! # 模块
//!
//! * [`kdf`] —— Argon2id 口令派生 + HKDF 域分离
//! * [`identity`] —— Ed25519 设备身份、设备码、吊销与重授权
//! * [`auth`] —— 注册请求的口令证明与设备签名
//! * [`forward_secrecy`] —— X25519 临时密钥交换，会话级前向保密
//! * [`server_identity`] —— 服务端 Ed25519 身份与指纹固定（防中间人）
//! * [`error`] —— 可识别的错误类型与重试建议
//!
//! # 安全边界
//!
//! * 服务端只持有 `DerivedKeys::verify_key`，用于校验口令证明。
//! * `DerivedKeys::data_key` 只存在于客户端，用于端到端加密数据面。
//!   服务端代码路径里没有任何地方需要它。
//! * 启用前向保密后，数据面用的是 [`forward_secrecy::DataKey::Session`]，
//!   由临时 X25519 密钥派生的会话密钥；长期 `data_key` 只用于认证握手。
//! * 任何 `Debug` 实现都不会输出密钥；错误信息也不含密钥材料。

#![deny(clippy::unwrap_used)]
#![warn(missing_debug_implementations)]

pub mod auth;
pub mod router;
pub mod switch;
pub mod lifecycle;
pub mod error;
pub mod forward_secrecy;
pub mod identity;
pub mod integrity;
pub mod kdf;
pub mod server_identity;

pub use error::{Recovery, VeyraError};

/// 对外公布的能力与版本信息，便于客户端与服务端握手时比对。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreInfo {
    /// 身份/签名协议版本
    pub identity_version: u16,
    /// 密钥派生协议版本
    pub kdf_version: u16,
    /// 前向保密协议版本（0 = 不支持）
    pub fs_version: u16,
}

/// 当前核心的协议版本。
pub const CORE: CoreInfo = CoreInfo {
    identity_version: identity::IDENTITY_VERSION,
    kdf_version: kdf::KDF_VERSION,
    fs_version: forward_secrecy::FS_VERSION,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 核心版本信息与各模块一致() {
        assert_eq!(CORE.identity_version, identity::IDENTITY_VERSION);
        assert_eq!(CORE.kdf_version, kdf::KDF_VERSION);
        assert_eq!(CORE.fs_version, forward_secrecy::FS_VERSION);
    }

    #[test]
    fn 默认参数通过自校验() {
        assert!(kdf::NetworkParams::DEFAULT.validate().is_ok());
    }
}
