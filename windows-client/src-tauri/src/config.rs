//! 本地配置（`%APPDATA%\Veyra\config.json`）。
//!
//! 与旧版 `Saved` 结构**向后兼容**：所有新字段都有默认值，旧配置文件可以直接
//! 读入，读入后按新结构写回即可完成迁移。
//!
//! 这里只存「用户偏好」，不存任何密钥材料——设备私钥由 `identity_store`
//! 用 DPAPI 单独保护。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 内置默认服务器地址。
///
/// 只在用户从未配置过服务器时使用。用户可以随时在设置里改成任何自建地址，
/// 因此这是**默认值而不是硬编码限制**。
/// 内置服务器：随编译版本变化。
///
/// 海外版与国内版是两个独立产品，各连自己的服务器，互不互通。
/// 另一个版本的内置服务器。
///
/// 用来识别「配置文件里存的是另一版的内置地址」这种情况：
/// 用户从海外版换装国内版时，配置里仍是海外的内置地址，
/// 不纠正就会表现为「装了国内版却连海外」。
pub fn other_default_server() -> &'static str {
    if matches!(option_env!("VEYRA_EDITION"), Some("cn")) {
        "38.175.202.200:7777"
    } else {
        "150.242.246.20:7777"
    }
}

pub fn default_server() -> &'static str {
    if matches!(option_env!("VEYRA_EDITION"), Some("cn")) {
        "150.242.246.20:7777"
    } else {
        "38.175.202.200:7777"
    }
}

/// 当前版本标识，用于界面展示与日志。
pub fn edition() -> &'static str {
    if matches!(option_env!("VEYRA_EDITION"), Some("cn")) {
        "国内版"
    } else {
        "海外版"
    }
}

fn d_true() -> bool {
    true
}

/// 询问官方接口，按出口 IP 返回推荐的服务器地址。
///
/// 用系统自带的 curl.exe（Win10 1803+ 起都有），避免为一次选址查询
/// 引入 HTTP/TLS 依赖。任何失败都返回 None，由调用方回落到内置默认。
pub fn recommend_server() -> Option<String> {
    let out = std::process::Command::new("curl.exe")
        .args([
            "-sS",
            "--max-time",
            "4",
            "-H",
            "User-Agent: veyra-client",
            "https://veyra.axzt.top/api/geo",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let key = "\"recommended\"";
    let i = body.find(key)?;
    let rest = &body[i + key.len()..];
    let colon = rest.find(':')?;
    let rest = &rest[colon + 1..];
    let start = rest.find('"')?;
    let rest = &rest[start + 1..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        return None;
    }
    let (host, port) = val.rsplit_once(':')?;
    if host.is_empty() || port.parse::<u16>().ok()? == 0 {
        return None;
    }
    Some(val.to_string())
}

/// 是否需要自动选服。
///
/// 只有「开着自动」并且「用户没改过地址」时才为真：
/// 用户填过自己的服务器（自建部署），就必须一直用他的。
pub fn should_auto_pick(server: &str, auto: bool) -> bool {
    auto && (server.trim().is_empty() || server.trim() == default_server())
}

/// 自动选服是否真的可以执行。
///
/// 除地址条件外，还要求**尚未固定过指纹**：
/// 一旦固定过，说明用户已经成功连过某台服务器，再静默切换到另一台
/// 会换掉他的虚拟 IP 与设备注册，属于意外行为。
pub fn can_auto_pick(server: &str, auto: bool, fingerprint: &str) -> bool {
    should_auto_pick(server, auto) && fingerprint.trim().is_empty()
}

/// 取某地址对应的已固定指纹。
///
/// 只有记录指纹时的地址与当前地址一致才返回；否则视为新服务器，走 TOFU。
pub fn pinned_fingerprint(addr: &str, fp: &str, fp_addr: &str) -> Option<String> {
    if fp.trim().is_empty() {
        return None;
    }
    if !fp_addr.trim().is_empty() && fp_addr.trim() != addr.trim() {
        return None;
    }
    Some(fp.trim().to_string())
}


/// 一个已保存的网络。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedNet {
    pub net: String,
    pub pass: String,
    /// 该网络固定的虚拟网卡名（避免重启后重排导致错位）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// 该网络固定的 UDP 端口
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

fn t() -> bool {
    true
}

/// 关闭窗口的行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    /// 最小化到托盘
    Tray,
    /// 直接退出
    Exit,
}

impl Default for CloseAction {
    fn default() -> Self {
        CloseAction::Tray
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// 设备码（由 Ed25519 公钥派生，只读展示）
    #[serde(default)]
    pub device: String,
    /// 本机显示名
    #[serde(default)]
    pub name: String,
    /// 已保存的网络
    #[serde(default)]
    pub nets: Vec<SavedNet>,

    // ---------- 常规 ----------
    #[serde(default = "t")]
    pub autostart: bool,
    #[serde(default = "t")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub close_action: CloseAction,
    #[serde(default = "t")]
    pub auto_connect: bool,
    /// UI 动画开关（同时尊重系统「减少动态效果」偏好）
    #[serde(default = "t")]
    pub animations: bool,

    // ---------- 服务器 ----------
    /// 主服务器 `host:port`。为空表示尚未配置。
    #[serde(default)]
    pub server: String,
    /// 备用服务器列表
    #[serde(default)]
    pub backup_servers: Vec<String>,
    /// 本机 UDP 端口（0 = 自动）
    #[serde(default)]
    pub udp_port: u16,
    /// 是否允许 TCP 回退
    #[serde(default = "t")]
    pub tcp_fallback: bool,

    // ---------- 外观 ----------
    /// `system` | `light` | `dark`
    #[serde(default = "default_theme")]
    pub theme: String,

    // ---------- 更新 ----------
    #[serde(default = "t")]
    pub auto_check_update: bool,
    /// 已固定的服务端指纹（TOFU）。为空表示首次连接时学习。
    ///
    /// 服务端被替换、或中间人换了一张证书时指纹会变，此时拒绝连接。
    #[serde(default)]
    pub server_fingerprint: String,
    /// 上面的指纹是在哪台服务器上记录的（host:port）。
    ///
    /// 指纹必须和自己对应的地址一起用：换了服务器就是另一台机器，
    /// 拿旧指纹去校验必然失败。为空表示还没固定过任何指纹。
    #[serde(default)]
    pub server_fingerprint_addr: String,
    /// 是否按出口位置自动选择官方服务器。
    /// 用户手填过地址（自建部署）时应为 false，绝不覆盖。
    #[serde(default = "d_true")]
    pub server_auto: bool,
    /// 是否允许前向保密握手。服务端不支持时自动降级。
    #[serde(default = "t")]
    pub forward_secrecy: bool,
}

fn default_theme() -> String {
    "system".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: String::new(),
            name: String::new(),
            nets: Vec::new(),
            autostart: true,
            minimize_to_tray: true,
            close_action: CloseAction::Tray,
            auto_connect: true,
            animations: true,
            // 内置默认服务器。用户可在「设置 → 服务器」里改成任何自建地址，
            // 这是默认值而不是唯一选项。
            server: default_server().into(),
            server_auto: true,
            backup_servers: Vec::new(),
            udp_port: 0,
            tcp_fallback: true,
            theme: "system".into(),
            auto_check_update: true,
            server_fingerprint: String::new(),
            server_fingerprint_addr: String::new(),
            forward_secrecy: true,
        }
    }
}

