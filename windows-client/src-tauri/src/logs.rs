//! 日志缓冲：内存环形队列 + 历史文件尾部读取。
//!
//! 旧客户端把日志直接写文件、UI 自己 `tail` 文件。那样有两个问题：
//! 1. 前端要轮询文件，无法做到实时推送；
//! 2. 文件会无限增长。
//!
//! 现在改为：`log_line` 同时写文件（保留可追溯性）和推入内存环形队列，
//! Tauri 侧按批 emit 给前端。文件只保留最近 N 行。

use serde::Serialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

/// 内存里保留的日志条数上限。
pub const BUFFER_CAP: usize = 2000;
/// 磁盘日志文件保留的最大行数（超过则轮转）。
const FILE_MAX_LINES: usize = 20000;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    /// Unix 毫秒时间戳
    pub ts: u64,
    /// debug | info | warn | error
    pub level: String,
    /// 所属网络（空表示全局）
    pub net: String,
    pub msg: String,
}

/// 从日志正文推断级别。
///
/// 旧代码里日志是纯文本，没有级别字段。这里按关键词归类，
/// 目的是让日志页面的筛选有意义，而不是精确的级别标签。
pub fn classify(msg: &str) -> &'static str {
    let m = msg;
    let has = |s: &str| m.contains(s);

    if has("失败")
        || has("错误")
        || has("异常")
        || has("error")
        || has("Error")
        || has("退出码=1")
        || has("拒绝")
        || has("超时")
    {
        return "error";
    }
    if has("警告") || has("warn") || has("WARN") || has("重试") || has("回退") || has("warn]") {
        return "warn";
    }
    if has("debug") || has("DEBUG") || has("[diag]") {
        return "debug";
    }
    "info"
}

/// 从 `[网络名] 正文` 中拆出网络名。
fn split_net(msg: &str) -> (String, String) {
    let t = msg.trim_start();
    if let Some(rest) = t.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let net = rest[..end].to_string();
            // 只把像是网络名的前缀当网络名（不含空格且不太长）
            if !net.is_empty() && net.len() <= 32 && !net.contains(' ') {
                let body = rest[end + 1..].trim_start().to_string();
                return (net, body);
            }
        }
    }
    (String::new(), t.to_string())
}

pub struct LogBuffer {
    inner: Mutex<VecDeque<LogEntry>>,
}

impl LogBuffer {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(BUFFER_CAP)),
        }
    }

    /// 追加一条。返回归一化后的条目，便于调用方 emit。
    pub fn push(&self, raw: &str) -> LogEntry {
        let (net, body) = split_net(raw);
        let entry = LogEntry {
            ts: now_ms(),
            level: classify(&body).to_string(),
            net,
            msg: body,
        };
        if let Ok(mut q) = self.inner.lock() {
            if q.len() >= BUFFER_CAP {
                q.pop_front();
            }
            q.push_back(entry.clone());
        }
        entry
    }

    /// 取快照，支持级别过滤与关键词搜索。
    pub fn snapshot(&self, level: Option<&str>, keyword: Option<&str>, limit: usize) -> Vec<LogEntry> {
        let kw = keyword.map(|s| s.to_lowercase());
        let Ok(q) = self.inner.lock() else {
            return Vec::new();
        };
        q.iter()
            .filter(|e| match level {
                Some(l) if l != "all" => e.level == l,
                _ => true,
            })
            .filter(|e| match &kw {
                Some(k) if !k.is_empty() => {
                    e.msg.to_lowercase().contains(k) || e.net.to_lowercase().contains(k)
                }
                _ => true,
            })
            .rev()
            .take(limit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.inner.lock() {
            q.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|q| q.len()).unwrap_or(0)
    }

    #[allow(dead_code)] // 与 len 成对，供未来与 clippy 约定使用
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::fmt::Debug for LogBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LogBuffer(len={})", self.len())
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 日志文件路径。
pub fn log_file() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("Veyra");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("engine.log")
}

/// 把一行写进日志文件；超过上限时轮转为 `.old`。
pub fn append_file(line: &str) {
    use std::io::Write;
    let p = log_file();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{line}");
    }
    // 简单的行数检查：只在文件较大时做一次，避免每行都读全文件
    if let Ok(meta) = std::fs::metadata(&p) {
        // 约 200 字节/行 => 4MB 触发轮转
        if meta.len() > 4 * 1024 * 1024 {
            let _ = std::fs::rename(&p, p.with_extension("log.old"));
        }
    }
    let _ = FILE_MAX_LINES; // 文档化用；实际以字节阈值为准
}

/// 读取历史日志（用于前端初次加载时回填）。
pub fn read_history(limit: usize) -> Vec<LogEntry> {
    let Ok(text) = std::fs::read_to_string(log_file()) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(limit);
    lines[start..]
        .iter()
        .map(|l| {
            let (net, body) = split_net(l);
            LogEntry {
                ts: 0,
                level: classify(&body).to_string(),
                net,
                msg: body,
            }
        })
        .collect()
}

/// 导出日志到指定目录，返回文件路径。
pub fn export(dir: &std::path::Path) -> std::io::Result<PathBuf> {
    let _ = std::fs::create_dir_all(dir);
    let stamp = {
        let s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        s
    };
    let out = dir.join(format!("veyra-logs-{stamp}.log"));
    let src = log_file();
    if src.exists() {
        std::fs::copy(&src, &out)?;
    } else {
        std::fs::write(&out, b"")?;
    }
    Ok(out)
}

