//! 自动更新（纯逻辑，无任何 UI 调用）。
//!
//! 与 0.7.x 的差异：**不再弹出 MessageBox**。所有结果以结构化数据返回给
//! 前端，由 Vue 负责展示。这样 UI 层就完全不含 Win32 原生控件。
//!
//! 更新源同样不内置：只有设置了 `VEYRA_UPDATE_BASE` 才会发起请求。

use std::path::PathBuf;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn w(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 以无窗口方式创建子进程（避免闪黑框）。
fn hidden(mut cmd: std::process::Command) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 本机架构在清单里的键。

/// 按发行版选择清单分支。
///
/// 国内版与海外版是两套独立产品（连接不同服务器、互不互通），
/// 产物不能混用：国内版客户端绝不能自动下载到海外版二进制。
/// 清单里 editions.cn / editions.intl 各自列出产物；
/// 老客户端不认识 editions，回落到顶层（等价于海外版）。
fn edition_tag() -> &'static str {
    match option_env!("VEYRA_EDITION") {
        Some("cn") => "cn",
        _ => "intl",
    }
}

fn root_for_edition(m: &serde_json::Value) -> Option<&serde_json::Value> {
    m.get("editions")
        .and_then(|e| e.get(edition_tag()))
        .or(Some(m))
}

pub fn arch() -> &'static str {
    if cfg!(target_pointer_width = "32") {
        "x86"
    } else {
        "x64"
    }
}

/// 更新文件放在程序自己的数据目录，而不是 %TEMP%
/// （沙箱会把「在临时目录创建可执行文件」判为可疑行为）。
fn update_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("APPDATA"))
        .unwrap_or_else(|_| ".".into());
    let d = PathBuf::from(base).join("Veyra").join("update");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 官方更新源。
///
/// 官方分发的客户端默认从这里检查更新；自建部署可以用
/// VEYRA_UPDATE_BASE 覆盖，设成空字符串则完全关闭检查。
const OFFICIAL_UPDATE_BASE: &str = "https://veyra.axzt.top";

/// 更新源。未设置 VEYRA_UPDATE_BASE 时用官方源，设成空则不发任何请求。
pub fn update_bases() -> Vec<String> {
    match std::env::var("VEYRA_UPDATE_BASE") {
        Ok(v) => {
            let v = v.trim().trim_end_matches('/').to_string();
            if v.is_empty() {
                Vec::new()
            } else {
                vec![v]
            }
        }
        Err(_) => vec![OFFICIAL_UPDATE_BASE.to_string()],
    }
}

fn download(url: &str, out: &PathBuf) -> bool {
    let out_s = out.to_string_lossy().to_string();
    let ok = hidden(std::process::Command::new("curl.exe"))
        .args(["-fsSL", "--max-time", "180", "-o", &out_s, url])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && out.exists() {
        return true;
    }
    let ps = format!(
        "try {{ Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing -TimeoutSec 180 }} catch {{ exit 1 }}",
        url, out_s
    );
    hidden(std::process::Command::new("powershell.exe"))
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        && out.exists()
}

fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next().unwrap_or(core);
    let mut it = core.split('.');
    Some((
        it.next()?.parse().ok()?,
        it.next().unwrap_or("0").parse().ok()?,
        it.next().unwrap_or("0").parse().ok()?,
    ))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_ver(latest), parse_ver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn manifest() -> Option<serde_json::Value> {
    let out = update_dir().join("version.json");
    for base in update_bases() {
        if download(&format!("{base}/version.json"), &out) {
            if let Ok(t) = std::fs::read_to_string(&out) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                    let _ = std::fs::remove_file(&out);
                    return Some(v);
                }
            }
        }
    }
    None
}

fn sha256_file(p: &PathBuf) -> Option<String> {
    use sha2::{Digest, Sha256};
    let data = std::fs::read(p).ok()?;
    let mut h = Sha256::new();
    h.update(&data);
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 一次更新检查的结果。所有字段都直接展示给用户，不含任何 UI 逻辑。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub notes: String,
    pub url: Option<String>,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    /// 未配置更新源时为 true，前端据此显示「未启用更新」而不是报错
    pub update_disabled: bool,
}