/// 配置文件路径：`%APPDATA%\Veyra\config.json`
pub fn config_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("Veyra");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("config.json")
}

impl Settings {
    /// 读取配置。文件不存在或损坏时返回默认值（不静默丢用户数据，
    /// 损坏文件会被备份成 `config.bad.json`）。
    pub fn load() -> Self {
        let p = config_path();
        let Ok(text) = std::fs::read_to_string(&p) else {
            return Settings::default();
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(mut s) => {
                s.normalize();
                // 换装另一版本时，配置里可能还留着对方的内置地址。
                // 那只说明用户当初没手填过，应当改成当前版本的内置服务器，
                // 同时清掉属于另一台服务器的指纹。
                if s.server.trim() == other_default_server() {
                    s.server = default_server().to_string();
                    s.server_fingerprint.clear();
                    s.server_fingerprint_addr.clear();
                }
                s
            }
            Err(_) => {
                // 保留现场，避免用户「配置突然全没了」
                let _ = std::fs::copy(&p, p.with_file_name("config.bad.json"));
                Settings::default()
            }
        }
    }

    /// 写回配置。先写临时文件再 rename，避免断电留下半个 JSON。
    pub fn save(&self) -> std::io::Result<()> {
        let p = config_path();
        let text = serde_json::to_string_pretty(self)?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &p)
    }

    /// 补齐空字段（设备码、主机名）。
    pub fn normalize(&mut self) {
        let code = crate::identity_store::load_or_create().device_code();
        if self.device != code {
            self.device = code;
        }
        if self.name.trim().is_empty() {
            self.name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
        }
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
    }

    /// 为某个网络分配（或复用）虚拟网卡名与 UDP 端口。
    ///
    /// 固定下来是为了：断电重启后网卡名不重排，用户手工设置的静态路由
    /// 不会因为「Veyra0 变成 Veyra1」而失效。
    pub fn alloc_slot(&mut self, net: &str) -> (String, u16) {
        if let Some(sn) = self.nets.iter().find(|n| n.net == net) {
            if let (Some(a), Some(p)) = (sn.adapter.clone(), sn.port) {
                if p != 0 {
                    return (a, p);
                }
            }
        }
        let mut idx: u16 = 0;
        loop {
            let cand = format!("Veyra{idx}");
            let taken = self
                .nets
                .iter()
                .any(|n| n.net != net && n.adapter.as_deref() == Some(cand.as_str()));
            if !taken || idx >= 15 {
                break;
            }
            idx += 1;
        }
        let adapter = format!("Veyra{idx}");
        let port = 7790 + idx;
        if let Some(sn) = self.nets.iter_mut().find(|n| n.net == net) {
            sn.adapter = Some(adapter.clone());
            sn.port = Some(port);
        } else {
            self.nets.push(SavedNet {
                net: net.to_string(),
                pass: String::new(),
                adapter: Some(adapter.clone()),
                port: Some(port),
            });
        }
        (adapter, port)
    }

    /// 记住某个网络的密码（加入成功后调用）。
    pub fn remember_net(&mut self, net: &str, pass: &str) {
        if let Some(sn) = self.nets.iter_mut().find(|n| n.net == net) {
            sn.pass = pass.to_string();
        } else {
            self.nets.push(SavedNet {
                net: net.to_string(),
                pass: pass.to_string(),
                adapter: None,
                port: None,
            });
        }
    }

    /// 忘记某个网络。
    pub fn forget_net(&mut self, net: &str) {
        self.nets.retain(|n| n.net != net);
    }

    /// 取某个网络保存的密码。
    pub fn password_of(&self, net: &str) -> Option<String> {
        self.nets
            .iter()
            .find(|n| n.net == net)
            .map(|n| n.pass.clone())
            .filter(|p| !p.is_empty())
    }
}

