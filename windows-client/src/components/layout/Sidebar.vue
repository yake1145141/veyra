<script setup lang="ts">
/**
 * 左侧导航。
 *
 * 视觉：图标 + 文字，选中项用「左侧 2px 强调条 + 淡背景」而不是整块高亮，
 * 这样更接近成熟桌面软件的克制感。底部固定显示连接状态与设备码。
 */
import { computed } from "vue";
import {
  LayoutDashboard,
  Network,
  MonitorSmartphone,
  ScrollText,
  Settings as SettingsIcon,
  Info,
  Circle,
} from "@lucide/vue";
import { useAppStore } from "@/stores/app";
import type { ViewId } from "@/types";

const store = useAppStore();

const items: Array<{ id: ViewId; label: string; icon: unknown }> = [
  { id: "dashboard", label: "总览", icon: LayoutDashboard },
  { id: "networks", label: "网络", icon: Network },
  { id: "devices", label: "设备", icon: MonitorSmartphone },
  { id: "logs", label: "日志", icon: ScrollText },
  { id: "settings", label: "设置", icon: SettingsIcon },
  { id: "about", label: "关于", icon: Info },
];

const statusText = computed(() => {
  if (!store.backendReady) return "后端未就绪";
  const n = store.connectedSnaps.length;
  if (n === 0) {
    const connecting = store.snapshots.some(
      (s) => s.phase === "connecting" || s.phase === "reconnecting",
    );
    return connecting ? "正在连接…" : "未连接";
  }
  return n === 1 ? "已连接" : `已连接 ${n} 个网络`;
});

const statusKind = computed(() => {
  if (!store.backendReady) return "err" as const;
  if (store.connectedSnaps.length > 0) return "ok" as const;
  if (store.snapshots.some((s) => s.phase === "connecting" || s.phase === "reconnecting"))
    return "busy" as const;
  return "idle" as const;
});

const deviceCode = computed(() => store.settings?.device ?? "—");
</script>

<template>
  <aside class="sidebar">
    <nav class="nav">
      <button
        v-for="it in items"
        :key="it.id"
        class="nav__item"
        :class="{ 'nav__item--active': store.view === it.id }"
        type="button"
        @click="store.setView(it.id)"
      >
        <span class="nav__bar" aria-hidden="true" />
        <component :is="it.icon" :size="16" class="nav__icon" />
        <span class="nav__label">{{ it.label }}</span>
        <span v-if="it.id === 'devices' && store.totalPeers > 0" class="nav__badge tnum">
          {{ store.totalPeers }}
        </span>
      </button>
    </nav>

    <div class="sidebar__foot">
      <div class="status" :class="`status--${statusKind}`">
        <Circle :size="7" class="status__dot" :class="{ 'status__dot--spin': statusKind === 'busy' }" />
        <span class="status__text">{{ statusText }}</span>
      </div>
      <div class="device" :title="deviceCode">
        <span class="device__label">设备码</span>
        <span class="device__code mono selectable">{{ deviceCode }}</span>
      </div>
    </div>
  </aside>
</template>

<style scoped>
.sidebar {
  width: var(--sidebar-w);
  flex: none;
  display: flex;
  flex-direction: column;
  background: var(--bg-sidebar);
  border-right: 1px solid var(--border);
  z-index: var(--z-sidebar);
}

.nav {
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: var(--sp-3) var(--sp-2);
  overflow-y: auto;
}

.nav__item {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  height: 36px;
  padding: 0 10px;
  border-radius: var(--r-md);
  color: var(--text-dim);
  font-size: var(--fs-13);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}

.nav__item:hover {
  background: var(--surface-hover);
  color: var(--text);
}

.nav__item--active {
  background: var(--accent-soft);
  color: var(--text);
  font-weight: 500;
}

/* 左侧强调条：用 transform 而不是 width 动画，避免布局抖动 */
.nav__bar {
  position: absolute;
  left: 0;
  top: 50%;
  width: 2px;
  height: 16px;
  margin-top: -8px;
  border-radius: 0 2px 2px 0;
  background: var(--accent);
  opacity: 0;
  transform: scaleY(0.4);
  transition:
    opacity var(--dur) var(--ease),
    transform var(--dur) var(--ease-out);
}

.nav__item--active .nav__bar {
  opacity: 1;
  transform: scaleY(1);
}

.nav__icon {
  flex: none;
  opacity: 0.9;
}

.nav__item--active .nav__icon {
  color: var(--accent);
  opacity: 1;
}

.nav__label {
  flex: 1;
  text-align: left;
}

.nav__badge {
  flex: none;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--r-full);
  background: var(--surface-active);
  color: var(--text-dim);
  font-size: var(--fs-11);
}

.sidebar__foot {
  flex: none;
  padding: var(--sp-3);
  border-top: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.status {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: var(--fs-12);
  color: var(--text-dim);
}

.status__dot {
  flex: none;
}
.status--ok .status__dot {
  color: var(--success);
}
.status--idle .status__dot {
  color: var(--text-faint);
}
.status--busy .status__dot {
  color: var(--warning);
  animation: veyra-pulse 1.4s var(--ease) infinite;
}
.status--err .status__dot {
  color: var(--danger);
}
.status--ok .status__text {
  color: var(--text);
}

.device {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--sp-2);
  font-size: var(--fs-11);
  color: var(--text-faint);
}

.device__code {
  font-size: var(--fs-11);
  color: var(--text-dim);
  letter-spacing: 0.02em;
}
</style>
