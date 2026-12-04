//! 控制面消息（客户端 ↔ supernode）

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PeerInfo {
    /// 会话内节点号（用于中继路由）
    pub id: u32,
    /// 设备码（长期身份）
    pub device: String,
    pub name: String,
    pub vip: String,
    pub addr: String,
    #[serde(default)]
    pub tcp: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub owner: bool,
    /// 对端上报的局域网地址（同网可直接连，不用打洞）
    #[serde(default)]
    pub locals: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t")]
pub enum Ctrl {
    /// 注册/心跳
    #[serde(rename = "reg")]
    Reg {
        device: String,
        name: String,
        net: String,
        /// sha256("veyra-auth" || 密码 || 网络名)
        auth: String,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        tcp_port: u16,
        /// 为 true 时若网络不存在则创建
        #[serde(default)]
        create: bool,
        /// 本机局域网地址（ip:port）
        #[serde(default)]
        locals: Vec<String>,
    },
    #[serde(rename = "peers")]
    Peers {
        peers: Vec<PeerInfo>,
        #[serde(default)]
        your_id: u32,
        #[serde(default)]
        your_vip: Option<String>,
        #[serde(default)]
        owner: bool,
        #[serde(default)]
        net: String,
        #[serde(default)]
        err: Option<String>,
        /// 仅房主可见：该网络被封禁的设备码
        #[serde(default)]
        banned: Vec<String>,
    },
    /// 房主踢人
    #[serde(rename = "kick")]
    Kick { device: String },
    /// 改名
    #[serde(rename = "rename")]
    Rename { name: String },
    /// 房主解封
    #[serde(rename = "unban")]
    Unban { device: String },
    /// 大报文分片（超过 MTU 的控制消息切成多片传输）
    #[serde(rename = "chunk")]
    Chunk { s: usize, n: usize, d: String },
    /// 集群复制
    #[serde(rename = "repl")]
    Repl { peers: Vec<PeerInfo> },
}