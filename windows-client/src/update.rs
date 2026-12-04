//! Windows 自动更新：拉版本清单 → 提示 → 下载安装包 → 静默安装
#![allow(dead_code)]

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;

use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 更新源。
///
/// 1.0.0 起不再内置任何运营方的更新站点：默认关闭自动更新检查。
/// 部署方可通过环境变量 `VEYRA_UPDATE_BASE` 指定自己的更新源；
/// 未设置时 `check()` 直接返回 None，不发任何网络请求。
fn update_bases() -> Vec<String> {
    match std::env::var("VEYRA_UPDATE_BASE") {
        Ok(v) => {
            let v = v.trim().trim_end_matches('/').to_string();
            if v.is_empty() {
                Vec::new()
            } else {
                vec![v]
            }
        }
        Err(_) => Vec::new(),
    }
}
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn w(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn hidden(mut cmd: std::process::Command) -> std::process::Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 本机架构在清单里的键
pub fn arch() -> &'static str {
    if cfg!(target_pointer_width = "32") {
        "x86"
    } else {
        "x64"
    }
}

/// 更新文件放在程序自己的数据目录，而不是 %TEMP%
/// （沙箱会把"在临时目录创建可执行文件"判为可疑行为）
fn update_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("APPDATA"))
        .unwrap_or_else(|_| ".".into());
    let d = PathBuf::from(base).join("Veyra").join("update");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 下载 URL 到文件（curl 优先，失败用 PowerShell）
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

/// 拉取清单。未配置更新源时返回 None（不发任何请求）。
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

/// 计算文件 sha256（用于校验下载的安装包没被 CDN 缓存成旧版本）
fn sha256_file(p: &PathBuf) -> Option<String> {
    use sha2::{Digest, Sha256};
    let data = std::fs::read(p).ok()?;
    let mut h = Sha256::new();
    h.update(&data);
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

unsafe fn msg(text: &str, title: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    MessageBoxW(
        std::ptr::null_mut(),
        w(text).as_ptr(),
        w(title).as_ptr(),
        flags,
    )
}

/// 检查并在用户同意后安装更新。manual=true 表示由用户点击菜单触发（总会给出反馈）
pub fn check_and_update(manual: bool) {
    let m = match manifest() {
        Some(m) => m,
        None => {
            if manual {
                unsafe {
                    msg(
                        "检查更新失败：无法连接更新服务器。\n请检查网络后重试。",
                        "Veyra 更新",
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
            return;
        }
    };
    let latest = m
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if latest.is_empty() || !is_newer(&latest, CURRENT) {
        if manual {
            unsafe {
                msg(
                    &format!("当前已是最新版本（{CURRENT}）。"),
                    "Veyra 更新",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        return;
    }

    let entry = match m.get("windows").and_then(|x| x.get(arch())) {
        Some(e) => e,
        None => return,
    };
    let rel = match entry.get("url").and_then(|u| u.as_str()) {
        Some(u) => u.to_string(),
        None => return,
    };
    let base = match m
        .get("base")
        .and_then(|b| b.as_str())
        .map(|s| s.to_string())
        .or_else(|| update_bases().into_iter().next())
    {
        Some(b) => b,
        None => return,
    };
    let url = if rel.starts_with("http") {
        rel
    } else {
        format!("{}{}", base.trim_end_matches('/'), rel)
    };

    let notes = m
        .get("notes")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let ask = format!(
        "发现新版本 {latest}（当前 {CURRENT}）\\n{notes}\\n\\n是否立即下载并安装？\\n（安装过程中程序会自动关闭，完成后重新打开）"
    );
    let r = unsafe { msg(&ask, "Veyra 有新版本", MB_YESNO | MB_ICONQUESTION) };
    if r != IDYES {
        return;
    }

    let installer = update_dir().join(format!("Veyra-Setup-{latest}.exe"));
    if !download(&url, &installer) {
        unsafe {
            msg(
                "下载安装包失败，请手动到 https://veyra.axzt.top/download.html 下载。",
                "Veyra 更新失败",
                MB_OK | MB_ICONERROR,
            );
        }
        return;
    }
    // sha256 校验：防止 CDN 缓存了同名旧文件
    let want = entry
        .get("sha256")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !want.is_empty() {
        match sha256_file(&installer) {
            Some(got) if got.eq_ignore_ascii_case(&want) => {}
            Some(got) => {
                let _ = std::fs::remove_file(&installer);
                unsafe {
                    msg(
                        &format!(
                            "安装包校验失败，可能下载到了旧缓存文件。\n\n期望: {}…\n实际: {}…\n\n请稍后重试，或到 https://veyra.axzt.top/download.html 手动下载。",
                            &want[..want.len().min(16)],
                            &got[..got.len().min(16)]
                        ),
                        "Veyra 更新失败",
                        MB_OK | MB_ICONERROR,
                    );
                }
                return;
            }
            None => {}
        }
    }

    // 简单体积校验，避免拿到错误页
    if std::fs::metadata(&installer).map(|m| m.len()).unwrap_or(0) < 500_000 {
        unsafe {
            msg("下载的安装包不完整，请手动下载。", "Veyra 更新失败", MB_OK | MB_ICONERROR);
        }
        return;
    }

    // 静默安装，装完由安装包自动拉起新版本
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let file = w(&installer.to_string_lossy());
    let params = w("/SILENT /SUPPRESSMSGBOXES /NORESTART");
    let ret = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w("open").as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret as isize) <= 32 {
        unsafe {
            msg(
                "启动安装程序失败，请手动运行下载的安装包。",
                "Veyra 更新失败",
                MB_OK | MB_ICONERROR,
            );
        }
        return;
    }
    // 退出当前实例，让安装程序替换文件
    std::process::exit(0);
}

/// 后台启动：延迟后自动检查一次
pub fn spawn_background_check(delay_secs: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(delay_secs));
        check_and_update(false);
    });
}
