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
    /// 服务端名称，参与身份挑战签名。
    ///
    /// 客户端会把这个名字一起验签，因此「把 A 服务器的应答搬到 B 服务器」
    /// 会失败。留空时使用主机名；仍为空则用 `veyra-supernode`。
    #[serde(default = "d_server_name")]
    pub server_name: String,
    /// Minimum client software version (e.g. "1.0.0").
    ///
    /// Empty means no enforcement. When set, clients reporting an
    /// older version get upgrade_required and are told where to
    /// download. This lets us force upgrades without bumping the
    /// protocol version.
    #[serde(default)]
    pub min_client_version: String,

    // ---------- 容量与资源保护 ----------
    /// 最大并发在线设备数（所有网络合计）。0 表示不限制（不建议）
    #[serde(default = "d_max_peers")]
    pub max_peers: usize,
    /// 单个网络最多设备数
    #[serde(default = "d_max_net_devices")]
    pub max_devices_per_net: usize,
    /// 最多网络数量
    #[serde(default = "d_max_nets")]
    pub max_networks: usize,
    /// 单包最大字节数（超过直接丢弃，防御超大报文耗尽内存）
    #[serde(default = "d_max_packet")]
    pub max_packet_bytes: usize,
    /// 每个来源 IP 每分钟最多注册次数（0 表示不限制）
    #[serde(default = "d_reg_limit")]
    pub reg_per_min: u32,
    /// 每个来源 IP 同时允许的 TCP 回退连接数
    #[serde(default = "d_max_conns")]
    pub max_conns_per_ip: usize,
    /// 单设备中继限速（Mbps），0 表示使用全局 relay_mbps
    #[serde(default)]
    pub relay_mbps_per_peer: f64,
    /// 中继令牌桶容量（秒）。越小越不容易突发占满带宽
    #[serde(default = "d_burst")]
    pub relay_burst_s: f64,
}

