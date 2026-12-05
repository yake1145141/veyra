//! 前后端数据传输对象（DTO）。
//!
//! 为什么不直接给 `engine::Snapshot` 加 `Serialize`：
//! 那个结构是网络层的内部状态，字段会随协议演进；把它直接暴露给前端
//! 会让「改引擎」变成「改前端契约」。这里显式做一层转换，前端只依赖
//! 稳定的 DTO。

use serde::Serialize;

/// 连接阶段。前端据此驱动状态指示器的视觉状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// 未连接
    Idle,
    /// 正在连接（注册中）
    Connecting,
    /// 已连接并拿到虚拟 IP
    Connected,
    /// 正在重连（连上过但掉线）
    Reconnecting,
    /// 连接失败
    Failed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Connecting => "connecting",
            Phase::Connected => "connected",
            Phase::Reconnecting => "reconnecting",
            Phase::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerDto {
    pub id: u32,
    pub device: String,
    pub name: String,
    pub vip: String,
    /// 往返延迟（毫秒）；未测出时为 null，**不要伪造 0**
    pub rtt_ms: Option<f64>,
    /// 是否直连（否则走中继）
    pub direct: bool,
    pub owner: bool,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetSnapshot {
    pub net: String,
    pub phase: String,
    pub running: bool,
    pub my_name: String,
    pub my_device: String,
    /// 虚拟 IP；空字符串表示尚未分配
    pub my_vip: String,
    pub owner: bool,
    pub adapter: String,
    /// 状态说明（来自引擎，例如「正在获取虚拟 IP…」）
    pub note: String,
    /// 错误信息；无错误时为 null
    pub error: Option<String>,
    pub kicked: bool,
    pub banned: Vec<String>,
    pub peers: Vec<PeerDto>,
    /// 在线设备数（不含自己）
    pub peer_count: usize,
    /// 累计发送字节（数据面载荷）
    pub sent_bytes: u64,
    /// 累计接收字节（数据面载荷）
    pub recv_bytes: u64,
    /// 观测到的服务端指纹（TOFU 学到或与固定值一致时有值）
    pub server_fp: Option<String>,
    /// 本网络是否启用了前向保密（服务端支持且用户未关闭）
    pub fs_enabled: bool,
    /// 已完成前向保密会话的对端数。>0 才说明数据面真的在用会话密钥。
    pub fs_peers: usize,
}

/// 由引擎快照计算连接阶段。
///
/// 规则必须与真实网络状态一致——这是「不允许 UI 显示已连接但实际没连」
/// 的落点：只有 `my_vip` 非空且没有错误时才算 Connected。
pub fn phase_of(snap: &crate::engine::Snapshot) -> Phase {
    if snap.err.is_some() {
        return Phase::Failed;
    }
    if !snap.running {
        return Phase::Idle;
    }
    if !snap.my_vip.is_empty() {
        return Phase::Connected;
    }
    if snap.banned.iter().any(|b| b == &snap.my_device) {
        return Phase::Failed;
    }
    // 已经有过对端但当前没有 VIP => 曾经连上过，正在重连
    if !snap.peers.is_empty() {
        return Phase::Reconnecting;
    }
    Phase::Connecting
}

/// 是否被房主移出网络。
///
/// 引擎没有单独的 `kicked` 字段，而是把原因写在 `err` 里（旧客户端也是
/// 靠 `err.contains("移出")` 判断）。这里集中一处判断，前端不再猜字符串。
pub fn is_kicked(snap: &crate::engine::Snapshot) -> bool {
    snap.err
        .as_deref()
        .map(|e| e.contains("移出") || e.contains("踢出"))
        .unwrap_or(false)
}

pub fn snapshot_to_dto(snap: &crate::engine::Snapshot) -> NetSnapshot {
    let phase = phase_of(snap);
    let peers: Vec<PeerDto> = snap
        .peers
        .iter()
        .map(|p| PeerDto {
            id: p.id,
            device: p.device.clone(),
            name: p.name.clone(),
            vip: p.vip.clone(),
            // 引擎里 rtt_ms 为 0 表示「还没测出来」，不是「0 毫秒」
            rtt_ms: if p.rtt_ms > 0.0 { Some(p.rtt_ms) } else { None },
            direct: p.direct,
            owner: p.owner,
            online: true,
        })
        .collect();

    NetSnapshot {
        net: snap.net.clone(),
        phase: phase.as_str().to_string(),
        running: snap.running,
        my_name: snap.my_name.clone(),
        my_device: snap.my_device.clone(),
        my_vip: snap.my_vip.clone(),
        owner: snap.owner,
        adapter: snap.adapter_name.clone(),
        note: snap.note.clone(),
        error: snap.err.clone(),
        kicked: is_kicked(snap),
        banned: snap.banned.clone(),
        peer_count: peers.len(),
        peers,
        sent_bytes: snap
            .sent_bytes
            .load(std::sync::atomic::Ordering::Relaxed),
        recv_bytes: snap
            .recv_bytes
            .load(std::sync::atomic::Ordering::Relaxed),
        server_fp: snap.server_fp.clone(),
        fs_enabled: snap.fs_enabled,
        fs_peers: snap.fs_peers,
    }
}

/// 服务器连通性测试结果。
#[derive(Debug, Clone, Serialize)]
pub struct ServerTestResult {
    pub addr: String,
    /// TCP 是否可连（UDP 无法用这种方式测，前端应提示「仅代表 TCP 回退通道」）
    pub tcp_ok: bool,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

/// 版本信息。
#[derive(Debug, Clone, Serialize)]
pub struct VersionInfo {
    pub version: String,
    pub arch: String,
    pub protocol: u16,
    pub kdf_version: u16,
    pub fs_version: u16,
}

/// 连接请求的结果。
#[derive(Debug, Clone, Serialize)]
pub struct ConnectResult {
    pub ok: bool,
    /// 需要提权且已发起提权重启
    pub needs_elevation: bool,
    pub message: String,
}
