<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, watch } from "vue";
import { Loader2, PlugZap } from "@lucide/vue";

import TitleBar from "@/components/layout/TitleBar.vue";
import Sidebar from "@/components/layout/Sidebar.vue";
import AppToasts from "@/components/ui/AppToasts.vue";
import AppButton from "@/components/ui/AppButton.vue";

import DashboardView from "@/views/DashboardView.vue";
import NetworksView from "@/views/NetworksView.vue";
import DevicesView from "@/views/DevicesView.vue";
import LogsView from "@/views/LogsView.vue";
import SettingsView from "@/views/SettingsView.vue";
import AboutView from "@/views/AboutView.vue";

import { useAppStore } from "@/stores/app";
import { applyTheme, applyReducedMotion } from "@/composables/useTheme";
import * as api from "@/services/bridge";

const store = useAppStore();

const views = {
  dashboard: DashboardView,
  networks: NetworksView,
  devices: DevicesView,
  logs: LogsView,
  settings: SettingsView,
  about: AboutView,
} as const;

const currentView = computed(() => views[store.view] ?? DashboardView);

let unlisteners: Array<() => void> = [];

onMounted(async () => {
  await store.bootstrap();

  // 主题：先按设置应用一次，之后设置变化再跟随
  applyTheme(store.settings?.theme ?? "system");
  applyReducedMotion(store.reducedMotionOS);
  document.documentElement.dataset.reducedMotion = String(
    !store.animationsOn,
  );

  // 订阅后端事件
  const subs = await Promise.all([
    api.onSnapshots((snaps) => store.setSnapshots(snaps)),
    api.onLogEntries((entries) => store.appendLogs(entries)),
    api.onNetChanged(() => void store.refreshNetworks()),
    api.onSettingsChanged(async () => {
      await store.reloadSettings();
      applyTheme(store.settings?.theme ?? "system");
    }),
    api.onDiagRequested(async () => {
      store.setView("settings");
      const p = await store.guard(() => api.runDiagnostics());
      if (p) {
        store.toast("ok", `诊断报告已生成：${p}`);
        api.revealPath(p).catch(() => {});
      }
    }),
  ]);
  unlisteners = subs;

  // 首屏补一次历史日志，之后的增量靠事件
  const hist = await store.guard(() => api.readLogHistory(400));
  if (hist) store.setLogs(hist);
});

onBeforeUnmount(() => {
  unlisteners.forEach((fn) => fn());
  unlisteners = [];
});

// 设置里的主题/动画变化时实时生效
watch(
  () => store.settings?.theme,
  (t) => t && applyTheme(t),
);
watch(
  () => store.animationsOn,
  (on) => applyReducedMotion(!on),
);
// 窗口缩到很窄时侧栏收成图标条
</script>

<template>
  <div class="app">
    <TitleBar />

    <div class="app__body">
      <Sidebar />

      <main class="content">
        <!-- 后端未就绪：必须明确告诉用户，不能显示成「一切正常」 -->
        <div v-if="!store.backendReady" class="backend-error">
          <div class="backend-error__panel">
            <Loader2 v-if="!store.backendError" :size="22" class="spin" />
            <PlugZap v-else :size="22" class="backend-error__icon" />
            <h1 class="backend-error__title">
              {{ store.backendError ? "后端服务不可用" : "正在启动…" }}
            </h1>
            <p class="backend-error__text">
              {{ store.backendError ?? "正在连接本地网络引擎" }}
            </p>
            <AppButton
              v-if="store.backendError"
              variant="subtle"
              size="sm"
              @click="store.bootstrap()"
            >
              重试
            </AppButton>
          </div>
        </div>

        <Transition v-else name="page" mode="out-in">
          <component :is="currentView" :key="store.view" />
        </Transition>
      </main>
    </div>

    <AppToasts />
  </div>
</template>

<style scoped>
.app {
  height: 100%;
  display: flex;
  flex-direction: column;
  background: var(--bg);
  /* 极轻的顶部光晕，避免大面积纯色平板感 */
  background-image: var(--bg-sheen);
  background-repeat: no-repeat;
}

.app__body {
  flex: 1;
  min-height: 0;
  display: flex;
}

.content {
  flex: 1;
  min-width: 0;
  position: relative;
  overflow: hidden;
}

/* 页面容器统一在这里给内边距，避免每个页面各写一套 */
.content > :deep(.view) {
  position: absolute;
  inset: 0;
  overflow-y: auto;
  padding: var(--sp-6) var(--sp-8);
}

.backend-error {
  height: 100%;
  display: grid;
  place-items: center;
  padding: var(--sp-8);
}

.backend-error__panel {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--sp-3);
  text-align: center;
  max-width: 420px;
}

.backend-error__icon {
  color: var(--danger);
}

.backend-error__title {
  font-size: var(--fs-16);
  font-weight: 600;
}

.backend-error__text {
  font-size: var(--fs-12);
  color: var(--text-dim);
  line-height: 1.6;
  word-break: break-word;
}

.spin {
  animation: veyra-spin 900ms linear infinite;
  color: var(--accent);
}

/* 窄窗口：减小左右留白，内容不至于被挤扁 */
@media (max-width: 1000px) {
  .content > :deep(.view) {
    padding: var(--sp-5) var(--sp-5);
  }
}
</style>
