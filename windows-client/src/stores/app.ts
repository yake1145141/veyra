/**
 * 全局状态。用 Pinia 是因为设置页与总览页需要共享同一份后端状态，
 * 而且这层还负责「把后端事件合并进 UI」的唯一入口。
 */
import { defineStore } from "pinia";
import { computed, ref, shallowRef } from "vue";
import type {
  LogEntry,
  NetSnapshot,
  SavedNetView,
  Settings,
  ViewId,
} from "@/types";
import * as api from "@/services/bridge";

export const useAppStore = defineStore("app", () => {
  // ---------------- 静态/环境状态 ----------------
  const settings = ref<Settings | null>(null);
  const version = ref<{ version: string; arch: string; protocol: number; kdf_version: number; fs_version: number } | null>(null);
  const elevated = ref(false);
  const reducedMotionOS = ref(false);
  const backendReady = ref(false);
  /** 后端不可用时的说明，界面上必须显示出来，不能假装正常 */
  const backendError = ref<string | null>(null);
  /** 是否已有保存的网络密码（用于表单提示，不含明文） */
  const hasSavedPassword = ref(false);

  // ---------------- 运行态 ----------------
  const snapshots = shallowRef<NetSnapshot[]>([]);
  const savedNets = ref<SavedNetView[]>([]);
  const logs = shallowRef<LogEntry[]>([]);
  /** 日志被暂停滚动时仍然累积，但界面不跟随 */
  const logsPaused = ref(false);

  // ---------------- UI 状态 ----------------
  const view = ref<ViewId>("dashboard");
  const toasts = ref<Array<{ id: number; kind: "ok" | "err" | "info"; text: string }>>([]);
  let toastSeq = 0;

  // ---------------- 派生 ----------------
  const connectedSnaps = computed(() =>
    snapshots.value.filter((s) => s.phase === "connected"),
  );

  const primarySnapshot = computed<NetSnapshot | null>(() => {
    if (snapshots.value.length === 0) return null;
    // 优先展示已连接的那个，否则展示第一个
    return (
      snapshots.value.find((s) => s.phase === "connected") ??
      snapshots.value[0]
    );
  });

  const anyConnected = computed(() => connectedSnaps.value.length > 0);

  /** 所有网络里在线设备总数（去重前，按网络合计） */
  const totalPeers = computed(() =>
    snapshots.value.reduce((n, s) => n + s.peer_count, 0),
  );

  /** 是否启用动画：用户开关 && 系统没要求减少动效 */
  const animationsOn = computed(
    () => (settings.value?.animations ?? true) && !reducedMotionOS.value,
  );

  // ---------------- 动作 ----------------

  function toast(kind: "ok" | "err" | "info", text: string) {
    const id = ++toastSeq;
    toasts.value = [...toasts.value, { id, kind, text }];
    // 错误停留更久，方便读完
    const ttl = kind === "err" ? 6000 : 3200;
    window.setTimeout(() => {
      toasts.value = toasts.value.filter((t) => t.id !== id);
    }, ttl);
  }

  function dismissToast(id: number) {
    toasts.value = toasts.value.filter((t) => t.id !== id);
  }

  /** 把 Rust 的 Err(String) 统一转成 toast，避免每处都写 try/catch 的提示 */
  async function guard<T>(
    fn: () => Promise<T>,
    okText?: string,
  ): Promise<T | null> {
    try {
      const r = await fn();
      if (okText) toast("ok", okText);
      return r;
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      toast("err", msg);
      return null;
    }
  }

  async function bootstrap() {
    try {
      const [s, v, el, rm] = await Promise.all([
        api.getSettings(),
        api.getVersion(),
        api.isElevated(),
        api.systemReducedMotion(),
      ]);
      settings.value = s;
      version.value = v;
      elevated.value = el;
      reducedMotionOS.value = rm;
      backendReady.value = true;
      backendError.value = null;
      await refreshNetworks();
    } catch (e) {
      backendReady.value = false;
      backendError.value =
        e instanceof Error ? e.message : "无法连接后端服务";
    }
  }

  async function refreshNetworks() {
    try {
      savedNets.value = await api.listNetworks();
      hasSavedPassword.value = savedNets.value.some((n) => n.has_password);
    } catch {
      /* 后端暂不可用时静默，界面会显示 backendError */
    }
  }

  async function reloadSettings() {
    const s = await api.getSettings();
    settings.value = s;
    return s;
  }

  function setSnapshots(next: NetSnapshot[]) {
    snapshots.value = next;
  }

  function appendLogs(entries: LogEntry[]) {
    // 环形上限，避免长时间运行后内存增长
    const merged = [...logs.value, ...entries];
    logs.value = merged.length > 3000 ? merged.slice(merged.length - 3000) : merged;
  }

  function setLogs(entries: LogEntry[]) {
    logs.value = entries;
  }

  function clearLogsLocal() {
    logs.value = [];
  }

  function setView(v: ViewId) {
    view.value = v;
  }

  return {
    // 状态
    settings,
    version,
    elevated,
    reducedMotionOS,
    backendReady,
    backendError,
    hasSavedPassword,
    snapshots,
    savedNets,
    logs,
    logsPaused,
    view,
    toasts,
    // 派生
    connectedSnaps,
    primarySnapshot,
    anyConnected,
    totalPeers,
    animationsOn,
    // 动作
    toast,
    dismissToast,
    guard,
    bootstrap,
    refreshNetworks,
    reloadSettings,
    setSnapshots,
    appendLogs,
    setLogs,
    clearLogsLocal,
    setView,
  };
});
