//! 配置与生成

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub network: NetworkCfg,
    pub supernode: SupernodeCfg,
    pub node: NodeCfg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkCfg {
    /// 可选：supernode 鉴权用的网络密钥（hex）
    #[serde(default)]
    pub net_key: Option<String>,
    pub name: String,
    /// 64 hex 字符 = 32 字节预共享密钥
    pub psk: String,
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
    /// "l2"(默认) 或 "l3"（与 Windows Wintun 互通）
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
            network: NetworkCfg { name: String::new(), psk: String::new(), net_key: None },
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

    /// supernode 鉴权证明：sha256(net_key || id_be)  的 hex；未配置 net_key 时为空
    pub fn proof(&self) -> String {
        use sha2::{Digest, Sha256};
        let Some(k) = &self.network.net_key else {
            return String::new();
        };
        let Ok(kb) = hex::decode(k.trim()) else {
            return String::new();
        };
        let mut h = Sha256::new();
        h.update(&kb);
        h.update(self.node.id.to_be_bytes());
        hex::encode(h.finalize())
    }
    #[cfg(unix)]
    pub fn tap_mode(&self) -> crate::tap::Mode {
        if self.node.mode.eq_ignore_ascii_case("l3") {
            crate::tap::Mode::L3
        } else {
            crate::tap::Mode::L2
        }
    }

    pub fn load(path: &str) -> Result<Self> {
        let s = std::fs::read_to_string(path).with_context(|| format!("读取 {path} 失败"))?;
        let c: Config = toml::from_str(&s).context("解析配置失败")?;
        c.validate()?;
        Ok(c)
    }

    pub fn psk_bytes(&self) -> Result<[u8; 32]> {
        let raw = hex::decode(self.network.psk.trim()).context("psk 不是合法 hex")?;
        if raw.len() != 32 {
            bail!("psk 必须是 32 字节（64 个 hex 字符）");
        }
        let mut k = [0u8; 32];
        k.copy_from_slice(&raw);
        Ok(k)
    }

    pub fn validate(&self) -> Result<()> {
        self.psk_bytes()?;
        if self.node.tap.len() >= 16 {
            bail!("tap 名称过长");
        }
        Ok(())
    }

    pub fn save(&self, path: &str) -> Result<()> {
        let s = toml::to_string_pretty(self)?;
        std::fs::write(path, s).with_context(|| format!("写入 {path} 失败"))?;
        Ok(())
    }
}

/// 生成一份新配置（随机 PSK）
pub fn generate(id: u32, name: &str, vip: &str, tap: &str, port: u16, supernode: &str, net: &str) -> Config {
    use rand::RngCore;
    let mut psk = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut psk);
    Config {
        network: NetworkCfg { name: net.to_string(), psk: hex::encode(psk), net_key: None },
        supernode: SupernodeCfg { addr: supernode.to_string() },
        node: NodeCfg {
            id,
            name: name.to_string(),
            vip: vip.to_string(),
            port,
            tap: tap.to_string(),
            mtu: 1400,
            mode: "l2".to_string(),
        },
    }
}