/// 与 Rust 侧 `dto.rs` / `config.rs` 一一对应的类型。
///
/// 改这里之前先改 Rust 侧——类型是契约，不是装饰。

export type Phase =
  | "idle"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "failed";

export interface PeerDto {
  id: number;
  device: string;
  name: string;
  vip: string;
  /** 未测出时为 null —— 不要显示成 0 ms */
  rtt_ms: number | null;
  direct: boolean;
  owner: boolean;
  online: boolean;
}

export interface NetSnapshot {
  net: string;
  phase: Phase;
  running: boolean;
  my_name: string;
  my_device: string;
  my_vip: string;
  owner: boolean;
  adapter: string;
  note: string;
  error: string | null;
  kicked: boolean;
  banned: string[];
  peers: PeerDto[];
  peer_count: number;
  /** 累计发送字节（数据面载荷），由引擎原子计数 */
  sent_bytes: number;
  /** 累计接收字节 */
  recv_bytes: number;
}

export interface SavedNetView {
  net: string;
  has_password: boolean;
  adapter: string;
  port: number;
  running: boolean;
}

export interface SavedNet {
  net: string;
  pass: string;
  adapter?: string | null;
  port?: number | null;
}

export type CloseAction = "tray" | "exit";

export interface Settings {
  device: string;
  name: string;
  nets: SavedNet[];
  autostart: boolean;
  minimize_to_tray: boolean;
  close_action: CloseAction;
  auto_connect: boolean;
  animations: boolean;
  server: string;
  backup_servers: string[];
  udp_port: number;
  tcp_fallback: boolean;
  theme: "system" | "light" | "dark";
  auto_check_update: boolean;
}

export interface ConnectResult {
  ok: boolean;
  needs_elevation: boolean;
  message: string;
}

export interface ServerTestResult {
  addr: string;
  tcp_ok: boolean;
  latency_ms: number | null;
  error: string | null;
}

export type LogLevel = "debug" | "info" | "warn" | "error";

export interface LogEntry {
  ts: number;
  level: LogLevel;
  net: string;
  msg: string;
}

export interface LogPage {
  entries: LogEntry[];
  total: number;
}

export interface VersionInfo {
  version: string;
  arch: string;
  protocol: number;
  kdf_version: number;
  fs_version: number;
}

export interface UpdateInfo {
  current: string;
  latest: string;
  available: boolean;
  notes: string;
  url: string | null;
  size: number | null;
  sha256: string | null;
  update_disabled: boolean;
}

/// 左侧导航的页面标识
export type ViewId =
  | "dashboard"
  | "networks"
  | "devices"
  | "logs"
  | "settings"
  | "about";