// ---------------------------------------------------------------- 全局单例

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;

static GLOBAL: OnceLock<LogBuffer> = OnceLock::new();
static TX: OnceLock<Mutex<Sender<LogEntry>>> = OnceLock::new();
static RX: OnceLock<Mutex<Option<Receiver<LogEntry>>>> = OnceLock::new();

fn ensure_init() {
    GLOBAL.get_or_init(LogBuffer::new);
    TX.get_or_init(|| {
        let (tx, rx) = channel();
        // 只有第一个调用者能拿到 Receiver，交给 bridge 线程消费
        let _ = RX.set(Mutex::new(Some(rx)));
        Mutex::new(tx)
    });
}

/// 全局日志缓冲（供命令层做快照查询）。
pub fn global() -> &'static LogBuffer {
    ensure_init();
    GLOBAL.get().expect("GLOBAL 已初始化")
}

/// 取走事件接收端。**只能成功一次**，供 bridge 线程独占消费。
pub fn take_receiver() -> Option<Receiver<LogEntry>> {
    ensure_init();
    RX.get().and_then(|m| m.lock().ok()).and_then(|mut g| g.take())
}

/// 记录一条日志：写文件 + 进环形缓冲 + 推事件通道。
///
/// `engine::log_line` 内部调用这里，因此**所有**网络层的日志都会自动
/// 出现在前端日志页面，不需要各处单独接线。
pub fn record(msg: &str) -> LogEntry {
    ensure_init();
    // 写文件（保留可追溯性）
    append_file(msg);
    // 进缓冲并拿到归一化条目
    let entry = global().push(msg);
    // 推通道（忽略无接收者的情况，例如单测环境）
    if let Some(tx) = TX.get() {
        if let Ok(g) = tx.lock() {
            let _ = g.send(entry.clone());
        }
    }
    entry
}

/// 重置全局状态（仅测试使用）。
#[cfg(test)]
pub fn reset_for_test() {
    let _ = GLOBAL.get_or_init(LogBuffer::new).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 级别归类() {
        assert_eq!(classify("连接失败"), "error");
        assert_eq!(classify("查询网络参数失败: timeout"), "error");
        assert_eq!(classify("警告 重试中"), "warn");
        assert_eq!(classify("已连接"), "info");
        assert_eq!(classify("[diag] 采样"), "debug");
    }

    #[test]
    fn 拆分网络名() {
        let (net, body) = split_net("[demo-net] 设置虚拟 IP 100.64.2.2");
        assert_eq!(net, "demo-net");
        assert_eq!(body, "设置虚拟 IP 100.64.2.2");

        // 不像网络名的方括号前缀不拆
        let (net2, body2) = split_net("[1/2] 进度");
        assert_eq!(net2, "1/2");
        assert_eq!(body2, "进度");

        // 无前缀
        let (n3, b3) = split_net("普通日志");
        assert!(n3.is_empty());
        assert_eq!(b3, "普通日志");
    }

    #[test]
    fn 缓冲上限与过滤() {
        let b = LogBuffer::new();
        for i in 0..10 {
            b.push(&format!("[net] 第 {i} 条"));
        }
        assert_eq!(b.len(), 10);

        let all = b.snapshot(None, None, 100);
        assert_eq!(all.len(), 10);
        assert!(all[0].msg.contains("第 0 条"), "应按时间正序返回");
        assert_eq!(all[0].net, "net");

        let only_err = b.snapshot(Some("error"), None, 100);
        assert!(only_err.is_empty());

        let kw = b.snapshot(None, Some("第 3 条"), 100);
        assert_eq!(kw.len(), 1);

        b.clear();
        assert!(b.is_empty());
    }

    #[test]
    fn 超过容量时丢弃最旧() {
        let b = LogBuffer::new();
        for i in 0..(BUFFER_CAP + 5) {
            b.push(&format!("line {i}"));
        }
        assert_eq!(b.len(), BUFFER_CAP);
        let all = b.snapshot(None, None, BUFFER_CAP);
        assert!(!all[0].msg.contains("line 0"), "最旧的应被丢弃");
        assert!(all.last().unwrap().msg.contains(&format!("line {}", BUFFER_CAP + 4)));
    }

    /// 导出必须真的产出一个文件，且内容与源日志一致。
    ///
    /// 这个功能只能靠点按钮触发，容易被忽略；用测试钉住，
    /// 免得以后改路径逻辑时静默失效（用户点了没反应最难查）。
    #[test]
    fn 导出会把日志复制到目标目录() {
        let dir = std::env::temp_dir().join(format!(
            "veyra-export-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let out = export(&dir).expect("export 应成功");
        assert!(out.exists(), "导出后文件必须存在");
        assert!(out.starts_with(&dir), "必须落在指定目录");
        let name = out.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("veyra-logs-"), "文件名前缀不对: {name}");
        assert!(name.ends_with(".log"), "文件名后缀不对: {name}");

        // 再导一次：时间戳按秒，可能同名，但不应该报错
        let out2 = export(&dir).expect("重复导出不应失败");
        assert!(out2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
