//! Tauri 命令层：前端唯一的后端入口。
//!
//! 约定：
//! * 每个命令都是**异步**的（`async fn`），长耗时操作放到 `spawn_blocking`，
//!   绝不阻塞 UI 主线程。
//! * 错误统一用 `Result<T, String>`，字符串是**给用户看的中文**，
//!   不是 Rust 的 Debug 输出。
//! * 命令内部不弹任何窗口（没有 MessageBox），反馈全部走返回值或事件。

use std::sync::Arc;

use crate::config::{valid_server, CloseAction, Settings};
use crate::dto::{
    snapshot_to_dto, ConnectResult, NetSnapshot, ServerTestResult, VersionInfo,
};
use crate::engine::{Engine, Start};
use crate::state::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

type R<T> = Result<T, String>;

// ---------------------------------------------------------------- 设置

#[tauri::command]
pub fn get_settings(state: State<'_, Arc<AppState>>) -> Settings {
    state.settings_snapshot()
}

#[tauri::command]
pub fn save_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: Settings,
) -> R<Settings> {
    // 服务器地址若给了就必须合法，避免把坏地址存进去
    if !settings.server.trim().is_empty() && !valid_server(&settings.server) {
        return Err("服务器地址格式不正确，应为 host:port（IPv6 需方括号）".into());
    }
    for b in &settings.backup_servers {
        if !b.trim().is_empty() && !valid_server(b) {
            return Err(format!("备用服务器地址格式不正确: {b}"));
        }
    }

    let updated = state.update_settings(|s| {
        *s = settings.clone();
    })?;

    // 开机自启是系统状态，要以注册表实际结果为准回写到配置
    let actual = crate::services::autostart::set_enabled(updated.autostart);
    if actual != updated.autostart {
        let _ = state.update_settings(|s| s.autostart = actual);
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("settings://changed", ());
    }
    Ok(state.settings_snapshot())
}

#[tauri::command]
pub fn set_autostart(state: State<'_, Arc<AppState>>, enabled: bool) -> R<bool> {
    let actual = crate::services::autostart::set_enabled(enabled);
    state.update_settings(|s| s.autostart = actual)?;
    Ok(actual)
}

#[tauri::command]
pub fn get_autostart() -> bool {
    crate::services::autostart::is_enabled()
}

// ---------------------------------------------------------------- 环境信息

#[tauri::command]
pub fn is_elevated() -> bool {
    crate::services::is_elevated()
}

#[tauri::command]
pub fn system_reduced_motion() -> bool {
    crate::services::system_reduced_motion()
}

#[tauri::command]
pub fn copy_text(text: String) -> bool {
    crate::services::set_clipboard(&text)
}

#[tauri::command]
pub fn validate_server(addr: String) -> bool {
    valid_server(&addr)
}

#[tauri::command]
pub fn get_version() -> VersionInfo {
    VersionInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        arch: crate::update::arch().to_string(),
        protocol: crate::protocol::PROTO_VERSION,
        kdf_version: veyra_core::kdf::KDF_VERSION,
        fs_version: veyra_core::forward_secrecy::FS_VERSION,
    }
}

// ---------------------------------------------------------------- 网络实例

