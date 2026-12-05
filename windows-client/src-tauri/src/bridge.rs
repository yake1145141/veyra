//! Rust → 前端的事件桥。
//!
//! 两条数据通道：
//!
//! 1. **网络快照**：引擎把状态放在 `Arc<Mutex<Snapshot>>` 里，这里定时轮询，
//!    只在**内容真正变化**时才 emit。这样既不会让前端一直重渲染，也不会
//!    出现「UI 显示已连接但引擎其实没连上」——前端看到的就是引擎的快照。
//! 2. **日志**：引擎通过 `logs::record` 投递到一个 mpsc 通道，这里批量取出
//!    合并推送，避免每条日志一次 IPC。
//!
//! 轮询间隔的取舍：600ms 足够让状态变化看起来是实时的，又不会让 CPU 空转。

use crate::dto::snapshot_to_dto;
use crate::logs::LogEntry;
use crate::state::AppState;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// 快照轮询间隔。
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(600);
/// 日志批处理上限（一次最多推这么多条，避免刷屏卡死前端）。
const LOG_BATCH_MAX: usize = 200;

pub fn spawn(app: AppHandle, state: Arc<AppState>) {
    spawn_log_pump(app.clone());
    spawn_snapshot_pump(app, state);
}

/// 日志泵：把引擎日志批量推给前端。
fn spawn_log_pump(app: AppHandle) {
    let Some(rx) = crate::logs::take_receiver() else {
        // 已经被取走过一次（例如热重载），不重复启动
        return;
    };

    std::thread::Builder::new()
        .name("veyra-log-pump".into())
        .spawn(move || {
            let mut batch: Vec<LogEntry> = Vec::with_capacity(LOG_BATCH_MAX);
            loop {
                // 先阻塞等第一条，避免空转
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(e) => batch.push(e),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }

                // 再把已经排队的尽量取空
                while batch.len() < LOG_BATCH_MAX {
                    match rx.try_recv() {
                        Ok(e) => batch.push(e),
                        Err(_) => break,
                    }
                }

                if !batch.is_empty() {
                    let _ = app.emit("log://entries", &batch);
                    batch.clear();
                }
            }
        })
        .ok();
}

/// 快照泵：定时轮询所有运行中的引擎，变化时才推。
fn spawn_snapshot_pump(app: AppHandle, state: Arc<AppState>) {
    std::thread::Builder::new()
        .name("veyra-snap-pump".into())
        .spawn(move || {
            // 上一次推送的序列化结果，用来做「真的变了吗」的比较
            let mut last: String = String::new();

            loop {
                std::thread::sleep(SNAPSHOT_INTERVAL);

                // 程序正在退出时停掉轮询
                if state.quitting.lock().map(|q| *q).unwrap_or(false) {
                    break;
                }

                let snaps: Vec<_> = {
                    let Ok(engines) = state.engines.lock() else {
                        continue;
                    };
                    let mut v: Vec<_> = engines
                        .values()
                        .filter_map(|r| {
                            r.engine.snap.lock().ok().map(|s| snapshot_to_dto(&s))
                        })
                        .collect();
                    v.sort_by(|a, b| a.net.cmp(&b.net));
                    v
                };

                // 序列化后比较：字段级 diff 更省，但这里数据量极小（每网络
                // 十几台设备），整串比较既简单又不会漏字段。
                let now = serde_json::to_string(&snaps).unwrap_or_default();
                if now == last {
                    continue;
                }
                last = now;

                let _ = app.emit("net://snapshots", &snaps);
                // 托盘提示跟随真实连接状态：窗口收起来后也能看出是否在线
                update_tray_tooltip(&app, &state);
            }
        })
        .ok();
}

/// 窗口隐藏时把托盘提示更新成「已连接 / 未连接」。
pub fn update_tray_tooltip(app: &AppHandle, state: &AppState) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let connected = state.any_running();
    let tip = if connected {
        "Veyra — 已连接"
    } else {
        "Veyra — 未连接"
    };
    let _ = tray.set_tooltip(Some(tip));
}
