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
            supernode: SupernodeCfg { addr: supernode.to_string() },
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
}
