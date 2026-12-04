//! 服务端（supernode）配置文件
//!
//! 目标：让用户能自建服务端，所有运行参数集中在一个 TOML 里。
//! 设计原则：
//!   * 每个字段都有默认值，缺省即可运行
//!   * 加载时做类型与合法性校验，错误信息指明字段名
//!   * 内部接口（metrics）默认只监听 127.0.0.1，不暴露公网

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::Path;

/// 与服务端运行参数一一对应，字段语义与 `server::Cfg` 保持同步
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerFile {
    /// UDP 监听地址（组网数据与信令都走这里）
    #[serde(default = "d_bind")]
    pub bind: String,
    /// 中继限速（Mbps），0 表示不中继
    #[serde(default = "d_relay")]
    pub relay_mbps: f64,
    /// 状态目录（网络、VIP 绑定、黑名单）
    #[serde(default = "d_state")]
    pub state_dir: String,
    /// 指标接口监听地址；设为空串可完全关闭
    #[serde(default = "d_metrics")]
    pub metrics_bind: String,
    /// 管理接口 socket 路径（仅本机可访问）
    #[serde(default = "d_admin")]
    pub admin_socket: String,
    /// 对端空闲超时（秒）：超过则从在线列表移除
    #[serde(default = "d_idle")]
    pub peer_idle_s: u64,
    /// TCP 回退监听是否启用（与 UDP 同端口）
    #[serde(default = "d_true")]
    pub tcp_fallback: bool,
    /// 日志等级：error / warn / info / debug
    #[serde(default = "d_level")]
    pub log_level: String,
}

fn d_bind() -> String {
    "0.0.0.0:7777".into()
}
fn d_relay() -> f64 {
    20.0
}
fn d_state() -> String {
    "/var/lib/veyra".into()
}
fn d_metrics() -> String {
    "127.0.0.1:9177".into()
}
fn d_admin() -> String {
    "/run/veyra-admin.sock".into()
}
fn d_idle() -> u64 {
    15
}
fn d_true() -> bool {
    true
}
fn d_level() -> String {
    "info".into()
}

impl Default for ServerFile {
    fn default() -> Self {
        Self {
            bind: d_bind(),
            relay_mbps: d_relay(),
            state_dir: d_state(),
            metrics_bind: d_metrics(),
            admin_socket: d_admin(),
            peer_idle_s: d_idle(),
            tcp_fallback: d_true(),
            log_level: d_level(),
        }
    }
}

impl ServerFile {
    /// 从 TOML 字符串解析并校验
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: ServerFile = toml::from_str(text).context("配置文件不是合法的 TOML")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 从文件读取；文件不存在时返回默认配置（用于首次运行）
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        Self::parse(&text)
    }

    /// 合法性校验，错误信息带字段名，方便运维定位
    pub fn validate(&self) -> Result<()> {
        // bind 必须是可解析的 SocketAddr
        if self.bind.parse::<std::net::SocketAddr>().is_err() {
            bail!("bind 不是合法的 地址:端口（示例 0.0.0.0:7777），当前值: {}", self.bind);
        }
        if !(0.0..=100_000.0).contains(&self.relay_mbps) {
            bail!("relay_mbps 必须在 0 ~ 100000 之间，当前值: {}", self.relay_mbps);
        }
        if self.relay_mbps == 0.0 {
            // 允许：表示只做信令，不转发数据
        }
        if self.state_dir.trim().is_empty() {
            bail!("state_dir 不能为空");
        }
        // metrics：允许空串（关闭）或合法地址
        if !self.metrics_bind.is_empty() && self.metrics_bind.parse::<std::net::SocketAddr>().is_err() {
            bail!(
                "metrics_bind 不是合法的 地址:端口（示例 127.0.0.1:9177，留空关闭），当前值: {}",
                self.metrics_bind
            );
        }
        if self.peer_idle_s == 0 || self.peer_idle_s > 3600 {
            bail!("peer_idle_s 必须在 1 ~ 3600 之间，当前值: {}", self.peer_idle_s);
        }
        const LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];
        if !LEVELS.contains(&self.log_level.as_str()) {
            bail!(
                "log_level 必须是 {:?} 之一，当前值: {}",
                LEVELS,
                self.log_level
            );
        }
        Ok(())
    }

    /// 拆出指标监听的端口（0 表示关闭），供既有代码路径复用
    pub fn metrics_port(&self) -> u16 {
        if self.metrics_bind.is_empty() {
            return 0;
        }
        self.metrics_bind
            .parse::<std::net::SocketAddr>()
            .map(|a| a.port())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认配置合法() {
        let c = ServerFile::default();
        assert!(c.validate().is_ok());
        assert_eq!(c.bind, "0.0.0.0:7777");
        assert_eq!(c.metrics_bind, "127.0.0.1:9177");
        assert_eq!(c.metrics_port(), 9177);
    }

    #[test]
    fn 空配置等于默认() {
        let c = ServerFile::parse("").expect("空 TOML 应使用默认值");
        assert_eq!(c.relay_mbps, 20.0);
        assert_eq!(c.peer_idle_s, 15);
    }

    #[test]
    fn 部分字段覆盖() {
        let c = ServerFile::parse("relay_mbps = 100.0\nbind = \"0.0.0.0:8888\"\n").unwrap();
        assert_eq!(c.relay_mbps, 100.0);
        assert_eq!(c.bind, "0.0.0.0:8888");
        assert_eq!(c.state_dir, "/var/lib/veyra", "未写的字段应保持默认");
    }

    #[test]
    fn 拒绝非法地址() {
        let e = ServerFile::parse("bind = \"not-an-address\"\n").unwrap_err().to_string();
        assert!(e.contains("bind"), "错误信息应指明字段: {e}");
    }

    #[test]
    fn 拒绝非法限速() {
        let e = ServerFile::parse("relay_mbps = -5.0\n").unwrap_err().to_string();
        assert!(e.contains("relay_mbps"), "{e}");
    }

    #[test]
    fn 拒绝未知字段() {
        let e = ServerFile::parse("unknown_field = 1\n").unwrap_err().to_string();
        assert!(e.contains("unknown") || e.contains("TOML"), "{e}");
    }

    #[test]
    fn 指标可关闭() {
        let c = ServerFile::parse("metrics_bind = \"\"\n").unwrap();
        assert_eq!(c.metrics_port(), 0);
    }

    #[test]
    fn 拒绝非法日志等级() {
        let e = ServerFile::parse("log_level = \"loud\"\n").unwrap_err().to_string();
        assert!(e.contains("log_level"), "{e}");
    }
}