fn d_max_peers() -> usize {
    10_000
}
fn d_max_net_devices() -> usize {
    253
}
fn d_max_nets() -> usize {
    65_536
}
fn d_max_packet() -> usize {
    2048
}
fn d_reg_limit() -> u32 {
    120
}
fn d_max_conns() -> usize {
    64
}
fn d_burst() -> f64 {
    0.1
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
    // 放在 /run/veyra/ 而不是 /run/ 根下：systemd 的 RuntimeDirectory=veyra
    // 会创建该目录并交给服务用户，而 /run 本身是 root:root 755，
    // 服务用户无权在其中创建 socket。
    "/run/veyra/admin.sock".into()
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
fn d_server_name() -> String {
    hostname_or_default()
}

/// 取主机名作为默认服务端名称；失败时回落到固定串。
fn hostname_or_default() -> String {
    for p in ["/etc/hostname", "/proc/sys/kernel/hostname"] {
        if let Ok(s) = std::fs::read_to_string(p) {
            let t = s.trim();
            if !t.is_empty() && t.len() <= 64 {
                return t.to_string();
            }
        }
    }
    if let Ok(h) = std::env::var("HOSTNAME") {
        let t = h.trim();
        if !t.is_empty() && t.len() <= 64 {
            return t.to_string();
        }
    }
    "veyra-supernode".to_string()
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
            server_name: d_server_name(),
            max_peers: d_max_peers(),
            max_devices_per_net: d_max_net_devices(),
            max_networks: d_max_nets(),
            max_packet_bytes: d_max_packet(),
            reg_per_min: d_reg_limit(),
            max_conns_per_ip: d_max_conns(),
            relay_mbps_per_peer: 0.0,
            relay_burst_s: d_burst(),
            min_client_version: String::new(),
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
        // server_name 参与身份签名，必须非空且不含控制字符
        if self.server_name.trim().is_empty() {
            bail!("server_name 不能为空（它参与服务端身份签名）");
        }
        if self.server_name.len() > 64 {
            bail!("server_name 最长 64 字节，当前长度: {}", self.server_name.len());
        }
        if self.server_name.chars().any(|c| c.is_control()) {
            bail!("server_name 不能包含控制字符");
        }
        // 容量参数：0 会让服务端拒绝一切，必须显式拒绝
        if self.max_peers == 0 {
            bail!("max_peers 不能为 0；如需不限制请填一个足够大的值");
        }
        if self.max_devices_per_net == 0 || self.max_devices_per_net > 253 {
            bail!(
                "max_devices_per_net 必须在 1 ~ 253 之间（/24 网段可用主机数），当前值: {}",
                self.max_devices_per_net
            );
        }
        if self.max_networks == 0 {
            bail!("max_networks 不能为 0");
        }
        // 报文上限：太小会把正常帧丢掉，太大则给了攻击者放大内存的机会
        if self.max_packet_bytes < 512 || self.max_packet_bytes > 65_535 {
            bail!(
                "max_packet_bytes 必须在 512 ~ 65535 之间，当前值: {}",
                self.max_packet_bytes
            );
        }
        if !(0.0..=1.0).contains(&self.relay_burst_s) || self.relay_burst_s <= 0.0 {
            bail!(
                "relay_burst_s 必须大于 0 且不超过 1.0，当前值: {}",
                self.relay_burst_s
            );
        }
        if self.relay_mbps_per_peer < 0.0 {
            bail!("relay_mbps_per_peer 不能为负数，当前值: {}", self.relay_mbps_per_peer);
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

    #[test]
    fn 容量参数有合理默认值() {
        let c = ServerFile::default();
        assert_eq!(c.max_peers, 10_000);
        assert_eq!(c.max_devices_per_net, 253);
        assert_eq!(c.max_packet_bytes, 2048);
        assert_eq!(c.reg_per_min, 120);
        assert_eq!(c.max_conns_per_ip, 64);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn 拒绝零容量() {
        assert!(ServerFile::parse("max_peers = 0\n").is_err());
        assert!(ServerFile::parse("max_networks = 0\n").is_err());
    }

    #[test]
    fn 拒绝超出_24_网段的设备上限() {
        // 100.64.X.0/24 最多 253 个可用主机地址
        let e = ServerFile::parse("max_devices_per_net = 300\n").unwrap_err().to_string();
        assert!(e.contains("max_devices_per_net"), "{e}");
        assert!(ServerFile::parse("max_devices_per_net = 0\n").is_err());
    }

    #[test]
    fn 拒绝危险的报文上限() {
        // 太小会误伤正常帧
        assert!(ServerFile::parse("max_packet_bytes = 100\n").is_err());
        // 太大给了放大攻击空间
        assert!(ServerFile::parse("max_packet_bytes = 1000000\n").is_err());
        assert!(ServerFile::parse("max_packet_bytes = 1500\n").is_ok());
    }

    #[test]
    fn 拒绝非法突发窗口() {
        assert!(ServerFile::parse("relay_burst_s = 0.0\n").is_err());
        assert!(ServerFile::parse("relay_burst_s = 5.0\n").is_err());
        assert!(ServerFile::parse("relay_burst_s = 0.2\n").is_ok());
    }

    #[test]
    fn 限速可以按设备单独设置() {
        let c = ServerFile::parse("relay_mbps_per_peer = 5.0\n").unwrap();
        assert_eq!(c.relay_mbps_per_peer, 5.0);
        // 负数是配置错误
        assert!(ServerFile::parse("relay_mbps_per_peer = -1.0\n").is_err());
    }

    #[test]
    fn 完整配置样例文件可解析() {
        // 保证随仓库发布的示例配置真的能用，而不是写了个错的
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("veyra-server.example.toml");
        let text = std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("读取示例配置 {} 失败: {e}", p.display()));
        let c = ServerFile::parse(&text).unwrap_or_else(|e| panic!("示例配置不合法: {e}"));
        assert!(c.validate().is_ok());
        // 示例里指标接口必须是本机地址，不能默认暴露公网
        assert!(
            c.metrics_bind.starts_with("127.0.0.1") || c.metrics_bind.is_empty(),
            "示例配置的 metrics_bind 不应默认暴露公网: {}",
            c.metrics_bind
        );
    }
}