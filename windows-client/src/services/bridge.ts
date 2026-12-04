/**
 * 与 Rust 后端的唯一通信层。
 *
 * 所有 `invoke` 都集中在这里，好处是：
 * 1. 前端其它地方不出现魔法字符串，改命令名只改一处；
 * 2. 统一把 Rust 的 `Err(String)` 变成可展示的中文提示；
 * 3. 统一处理「后端还没起来」的情况（开发时热重载会发生）。
 */
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ConnectResult,
  LogEntry,
  LogPage,
  NetSnapshot,
  SavedNetView,
  ServerTestResult,
  Settings,
  UpdateInfo,
  VersionInfo,
} from "@/types";

/** 后端不可用时的兜底错误，避免抛一个看不懂的英文异常。 */
class BackendError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "BackendError";
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await tauriInvoke<T>(cmd, args);
  } catch (e) {
    if (typeof e === "string") throw new BackendError(e);
    if (e instanceof Error) throw new BackendError(e.message);
    throw new BackendError("后端调用失败：未知错误");
  }
}

// ---------------------------------------------------------------- 设置

export const getSettings = () => call<Settings>("get_settings");
export const saveSettings = (settings: Settings) =>
  call<Settings>("save_settings", { settings });
export const setAutostart = (enabled: boolean) =>
  call<boolean>("set_autostart", { enabled });
export const getAutostart = () => call<boolean>("get_autostart");

// ---------------------------------------------------------------- 环境

export const isElevated = () => call<boolean>("is_elevated");
export const systemReducedMotion = () => call<boolean>("system_reduced_motion");
export const copyText = (text: string) => call<boolean>("copy_text", { text });
export const validateServer = (addr: string) =>
  call<boolean>("validate_server", { addr });
export const getVersion = () => call<VersionInfo>("get_version");

// ---------------------------------------------------------------- 网络

export const listNetworks = () => call<SavedNetView[]>("list_networks");
export const getSnapshots = () => call<NetSnapshot[]>("get_snapshots");
export const getSnapshot = (net: string) =>
  call<NetSnapshot | null>("get_snapshot", { net });
export const connect = (net: string, password: string, server?: string) =>
  call<ConnectResult>("connect", { net, password, server: server ?? null });
export const disconnect = (net: string) => call<void>("disconnect", { net });
export const forgetNetwork = (net: string) =>
  call<Settings>("forget_network", { net });
export const getSavedPassword = (net: string) =>
  call<string | null>("get_saved_password", { net });

// ---------------------------------------------------------------- 设备

export const kickDevice = (net: string, device: string) =>
  call<void>("kick_device", { net, device });
export const unbanDevice = (net: string, device: string) =>
  call<void>("unban_device", { net, device });
export const renameSelf = (net: string, name: string) =>
  call<void>("rename_self", { net, name });
export const pingPeer = (net: string, id: number) =>
  call<void>("ping_peer", { net, id });

// ---------------------------------------------------------------- 服务器

export const testServer = (addr: string) =>
  call<ServerTestResult>("test_server", { addr });

// ---------------------------------------------------------------- 日志

export const getLogs = (level?: string, keyword?: string, limit?: number) =>
  call<LogPage>("get_logs", {
    level: level ?? null,
    keyword: keyword ?? null,
    limit: limit ?? 1000,
  });
export const readLogHistory = (limit?: number) =>
  call<LogEntry[]>("read_log_history", { limit: limit ?? 500 });
export const clearLogs = () => call<void>("clear_logs");
export const exportLogs = () => call<string>("export_logs");

// ---------------------------------------------------------------- 诊断 / 更新

export const runDiagnostics = () => call<string>("run_diagnostics");
export const revealPath = (path: string) => call<void>("reveal_path", { path });
export const checkUpdate = () => call<UpdateInfo>("check_update");
export const installUpdate = (info: UpdateInfo) =>
  call<string>("install_update", { info });

// ---------------------------------------------------------------- 窗口

export const closeWindow = () => call<void>("close_window");
export const quitApp = () => call<void>("quit_app");
export const showMainWindow = () => call<void>("show_main_window");

// ---------------------------------------------------------------- 事件

/** 引擎快照变化（约 600ms 一次，内容变化时才推） */
export const onSnapshots = (cb: (snaps: NetSnapshot[]) => void): Promise<UnlistenFn> =>
  listen<NetSnapshot[]>("net://snapshots", (e) => cb(e.payload));

/** 日志批量推送 */
export const onLogEntries = (cb: (entries: LogEntry[]) => void): Promise<UnlistenFn> =>
  listen<LogEntry[]>("log://entries", (e) => cb(e.payload));

/** 网络列表变化（连接/断开/忘记） */
export const onNetChanged = (cb: () => void): Promise<UnlistenFn> =>
  listen("net://changed", () => cb());

/** 设置被保存 */
export const onSettingsChanged = (cb: () => void): Promise<UnlistenFn> =>
  listen("settings://changed", () => cb());

/** 托盘菜单请求生成诊断 */
export const onDiagRequested = (cb: () => void): Promise<UnlistenFn> =>
  listen("diag://requested", () => cb());

export { BackendError };
