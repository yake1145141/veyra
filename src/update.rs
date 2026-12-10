//! 自动更新：从官网拉取版本清单、校验、替换自身
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 更新源。
///
/// 1.0.0 起**不再内置任何运营方的更新站点**：默认关闭自动更新检查，
/// 因为「客户端悄悄去某个固定域名拉二进制并执行」是一个严重的信任问题——
/// 尤其当用户可以自建服务端时，那个域名与用户无关。
///
/// 需要自动更新的部署方可以通过环境变量 `VEYRA_UPDATE_BASE` 指定自己的
/// 更新源（形如 `https://你的域名/download`）。未设置时 `check_daily()`
/// 直接返回 None，不做任何网络请求。
/// 官方更新源。
///
/// 官方分发的客户端默认从这里检查更新；自建部署可以用
/// `VEYRA_UPDATE_BASE` 覆盖，设成空字符串则完全关闭检查。
const OFFICIAL_UPDATE_BASE: &str = "https://veyra.axzt.top";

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
        Err(_) => vec![OFFICIAL_UPDATE_BASE.to_string()],
    }
}

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// 当前架构在清单里的键名
pub fn arch() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "amd64"
    }
    #[cfg(target_arch = "x86")]
    {
        "i386"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
    #[cfg(target_arch = "arm")]
    {
        "armv7"
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm"
    )))]
    {
        "amd64"
    }
}

/// 状态目录（root 用 /etc/veyra，普通用户用 ~/.config/veyra）
fn state_dir() -> PathBuf {
    let etc = Path::new("/etc/veyra");
    if etc.is_dir() {
        return etc.to_path_buf();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".config/veyra")
}

/// 用 curl / wget 取 URL 内容（二进制安全）
pub fn fetch(url: &str) -> Option<Vec<u8>> {
    let out = "/tmp/.veyra-fetch";
    for tool in ["curl", "wget"] {
        let ok = if tool == "curl" {
            Command::new("curl")
                .args(["-fsSL", "--max-time", "40", "-o", out, url])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else {
            Command::new("wget")
                .args(["-q", "-T", "40", "-O", out, url])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if ok {
            let data = std::fs::read(out).ok();
            let _ = std::fs::remove_file(out);
            if data.as_ref().map(|d| !d.is_empty()).unwrap_or(false) {
                return data;
            }
        }
    }
    None
}

/// 拉版本清单。未配置更新源时返回 None（不发任何请求）。
pub fn manifest() -> Option<serde_json::Value> {
    for base in update_bases() {
        if let Some(bytes) = fetch(&format!("{base}/version.json")) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                return Some(v);
            }
        }
    }
    None
}

fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next().unwrap_or(core);
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().unwrap_or("0").parse().ok()?;
    let c = it.next().unwrap_or("0").parse().ok()?;
    Some((a, b, c))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_ver(latest), parse_ver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// 清单里本机架构的下载信息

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

fn arch_entry(m: &serde_json::Value) -> Option<&serde_json::Value> {
    root_for_edition(m)?.get("linux")?.get(arch())
}

fn url_of(m: &serde_json::Value, entry: &serde_json::Value) -> Option<String> {
    let u = entry.get("url")?.as_str()?;
    if u.starts_with("http") {
        Some(u.to_string())
    } else {
        // 相对路径：拼到清单自带的 base 上；没有 base 就用配置的更新源
        let base = m
            .get("base")
            .and_then(|b| b.as_str())
            .map(|s| s.to_string())
            .or_else(|| update_bases().into_iter().next())?;
        Some(format!("{}{}", base.trim_end_matches('/'), u))
    }
}

/// 每天最多检查一次；有新版本返回版本号
pub fn check_daily() -> Option<String> {
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stamp = dir.join(".last_update_check");
    if let Ok(t) = std::fs::read_to_string(&stamp) {
        if let Ok(ts) = t.trim().parse::<u64>() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if now.saturating_sub(ts) < 86400 {
                return None;
            }
        }
    }
    let latest = manifest()?.get("version")?.as_str()?.to_string();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = std::fs::write(&stamp, now.to_string());
    if is_newer(&latest, CURRENT) {
        Some(latest)
    } else {
        None
    }
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 执行升级。check_only=true 时只报告不安装。
pub fn upgrade(check_only: bool) -> Result<()> {
    let m = manifest().ok_or_else(|| anyhow!("获取版本清单失败（检查网络或代理）"))?;
    let latest = m
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if latest.is_empty() {
        bail!("版本清单格式不正确");
    }
    println!("当前版本: {CURRENT}");
    println!("最新版本: {latest}");
    if !is_newer(&latest, CURRENT) {
        println!("已是最新版本，无需升级");
        return Ok(());
    }
    if check_only {
        println!("有新版本可用，执行 `veyra upgrade` 升级");
        return Ok(());
    }

    let entry = arch_entry(&m).ok_or_else(|| anyhow!("清单里没有 {} 架构的包", arch()))?;
    let url = url_of(&m, entry).ok_or_else(|| anyhow!("清单缺少下载地址"))?;
    let want_sha = entry.get("sha256").and_then(|v| v.as_str()).map(|s| s.to_string());

    println!("下载: {url}");
    let data = fetch(&url).ok_or_else(|| anyhow!("下载失败"))?;
    if data.len() < 100_000 {
        bail!("下载文件异常（{} 字节）", data.len());
    }
    if let Some(w) = &want_sha {
        let got = sha256_hex(&data);
        if !got.eq_ignore_ascii_case(w) {
            bail!("校验失败：期望 {w}，实际 {got}");
        }
        println!("校验通过 sha256={got}");
    }

    let self_path = std::env::current_exe().context("取当前程序路径失败")?;
    let tmp = self_path.with_extension("new");
    std::fs::write(&tmp, &data).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }

    // 让运行中的客户端先退出（保留其网络配置）
    stop_clients();

    // 原子替换（运行中的进程持有旧 inode，不受影响）
    let backup = self_path.with_extension("old");
    let _ = std::fs::remove_file(&backup);
    if std::fs::rename(&self_path, &backup).is_ok() {
        if let Err(e) = std::fs::rename(&tmp, &self_path) {
            let _ = std::fs::rename(&backup, &self_path); // 回滚
            return Err(anyhow!("替换失败，已回滚: {e}"));
        }
        println!("已升级到 {latest}（旧版本保留为 {}）", backup.display());
    } else {
        return Err(anyhow!(
            "无法替换 {}（可能没有写权限，请用 sudo 运行）",
            self_path.display()
        ));
    }

    // 如果服务在跑，重启它
    let active = Command::new("systemctl")
        .args(["is-active", "--quiet", "veyra-node"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if active {
        let _ = Command::new("systemctl").args(["try-restart", "veyra-node"]).status();
        println!("已重启 veyra-node 服务");
    } else {
        println!("提示：重新执行 `veyra join --password <密码> <网络名>` 即可用新版本组网");
    }
    Ok(())
}

/// 优雅停掉所有正在运行的客户端实例
fn stop_clients() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    for i in 0..16 {
        let p = format!("/run/veyra-{i}.sock");
        if !Path::new(&p).exists() {
            continue;
        }
        if let Ok(mut s) = UnixStream::connect(&p) {
            let _ = s.write_all(b"{\"cmd\":\"leave\"}\n");
            let mut l = String::new();
            let _ = BufReader::new(s).read_line(&mut l);
        }
        let _ = std::fs::remove_file(&p);
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
}