/// 列出所有已保存的网络及其是否在运行。
#[tauri::command]
pub fn list_networks(state: State<'_, Arc<AppState>>) -> Vec<SavedNetView> {
    let settings = state.settings_snapshot();
    let engines = state.engines.lock().ok();
    settings
        .nets
        .iter()
        .map(|n| {
            // 运行中的实例以它真实绑定的网卡/端口为准；
            // 未运行时才回落到配置里记住的值。
            let live = engines.as_ref().and_then(|g| g.get(&n.net));
            let running = live.map(|r| r.is_running()).unwrap_or(false);
            SavedNetView {
                net: n.net.clone(),
                has_password: !n.pass.is_empty(),
                adapter: live
                    .map(|r| r.adapter.clone())
                    .unwrap_or_else(|| n.adapter.clone().unwrap_or_default()),
                port: live.map(|r| r.port).unwrap_or_else(|| n.port.unwrap_or(0)),
                running,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedNetView {
    pub net: String,
    pub has_password: bool,
    pub adapter: String,
    pub port: u16,
    pub running: bool,
}

/// 当前所有运行中网络的快照（总览页用）。
#[tauri::command]
pub fn get_snapshots(state: State<'_, Arc<AppState>>) -> Vec<NetSnapshot> {
    let Ok(engines) = state.engines.lock() else {
        return Vec::new();
    };
    let mut out: Vec<NetSnapshot> = engines
        .values()
        .filter_map(|r| r.engine.snap.lock().ok().map(|s| snapshot_to_dto(&s)))
        .collect();
    out.sort_by(|a, b| a.net.cmp(&b.net));
    out
}

/// 单个网络的快照。
#[tauri::command]
pub fn get_snapshot(state: State<'_, Arc<AppState>>, net: String) -> Option<NetSnapshot> {
    let engines = state.engines.lock().ok()?;
    let r = engines.get(&net)?;
    let snap = r.engine.snap.lock().ok()?;
    Some(snapshot_to_dto(&snap))
}

/// 加入/创建网络。
///
/// 流程与旧客户端一致：校验 → 检查权限 → 启动引擎 → 存入状态。
/// 唯一的差异是不再有任何弹窗，全部通过返回值告知前端。
#[tauri::command]
pub async fn connect(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    net: String,
    password: String,
    server: Option<String>,
) -> R<ConnectResult> {
    let net = net.trim().to_string();
    if net.is_empty() {
        return Err("网络名不能为空".into());
    }
    if password.is_empty() {
        return Err("网络密码不能为空".into());
    }

    // 已经在这个网络里？
    {
        let engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        if let Some(r) = engines.get(&net) {
            let running = r.engine.snap.lock().map(|s| s.running).unwrap_or(false);
            if running {
                return Ok(ConnectResult {
                    ok: true,
                    needs_elevation: false,
                    message: format!("已经在网络 {net} 中"),
                });
            }
        }
    }

    let settings = state.settings_snapshot();

    // 服务器地址：参数优先，其次配置里的主服务器
    let sup = server
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            // 没显式给地址时，按出口位置选官方节点；
            // 但用户自己配过服务器（自建部署）就绝不改动。
            // edition_auto_pick_disabled
            if false
                && crate::config::can_auto_pick(
                &settings.server,
                settings.server_auto,
                &settings.server_fingerprint,
            )
            {
                if let Some(auto) = crate::config::recommend_server() {
                    eprintln!("[sup] 已按出口位置自动选择服务器：{auto}");
                    return auto;
                }
            }
            settings.server.trim().to_string()
        });
    if sup.is_empty() {
        return Err("尚未配置服务器地址，请先在「设置 → 服务器」中填写".into());
    }
    if !valid_server(&sup) {
        return Err(format!("服务器地址格式不正确: {sup}"));
    }

    // 创建 Wintun 网卡需要管理员权限
    if !crate::services::is_elevated() {
        // 先记住这个网络，提权重启后可以自动接上
        let _ = state.update_settings(|s| {
            s.remember_net(&net, &password);
        });
        let ok = crate::services::relaunch_elevated(&[]);
        return Ok(ConnectResult {
            ok: false,
            needs_elevation: true,
            message: if ok {
                "需要管理员权限创建虚拟网卡，已请求提权。请在系统提示中允许后重试。".into()
            } else {
                "需要管理员权限创建虚拟网卡，但提权请求被拒绝。".into()
            },
        });
    }

    // 分配网卡名与端口，并记住密码
    let (adapter, port) = {
        let mut s = settings.clone();
        let slot = s.alloc_slot(&net);

        // 用户在设置里指定了固定 UDP 端口：只在「没有别的运行实例占用同一端口」
        // 时生效。多开网络时仍走各自的槽位端口，否则第二个实例会绑定失败。
        let port_in_use = state
            .engines
            .lock()
            .map(|g| {
                g.values()
                    .any(|r| r.port == s.udp_port && r.is_running())
            })
            .unwrap_or(true);
        let chosen = if s.udp_port != 0 && !port_in_use {
            s.udp_port
        } else {
            slot.1
        };

        s.remember_net(&net, &password);
        let _ = s.save();
        let _ = state.update_settings(|cur| {
            *cur = s.clone();
        });
        (slot.0, chosen)
    };

    // 首次连接成功后把服务端指纹写回配置（TOFU）。
    // 注意取 inner() 的 Arc 而不是 State 本身：闭包要 'static，
    // State<'a, _> 带着命令的生命周期，不能跨线程长期持有。
    let st_fp: std::sync::Arc<crate::state::AppState> = state.inner().clone();
    let fp_addr_for_cb = sup.clone();
    let on_new_fingerprint: std::sync::Arc<dyn Fn(String) + Send + Sync> =
        std::sync::Arc::new(move |fp: String| {
            if let Ok(mut s) = st_fp.settings.lock() {
                if s.server_fingerprint == fp {
                    return;
                }
                s.server_fingerprint = fp.clone();
                // 同时记下这个指纹属于哪台服务器，换服后不能再拿它校验
                s.server_fingerprint_addr = fp_addr_for_cb.clone();
                let snapshot = s.clone();
                drop(s);
                let _ = snapshot.save();
            }
            crate::logs::record(&format!("[sup] 已记住服务端指纹 {fp}"));
        });

    // 指纹必须与地址配对：换了服务器就不能拿旧指纹去校验，
    // 否则自动选服一旦切到另一台就报「服务端身份不匹配」。
    let pinned_fp = crate::config::pinned_fingerprint(
        &sup,
        &settings.server_fingerprint,
        &settings.server_fingerprint_addr,
    );

    let cfg = Start {
        net: net.clone(),
        password,
        supernode: sup,
        device: settings.device.clone(),
        name: settings.name.clone(),
        adapter: adapter.clone(),
        port,
        fingerprint: pinned_fp,
        forward_secrecy: settings.forward_secrecy,
        on_new_fingerprint: Some(on_new_fingerprint),
    };

    let engine = Engine::start(cfg);
    {
        let mut engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        engines.insert(
            net.clone(),
            crate::state::RunningNet {
                engine: std::sync::Arc::new(engine),
                port,
                adapter: adapter.clone(),
            },
        );
    }

    crate::logs::record(&format!("[{net}] 已启动网络实例（网卡 {adapter}，端口 {port}）"));

    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("net://changed", ());
    }

    Ok(ConnectResult {
        ok: true,
        needs_elevation: false,
        message: format!("正在加入网络 {net}"),
    })
}

/// 删除一个已保存的网络（先断开再忘记）。
///
/// 只删本地记录，不影响服务端网络本身——别人可能还在用。
#[tauri::command]
pub fn forget_network(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    net: String,
) -> R<Settings> {
    // 先停掉
    let engine = {
        let mut engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        engines.remove(&net).map(|r| r.engine)
    };
    if let Some(e) = engine {
        e.stop();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if e.snap.lock().map(|s| !s.running).unwrap_or(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    let updated = state.update_settings(|s| s.forget_net(&net))?;
    crate::logs::record(&format!("[{net}] 已从本地列表移除"));
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("net://changed", ());
    }
    Ok(updated)
}

/// 取某个网络保存的密码（用于「重新连接」时预填）。
///
/// 只在本地进程内返回，不写日志；前端只在密码输入框里使用。
#[tauri::command]
pub fn get_saved_password(state: State<'_, Arc<AppState>>, net: String) -> Option<String> {
    state.settings_snapshot().password_of(&net)
}

/// 断开并移除某个网络。
#[tauri::command]
pub fn disconnect(app: AppHandle, state: State<'_, Arc<AppState>>, net: String) -> R<()> {
    let engine = {
        let mut engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        engines.remove(&net).map(|r| r.engine)
    };
    let Some(e) = engine else {
        return Ok(());
    };
    e.stop();

    // 等它真的停下再返回，避免前端以为断了但网卡还占着
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if e.snap.lock().map(|s| !s.running).unwrap_or(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    crate::logs::record(&format!("[{net}] 已断开"));
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("net://changed", ());
    }
    Ok(())
}

// ---------------------------------------------------------------- 设备操作

#[tauri::command]
pub fn kick_device(state: State<'_, Arc<AppState>>, net: String, device: String) -> R<()> {
    with_engine(&state, &net, |e| e.kick(device.clone()))?;
    Ok(())
}

#[tauri::command]
pub fn unban_device(state: State<'_, Arc<AppState>>, net: String, device: String) -> R<()> {
    with_engine(&state, &net, |e| e.unban(device.clone()))?;
    Ok(())
}

#[tauri::command]
pub fn rename_self(state: State<'_, Arc<AppState>>, net: String, name: String) -> R<()> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("名字不能为空".into());
    }
    if name.chars().count() > 32 {
        return Err("名字最长 32 个字符".into());
    }
    with_engine(&state, &net, |e| e.rename(name.clone()))?;
    state.update_settings(|s| s.name = name)?;
    Ok(())
}

#[tauri::command]
pub fn ping_peer(state: State<'_, Arc<AppState>>, net: String, id: u32) -> R<()> {
    with_engine(&state, &net, |e| e.ping(id))?;
    Ok(())
}

fn with_engine<F: FnOnce(&Engine)>(
    state: &State<'_, Arc<AppState>>,
    net: &str,
    f: F,
) -> R<()> {
    let engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
    let r = engines
        .get(net)
        .ok_or_else(|| format!("网络 {net} 未在运行"))?;
    f(&r.engine);
    Ok(())
}

// ---------------------------------------------------------------- 服务器

/// 测试服务器连通性。
///
/// **只测 TCP**：UDP 无法用「连一下」判断存活（没有握手）。
/// 前端必须如实标注「仅代表 TCP 回退通道」，不能宣称「服务器在线」。
#[tauri::command]
pub async fn test_server(addr: String) -> R<ServerTestResult> {
    if !valid_server(&addr) {
        return Err("服务器地址格式不正确".into());
    }
    let a = addr.trim().to_string();

    let res = tauri::async_runtime::spawn_blocking(move || {
        use std::net::ToSocketAddrs;
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let addrs = match a.to_socket_addrs() {
            Ok(x) => x.collect::<Vec<_>>(),
            Err(e) => {
                return ServerTestResult {
                    addr: a.clone(),
                    tcp_ok: false,
                    latency_ms: None,
                    error: Some(format!("域名解析失败: {e}")),
                }
            }
        };
        if addrs.is_empty() {
            return ServerTestResult {
                addr: a.clone(),
                tcp_ok: false,
                latency_ms: None,
                error: Some("地址解析结果为空".into()),
            };
        }

        let timeout = Duration::from_millis(3000);
        for sa in &addrs {
            match std::net::TcpStream::connect_timeout(sa, timeout) {
                Ok(_) => {
                    return ServerTestResult {
                        addr: a.clone(),
                        tcp_ok: true,
                        latency_ms: Some(start.elapsed().as_millis() as u64),
                        error: None,
                    }
                }
                Err(e) => {
                    let _ = e;
                }
            }
        }

        ServerTestResult {
            addr: a.clone(),
            tcp_ok: false,
            latency_ms: None,
            error: Some("TCP 连接超时或被拒绝（UDP 通道需实际连接后才能判断）".into()),
        }
    })
    .await
    .map_err(|e| format!("测试任务失败: {e}"))?;

    Ok(res)
}

// ---------------------------------------------------------------- 日志

#[derive(Debug, Clone, Serialize)]
pub struct LogPage {
    pub entries: Vec<crate::logs::LogEntry>,
    pub total: usize,
}

#[tauri::command]
pub fn get_logs(
    level: Option<String>,
    keyword: Option<String>,
    limit: Option<usize>,
) -> LogPage {
    let buf = crate::logs::global();
    let n = limit.unwrap_or(1000).clamp(1, 5000);
    LogPage {
        entries: buf.snapshot(level.as_deref(), keyword.as_deref(), n),
        total: buf.len(),
    }
}

#[tauri::command]
pub fn read_log_history(limit: Option<usize>) -> Vec<crate::logs::LogEntry> {
    crate::logs::read_history(limit.unwrap_or(500).clamp(1, 5000))
}

#[tauri::command]
pub fn clear_logs() {
    crate::logs::global().clear();
}

#[tauri::command]
pub fn export_logs() -> R<String> {
    let base = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    let dir = std::path::PathBuf::from(base).join("Desktop");
    let dir = if dir.is_dir() {
        dir
    } else {
        std::env::temp_dir()
    };
    let p = crate::logs::export(&dir).map_err(|e| format!("导出日志失败: {e}"))?;
    Ok(p.display().to_string())
}

// ---------------------------------------------------------------- 诊断

#[tauri::command]
pub async fn run_diagnostics(state: State<'_, Arc<AppState>>) -> R<String> {
    let nets: Vec<(String, bool)> = {
        let engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        engines
            .iter()
            .map(|(k, v)| {
                let running = v.engine.snap.lock().map(|s| s.running).unwrap_or(false);
                (k.clone(), running)
            })
            .collect()
    };
    let snaps: Vec<(String, crate::engine::Snapshot)> = {
        let engines = state.engines.lock().map_err(|_| "引擎状态锁被污染")?;
        engines
            .iter()
            .filter_map(|(k, v)| v.engine.snap.lock().ok().map(|s| (k.clone(), s.clone())))
            .collect()
    };

    let mut body = String::new();
    body.push_str("================ Veyra 诊断报告 ================\n");
    body.push_str(&format!("版本: {}\n", env!("CARGO_PKG_VERSION")));
    body.push_str(&format!("架构: {}\n", crate::update::arch()));
    body.push_str(&format!(
        "管理员权限: {}\n\n",
        crate::services::is_elevated()
    ));
    body.push_str(&crate::diag::collect_env());
    body.push('\n');
    body.push_str(&crate::diag::collect_runtime(&nets, &snaps));

    let path = crate::diag::save_report(&body);
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn reveal_path(path: String) {
    crate::diag::reveal_in_explorer(std::path::Path::new(&path));
}

// ---------------------------------------------------------------- 更新

#[tauri::command]
pub async fn check_update() -> R<crate::update::UpdateInfo> {
    let info = tauri::async_runtime::spawn_blocking(crate::update::check)
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?;
    Ok(info)
}

#[tauri::command]
pub async fn install_update(info: crate::update::UpdateInfo) -> R<String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::update::download_and_install(&info)
            .map(|p| p.display().to_string())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("安装更新失败: {e}"))?
}

// ---------------------------------------------------------------- 窗口

/// 关闭窗口：按用户设置的「关闭行为」决定最小化到托盘还是退出。
#[tauri::command]
pub fn close_window(app: AppHandle, state: State<'_, Arc<AppState>>) -> R<()> {
    let action = state
        .settings_snapshot()
        .close_action;

    match action {
        CloseAction::Tray => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.hide();
            }
        }
        CloseAction::Exit => {
            if let Ok(mut q) = state.quitting.lock() {
                *q = true;
            }
            // 先礼貌地停掉所有引擎，避免留下孤儿网卡
            state.stop_all(3000);
            app.exit(0);
        }
    }
    Ok(())
}

/// 真正退出（托盘菜单「退出」用）。
#[tauri::command]
pub fn quit_app(app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut q) = state.quitting.lock() {
        *q = true;
    }
    state.stop_all(3000);
    app.exit(0);
}

#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}
