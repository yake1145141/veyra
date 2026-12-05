//! 可识别的错误类型。
//!
//! 任务要求「注册失败时返回可识别的错误类型，区分认证失败、服务器不可用、
//! 设备被吊销和网络故障」。这里把协议层能够确定判断的情况都拆成独立变体，
//! 让客户端可以据此决定「重试 / 停止重试 / 提示用户改密码」。

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum VeyraError {
    /// 网络名或密码错误（派生出的 join 密钥对不上）。
    #[error("网络密码错误")]
    BadPassword,

    /// 设备公钥与此前登记的公钥不一致：有人在冒用该设备标识。
    #[error("设备身份不匹配：该设备标识已绑定其它公钥")]
    DeviceMismatch,

    /// 设备已被房主吊销，必须重新授权后才能再次加入。
    #[error("设备已被吊销，需要房主重新授权")]
    DeviceRevoked,

    /// 设备已被房主拉黑（与吊销分开，因为解封路径不同）。
    #[error("设备已被房主移出该网络")]
    DeviceBanned,

    /// 网络不存在且未要求创建。
    #[error("网络不存在")]
    NetworkNotFound,

    /// 设备数量 / 网络数量 / 连接数触顶。
    #[error("已达服务端容量上限：{0}")]
    Capacity(&'static str),

    /// 请求频率过高，应退避重试。
    #[error("请求过于频繁，请稍后重试")]
    RateLimited,

    /// 时间戳超出允许窗口：时钟漂移或重放攻击。
    #[error("请求时间戳超出允许窗口")]
    ClockSkew,

    /// 该 nonce 已经使用过（重放）。
    #[error("检测到重放的注册请求")]
    Replay,

    /// 签名校验失败。
    #[error("签名校验失败")]
    BadSignature,

    /// 服务端身份与本地固定的指纹不一致：可能是换了服务器，也可能是中间人。
    #[error("服务端身份不匹配：期望 {expected}，实际 {actual}")]
    ServerMismatch {
        /// 本地固定的指纹
        expected: String,
        /// 服务端实际给出的指纹
        actual: String,
    },

    /// 报文结构非法（长度、字段、编码问题）。
    #[error("报文格式非法：{0}")]
    Malformed(&'static str),

    /// 配置或本地状态问题。
    #[error("本地错误：{0}")]
    Local(String),
}

/// 客户端应当如何处理这个错误。
///
/// 把「该不该重试」从错误本身分离出来，避免客户端各处重复写判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// 指数退避后重试（临时性故障）。
    Retry,
    /// 不要自动重试，需要用户或房主介入。
    Fatal,
    /// 需要用户修正本机凭据或设置（密码、系统时钟）。
    FixCredentials,
}

impl VeyraError {
    pub fn recovery(&self) -> Recovery {
        match self {
            // 服务端过载与限流是临时的，退避后重试有意义
            VeyraError::RateLimited | VeyraError::Capacity(_) => Recovery::Retry,
            // 密码错了要用户改；时钟偏差也要用户改（见下）
            VeyraError::BadPassword | VeyraError::ClockSkew => Recovery::FixCredentials,
            // 下面这些重试多少次都没用
            VeyraError::DeviceMismatch
            | VeyraError::DeviceRevoked
            | VeyraError::DeviceBanned
            | VeyraError::NetworkNotFound
            | VeyraError::Replay
            | VeyraError::BadSignature
            | VeyraError::ServerMismatch { .. }
            | VeyraError::Malformed(_)
            | VeyraError::Local(_) => Recovery::Fatal,
        }
    }

    /// 协议层错误码，供客户端做稳定判断（不依赖中文文案）。
    pub fn code(&self) -> &'static str {
        match self {
            VeyraError::BadPassword => "bad_password",
            VeyraError::DeviceMismatch => "device_mismatch",
            VeyraError::DeviceRevoked => "device_revoked",
            VeyraError::DeviceBanned => "device_banned",
            VeyraError::NetworkNotFound => "network_not_found",
            VeyraError::Capacity(_) => "capacity",
            VeyraError::RateLimited => "rate_limited",
            VeyraError::ClockSkew => "clock_skew",
            VeyraError::Replay => "replay",
            VeyraError::BadSignature => "bad_signature",
            VeyraError::ServerMismatch { .. } => "server_mismatch",
            VeyraError::Malformed(_) => "malformed",
            VeyraError::Local(_) => "local",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 错误码稳定且唯一() {
        let all = [
            VeyraError::BadPassword,
            VeyraError::DeviceMismatch,
            VeyraError::DeviceRevoked,
            VeyraError::DeviceBanned,
            VeyraError::NetworkNotFound,
            VeyraError::Capacity("devices"),
            VeyraError::RateLimited,
            VeyraError::ClockSkew,
            VeyraError::Replay,
            VeyraError::BadSignature,
            VeyraError::ServerMismatch {
                expected: "aabb".into(),
                actual: "ccdd".into(),
            },
            VeyraError::Malformed("x"),
            VeyraError::Local("y".into()),
        ];
        let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
        let n = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), n, "错误码必须两两不同，否则客户端无法区分");
    }

    #[test]
    fn 只有临时性错误允许重试() {
        assert_eq!(VeyraError::RateLimited.recovery(), Recovery::Retry);
        assert_eq!(VeyraError::Capacity("devices").recovery(), Recovery::Retry);
        assert_eq!(VeyraError::BadPassword.recovery(), Recovery::FixCredentials);
        // 被吊销绝不能靠重试绕过
        assert_eq!(VeyraError::DeviceRevoked.recovery(), Recovery::Fatal);
        assert_eq!(VeyraError::Replay.recovery(), Recovery::Fatal);
    }

    #[test]
    fn 时钟偏差不归类为可重试() {
        // 时钟偏差不会因为重试而消失。若归类为 Retry，客户端会每 2 秒
        // 重试一次、永远失败——正是必须避免的无限重试。
        assert_eq!(VeyraError::ClockSkew.recovery(), Recovery::FixCredentials);
    }

    #[test]
    fn 服务端指纹不匹配绝不重试() {
        // 指纹不匹配意味着可能被中间人劫持，重试只会继续把设备码发给对方
        let e = VeyraError::ServerMismatch {
            expected: "aaaa".into(),
            actual: "bbbb".into(),
        };
        assert_eq!(e.recovery(), Recovery::Fatal);
        assert_eq!(e.code(), "server_mismatch");
    }

    #[test]
    fn 指纹不匹配的错误信息同时给出两边() {
        let e = VeyraError::ServerMismatch {
            expected: "aaaa:bbbb".into(),
            actual: "cccc:dddd".into(),
        };
        let s = e.to_string();
        assert!(s.contains("aaaa:bbbb"), "必须告诉用户期望值: {s}");
        assert!(s.contains("cccc:dddd"), "必须告诉用户实际值: {s}");
    }
}