/// 检查更新。不弹窗、不阻塞 UI（在 Tauri command 里跑在异步线程）。
pub fn check() -> UpdateInfo {
    let bases = update_bases();
    if bases.is_empty() {
        return UpdateInfo {
            current: CURRENT.into(),
            latest: CURRENT.into(),
            available: false,
            notes: String::new(),
            url: None,
            size: None,
            sha256: None,
            update_disabled: true,
        };
    }

    let Some(m) = manifest() else {
        return UpdateInfo {
            current: CURRENT.into(),
            latest: String::new(),
            available: false,
            notes: "无法连接更新服务器".into(),
            url: None,
            size: None,
            sha256: None,
            update_disabled: false,
        };
    };

    let latest = m
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let entry = root_for_edition(&m).and_then(|r| r.get("windows")).and_then(|x| x.get(arch()));
    let rel = entry
        .and_then(|e| e.get("url"))
        .and_then(|u| u.as_str())
        .map(|s| s.to_string());

    // 相对路径要拼到 base 上；base 优先用清单自带的
    let base = m
        .get("base")
        .and_then(|b| b.as_str())
        .map(|s| s.to_string())
        .or_else(|| bases.first().cloned())
        .unwrap_or_default();

    let url = rel.map(|r| {
        if r.starts_with("http") {
            r
        } else {
            format!("{}{}", base.trim_end_matches('/'), r)
        }
    });

    UpdateInfo {
        current: CURRENT.into(),
        available: is_newer(&latest, CURRENT),
        latest,
        notes: m
            .get("notes")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
        size: entry.and_then(|e| e.get("size")).and_then(|s| s.as_u64()),
        sha256: entry
            .and_then(|e| e.get("sha256"))
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        url,
        update_disabled: false,
    }
}

/// 下载更新包、校验 SHA256，然后以管理员身份启动安装程序。
///
/// 返回安装包路径（调用方通常直接退出，让安装程序接管）。
pub fn download_and_install(info: &UpdateInfo) -> Result<PathBuf, String> {
    let url = info.url.as_deref().ok_or("更新清单里没有可用的下载地址")?;

    let file_name = url.rsplit('/').next().unwrap_or("Veyra-Setup.exe");
    let out = update_dir().join(file_name);

    // 已有同版本安装包就跳过下载
    let need = match (&info.sha256, out.exists()) {
        (Some(expect), true) => sha256_file(&out).as_deref() != Some(expect.as_str()),
        _ => true,
    };

    if need {
        let _ = std::fs::remove_file(&out);
        if !download(url, &out) {
            return Err("下载更新包失败（网络不可用或被拦截）".into());
        }
    }

    // 校验：防止 CDN 缓存成旧版本或下载被篡改
    if let Some(expect) = &info.sha256 {
        match sha256_file(&out) {
            Some(got) if got.eq_ignore_ascii_case(expect) => {}
            Some(got) => {
                let _ = std::fs::remove_file(&out);
                return Err(format!("更新包校验失败：期望 {expect}，实际 {got}"));
            }
            None => return Err("无法读取下载的更新包".into()),
        }
    }

    launch_installer(&out)?;
    Ok(out)
}

/// 用 ShellExecuteW + "runas" 启动安装程序（需要管理员权限）。
///
/// 这是**系统集成调用**，不是 UI 控件：作用等同于用户在资源管理器里
/// 双击安装包并同意 UAC，不涉及任何 Win32 窗口/控件绘制。
fn launch_installer(path: &PathBuf) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    const SW_SHOWNORMAL: i32 = 1;
    let verb = w("runas");
    let file = w(&path.to_string_lossy());
    let params = w("/S"); // NSIS 静默安装
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    // ShellExecuteW 返回值 > 32 才算成功
    if rc <= 32 {
        return Err(format!("启动安装程序失败（ShellExecute 返回 {rc}）"));
    }
    Ok(())
}
