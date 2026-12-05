//! 应用全局状态。
//!
//! 设计要点：
//! * `engines` 用 `HashMap<网络名, Arc<Engine>>`——旧 UI 支持同时加入多个网络，
//!   这一点必须保留（用户可能同时连「家里」和「公司」两个网）。
//! * 所有可写状态都包在 `Mutex` 里，命令层加锁时间极短（只改内存，不做 IO）。
//! * 网络引擎本身跑在自己的线程里，UI 永远不会阻塞它。

use crate::config::Settings;
use crate::engine::Engine;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 一个正在运行（或刚启动）的网络实例。
pub struct RunningNet {
    pub engine: Arc<Engine>,
    /// 该实例实际绑定的本地 UDP 端口（用于检测端口冲突）
    pub port: u16,
    /// 该实例使用的虚拟网卡名
    pub adapter: String,
}

impl RunningNet {
    /// 当前该实例是否仍在运行（读引擎快照）。
    pub fn is_running(&self) -> bool {
        self.engine
            .snap
            .lock()
            .map(|s| s.running)
            .unwrap_or(false)
    }
}


pub struct AppState {
    pub settings: Mutex<Settings>,
    pub engines: Mutex<HashMap<String, RunningNet>>,
    /// 是否真的退出（区分「关窗到托盘」与「退出程序」）
    pub quitting: Mutex<bool>,
}

impl AppState {
    pub fn new() -> Self {
        let mut settings = Settings::load();
        settings.normalize();
        // 首次启动就把配置落盘，保证用户看到的就是真实持久化后的值
        let _ = settings.save();

        Self {
            settings: Mutex::new(settings),
            engines: Mutex::new(HashMap::new()),
            quitting: Mutex::new(false),
        }
    }

    /// 读设置（克隆一份，避免把锁带出作用域）。
    pub fn settings_snapshot(&self) -> Settings {
        self.settings
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// 修改设置并立刻落盘。
    pub fn update_settings<F>(&self, f: F) -> Result<Settings, String>
    where
        F: FnOnce(&mut Settings),
    {
        let mut g = self.settings.lock().map_err(|_| "设置锁被污染")?;
        f(&mut g);
        g.normalize();
        g.save().map_err(|e| format!("保存配置失败: {e}"))?;
        Ok(g.clone())
    }

    /// 当前是否有任何网络在运行。
    pub fn any_running(&self) -> bool {
        self.engines
            .lock()
            .map(|g| {
                g.values().any(|r| {
                    r.engine
                        .snap
                        .lock()
                        .map(|s| s.running)
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }

    /// 等待所有引擎停止（退出时用），最多等 `timeout_ms`。
    pub fn stop_all(&self, timeout_ms: u64) {
        let engines: Vec<Arc<Engine>> = self
            .engines
            .lock()
            .map(|g| g.values().map(|r| r.engine.clone()).collect())
            .unwrap_or_default();

        for e in &engines {
            e.stop();
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            let still = engines.iter().any(|e| {
                e.snap
                    .lock()
                    .map(|s| s.running)
                    .unwrap_or(false)
            });
            if !still {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        if let Ok(mut g) = self.engines.lock() {
            g.clear();
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.engines.lock().map(|g| g.len()).unwrap_or(0);
        write!(f, "AppState(engines={n})")
    }
}
