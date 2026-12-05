//! 客户端运行时配置
//!
//! 注意：1.0.0 起，网络密钥不再存放在配置文件里，也不再由配置文件提供
//! `psk`/`net_key`。密钥由「网络名 + 密码」经 Argon2id + HKDF-SHA256 在运行时
//! 派生（见 `veyra_core::kdf`），配置文件只保存与密钥无关的节点参数。
//!
//! 这样做是为了避免把派生密钥写到磁盘上——磁盘上的密钥是长期有效的攻击面。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub network: NetworkCfg,
    pub supernode: SupernodeCfg,
    pub node: NodeCfg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkCfg {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupernodeCfg {
    pub addr: String,
    /// 已固定的服务端公钥指纹（`xxxx:xxxx:...`）。
    ///
    /// * `None`：首次连接，走 TOFU —— 接受并记住服务端公钥。
    /// * `Some(fp)`：必须与此指纹一致，否则报 `ServerMismatch` 并**拒绝连接**。
    ///
    /// 这是防中间人的关键：一旦固定，攻击者换掉服务端就会被发现。
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// 是否允许前向保密握手（默认开）。
    ///
    /// 关闭后回落到长期 `data_key` 加密，行为与 1.0.0 一致（无前向保密）。
    /// 只在排查兼容性问题时关闭。
    #[serde(default = "default_true")]
    pub forward_secrecy: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeCfg {
    pub id: u32,
    pub name: String,
    pub vip: String,
    pub port: u16,
    pub tap: String,
    #[serde(default = "default_mtu")]
    pub mtu: u16,
    /// "l2"（默认）或 "l3"（与 Windows Wintun 互通）
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mtu() -> u16 {
    1400
}

fn default_mode() -> String {
    "l2".to_string()
}

impl Config {
    pub fn simple(supernode: &str, tap: &str, port: u16, mode: &str) -> Config {
        Config {
            network: NetworkCfg { name: String::new() },
            supernode: SupernodeCfg {
                addr: supernode.to_string(),
                fingerprint: None,
                forward_secrecy: true,
            },
            node: NodeCfg {
                id: 0,
                name: String::new(),
                vip: String::new(),
                port,
                tap: tap.to_string(),
                mtu: 1400,
                mode: mode.to_string(),
            },
        }
    }

    #[cfg(unix)]
    pub fn tap_mode(&self) -> crate::tap::Mode {
        if self.node.mode.eq_ignore_ascii_case("l3") {
            crate::tap::Mode::L3
        } else {
            crate::tap::Mode::L2
        }
    }

    /// 读取配置文件。
    pub fn load(path: &str) -> anyhow::Result<Self> {
        use anyhow::Context;
        let s = std::fs::read_to_string(path).with_context(|| format!("读取 {path} 失败"))?;
        let c: Config = toml::from_str(&s).context("解析配置失败")?;
        c.validate()?;
        Ok(c)
    }

    /// 校验节点参数。
    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::bail;
        if self.node.tap.len() >= 16 {
            bail!("tap 名称过长（最多 15 个字符），当前值: {}", self.node.tap);
        }
        if self.node.mtu < 576 {
            bail!("mtu 不能小于 576（IPv4 最小重组缓冲），当前值: {}", self.node.mtu);
        }
        if self.node.port == 0 {
            bail!("port 不能为 0");
        }
        if self.supernode.addr.trim().is_empty() {
            bail!("supernode.addr 不能为空");
        }
        if let Some(fp) = &self.supernode.fingerprint {
            if !veyra_core::server_identity::is_valid_fingerprint(fp) {
                bail!(
                    "supernode.fingerprint 格式非法（应为 32 位 hex，可用冒号分隔），当前值: {fp}"
                );
            }
        }
        Ok(())
    }

    /// 写回配置文件（先写临时文件再 rename，避免断电留下半个文件）。
    pub fn save(&self, path: &str) -> anyhow::Result<()> {
        use anyhow::Context;
        let s = toml::to_string_pretty(self)?;
        if let Some(dir) = std::path::Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = format!("{path}.tmp");
        std::fs::write(&tmp, s).with_context(|| format!("写入 {tmp} 失败"))?;
        std::fs::rename(&tmp, path).with_context(|| format!("替换 {path} 失败"))?;
        Ok(())
    }
}
