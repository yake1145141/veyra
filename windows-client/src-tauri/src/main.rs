//! Veyra 桌面客户端入口。
//!
//! 架构：**Rust 只做后端**（网络引擎、Wintun、系统集成、托盘），
//! 全部视觉界面在 `src/`（Vue 3）里，通过 Tauri 的 command / event 通信。
//! 这个文件里没有任何窗口控件绘制代码。
//!
//! 保留的系统集成能力：
//! * 系统托盘（Tauri 托盘 API，菜单是系统原生的——这是托盘 API 的固有限制，
//!   不影响主界面）
//! * 单实例
//! * 开机自启（HKCU Run 键）
//! * 提权（创建 Wintun 网卡需要管理员权限）
//! * 关闭窗口行为（最小化到托盘 / 退出）
//! * Wintun 数据面与 WFP 路由（在 `engine.rs` / `wintun.rs` 里，未改动）

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod lan;
mod commands;
mod config;
mod diag;
mod dto;
mod engine;
mod identity_store;
mod logs;
mod protocol;
mod services;
mod state;
mod update;
mod wintun;

use state::AppState;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};

fn main() {
    // 无界面汇聚模式：设了 VEYRA_LAN_SERVE_PORT 就只跑汇聚进程并退出，
    // 不创建窗口。用于「一张网卡承载所有网络」的后台服务。
    if let Ok(v) = std::env::var("VEYRA_LAN_SERVE_PORT") {
        if let Ok(port) = v.trim().parse::<u16>() {
            let adapter = std::env::var("VEYRA_LAN_ADAPTER")
                .unwrap_or_else(|_| "VeyraLan".to_string());
            let addr = std::env::var("VEYRA_LAN_ADDR").ok();
            if let Err(e) = lan::run(&lan::LanCfg { port, adapter, addr }) {
                eprintln!("[lan] 汇聚进程退出: {e}");
            }
            return;
        }
    }
    let state = Arc::new(AppState::new());

    let mut builder = tauri::Builder::default();

    // 单实例：第二次启动时把已有窗口唤到前台，而不是开第二个进程
    // （两个实例会抢同一张 Wintun 网卡）
    builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.unminimize();
            let _ = w.set_focus();
        }
    }));

    let st_setup = state.clone();
    builder = builder.setup(move |app| {
        setup_tray(app.handle())?;

        // 启动事件桥：引擎快照 + 日志
        bridge::spawn(app.handle().clone(), st_setup.clone());

        // 显示主窗口。窗口在配置里是 visible:false，等 WebView 就绪后再显示，
        // 避免出现白屏闪烁。
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }

        // --autostart：开机自启时不主动弹窗打扰，只留在托盘
        let autostart_arg = std::env::args().any(|a| a == "--autostart");
        if autostart_arg {
            let settings = st_setup.settings_snapshot();
            if settings.minimize_to_tray {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
        }

        crate::logs::record(&format!(
            "Veyra {} 启动（{}）",
            env!("CARGO_PKG_VERSION"),
            if services::is_elevated() {
                "管理员"
            } else {
                "普通权限"
            }
        ));

        Ok(())
    });

    // 关闭窗口：交给命令层/设置决定
    let st_close = state.clone();
    builder = builder.on_window_event(move |window, event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            let action = st_close
                .settings_snapshot()
                .close_action;

            match action {
                config::CloseAction::Tray => {
                    // 拦掉默认关闭，改成隐藏
                    api.prevent_close();
                    let _ = window.hide();
                    crate::logs::record("窗口已最小化到托盘");
                }
                config::CloseAction::Exit => {
                    if let Ok(mut q) = st_close.quitting.lock() {
                        *q = true;
                    }
                    st_close.stop_all(3000);
                    // 不 prevent_close，让窗口正常关闭并退出
                }
            }
        }
    });

    builder
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            // 设置
            commands::get_settings,
            commands::save_settings,
            commands::set_autostart,
            commands::get_autostart,
            // 环境
            commands::is_elevated,
            commands::system_reduced_motion,
            commands::copy_text,
            commands::validate_server,
            commands::get_version,
            // 网络
            commands::list_networks,
            commands::get_snapshots,
            commands::get_snapshot,
            commands::connect,
            commands::disconnect,
            commands::forget_network,
            commands::get_saved_password,
            // 设备
            commands::kick_device,
            commands::unban_device,
            commands::rename_self,
            commands::ping_peer,
            // 服务器
            commands::test_server,
            // 日志
            commands::get_logs,
            commands::read_log_history,
            commands::clear_logs,
            commands::export_logs,
            // 诊断 / 更新
            commands::run_diagnostics,
            commands::reveal_path,
            commands::check_update,
            commands::install_update,
            // 窗口
            commands::close_window,
            commands::quit_app,
            commands::show_main_window,
        ])
        .run(tauri::generate_context!())
        .expect("Veyra 启动失败");
}

/// 建系统托盘。
///
/// 托盘菜单用系统原生菜单：这是 Windows 托盘 API 的限制，无法自绘。
/// 它不属于「主界面」，因此不违反「不使用 Win32 原生控件绘制主要界面」。
fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示主界面", true, None::<&str>)?;
    let diag = MenuItem::with_id(app, "diag", "生成诊断报告", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 Veyra", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;

    let menu = Menu::with_items(app, &[&show, &diag, &sep, &quit])?;

    let mut tb = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip("Veyra — 未连接")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.unminimize();
                    let _ = w.set_focus();
                }
            }
            "diag" => {
                // 托盘菜单触发的诊断：只生成文件并通知前端，不弹原生对话框
                let _ = app.emit("diag://requested", ());
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            "quit" => {
                let st = app.state::<Arc<AppState>>();
                if let Ok(mut q) = st.quitting.lock() {
                    *q = true;
                }
                st.stop_all(3000);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键单击托盘图标：切换主窗口显示
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(w) = app.get_webview_window("main") {
                    let visible = w.is_visible().unwrap_or(false);
                    if visible {
                        let _ = w.hide();
                    } else {
                        let _ = w.show();
                        let _ = w.unminimize();
                        let _ = w.set_focus();
                    }
                }
            }
        });

    if let Some(icon) = app.default_window_icon() {
        tb = tb.icon(icon.clone());
    }

    tb.build(app)?;
    Ok(())
}