/// 校验 `host:port`。
///
/// 支持域名、IPv4、以及方括号包裹的 IPv6（`[::1]:7777`）。
pub fn valid_server(s: &str) -> bool {
    let s = s.trim();
    let Some((host, port)) = s.rsplit_once(':') else {
        return false;
    };
    let host = host.trim();
    let Ok(port) = port.trim().parse::<u16>() else {
        return false;
    };
    if port == 0 || host.is_empty() {
        return false;
    }
    // IPv6 字面量必须用方括号，否则 rsplit_once(':') 会切错
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        return false;
    }
    !host.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 服务器地址校验() {
        assert!(valid_server("vpn.example.com:7777"));
        assert!(valid_server("192.0.2.10:7777"));
        assert!(valid_server("[::1]:7777"));
        assert!(valid_server("  host:1  "));

        assert!(!valid_server(""));
        assert!(!valid_server("host"));
        assert!(!valid_server("host:0"));
        assert!(!valid_server("host:99999"));
        assert!(!valid_server(":7777"));
        // 裸 IPv6 会被切错，必须拒绝
        assert!(!valid_server("::1:7777"));
    }

    #[test]
    fn 槽位分配稳定且不重复() {
        let mut s = Settings::default();
        let (a1, p1) = s.alloc_slot("netA");
        let (a2, p2) = s.alloc_slot("netB");
        assert_eq!(a1, "Veyra0");
        assert_eq!(a2, "Veyra1");
        assert_ne!(p1, p2);

        // 再次分配应复用，不应变化
        assert_eq!(s.alloc_slot("netA"), (a1, p1));
        assert_eq!(s.alloc_slot("netB"), (a2, p2));
    }

    #[test]
    fn 网络密码可存取与忘记() {
        let mut s = Settings::default();
        s.remember_net("n1", "pw");
        assert_eq!(s.password_of("n1").as_deref(), Some("pw"));
        s.forget_net("n1");
        assert!(s.password_of("n1").is_none());
    }

    #[test]
    fn 旧配置可反序列化并补齐默认值() {
        // 0.7.x 的最小配置：只有 device/name/nets/autostart/server
        let old = r#"{
            "device":"VY-AAAA-BBBB",
            "name":"pc",
            "nets":[{"net":"n","pass":"p"}],
            "autostart":false,
            "server":"1.2.3.4:7777"
        }"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.server, "1.2.3.4:7777");
        assert!(!s.autostart);
        // 新字段走默认值
        assert_eq!(s.theme, "system");
        assert!(s.minimize_to_tray);
        assert_eq!(s.close_action, CloseAction::Tray);
    }
}
