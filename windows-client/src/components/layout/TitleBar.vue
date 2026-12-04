<script setup lang="ts">
/**
 * 自定义窗口标题栏。
 *
 * - `data-tauri-drag-region` 提供拖动与双击最大化
 * - 最小化/最大化用 Tauri 的窗口 API
 * - 关闭走我们自己的命令，从而遵守用户的「关闭行为」设置
 *   （最小化到托盘 / 直接退出）
 */
import { onMounted, onBeforeUnmount, ref } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Minus, Square, Copy, X } from "@lucide/vue";
import { closeWindow } from "@/services/bridge";

const maximized = ref(false);
const win = getCurrentWindow();
let unlisten: (() => void) | null = null;

async function syncMaximized() {
  try {
    maximized.value = await win.isMaximized();
  } catch {
    maximized.value = false;
  }
}

onMounted(async () => {
  await syncMaximized();
  try {
    unlisten = await win.onResized(() => {
      void syncMaximized();
    });
  } catch {
    /* 忽略：窗口 API 不可用时按钮退化为无操作 */
  }
});

onBeforeUnmount(() => unlisten?.());

const minimize = () => win.minimize().catch(() => {});
const toggleMax = () => win.toggleMaximize().catch(() => {});
const close = () => closeWindow().catch(() => {});
</script>

<template>
  <header class="titlebar" data-tauri-drag-region>
    <!-- 品牌区：SVG 矢量标记，缩放不糊 -->
    <div class="brand" data-tauri-drag-region>
      <svg
        class="brand__mark"
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
      >
        <path
          d="M5 7.6 L12 19 L19 7.6"
          stroke="currentColor"
          stroke-width="1.7"
          stroke-linecap="round"
          stroke-linejoin="round"
        />
        <circle cx="5" cy="7.6" r="2" fill="currentColor" />
        <circle cx="19" cy="7.6" r="2" fill="currentColor" />
        <circle cx="12" cy="19" r="1.6" fill="currentColor" />
      </svg>
      <span class="brand__name">Veyra</span>
    </div>

    <div class="titlebar__filler" data-tauri-drag-region />

    <div class="winctl">
      <button class="winctl__btn" type="button" title="最小化" @click="minimize">
        <Minus :size="14" />
      </button>
      <button
        class="winctl__btn"
        type="button"
        :title="maximized ? '还原' : '最大化'"
        @click="toggleMax"
      >
        <Copy v-if="maximized" :size="12" />
        <Square v-else :size="11" />
      </button>
      <button
        class="winctl__btn winctl__btn--close"
        type="button"
        title="关闭"
        @click="close"
      >
        <X :size="14" />
      </button>
    </div>
  </header>
</template>

<style scoped>
.titlebar {
  height: var(--titlebar-h);
  flex: none;
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  padding-left: var(--sp-4);
  background: var(--bg);
  border-bottom: 1px solid var(--border);
  z-index: var(--z-titlebar);
  /* 没有这行的话，在标题栏空白处拖动会选中文字 */
  -webkit-user-select: none;
  user-select: none;
}

.brand {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex: none;
}

.brand__mark {
  width: 18px;
  height: 18px;
  color: var(--accent);
}

.brand__name {
  font-size: var(--fs-13);
  font-weight: 600;
  letter-spacing: 0.01em;
  color: var(--text);
}

.titlebar__filler {
  flex: 1;
  height: 100%;
}

.winctl {
  display: flex;
  align-items: stretch;
  height: 100%;
}

.winctl__btn {
  width: 44px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--text-dim);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}

.winctl__btn:hover {
  background: var(--surface-hover);
  color: var(--text);
}

.winctl__btn:active {
  background: var(--surface-active);
}

/* 关闭按钮用系统惯例的红色，是唯一允许的「悬停变色」例外 */
.winctl__btn--close:hover {
  background: #d43b3b;
  color: #fff;
}
.winctl__btn--close:active {
  background: #b92f2f;
  color: #fff;
}
</style>
