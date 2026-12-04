<script setup lang="ts">
/**
 * 日志查看器。
 *
 * 实时增量来自 `log://entries` 事件（引擎日志经 `logs::record` 统一投递），
 * 筛选与搜索在前端做——日志量上限 3000 行，前端过滤足够快，
 * 不必每次筛选都往 Rust 跑一趟。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  Search,
  Pause,
  Play,
  Trash2,
  Download,
  FolderOpen,
  ScrollText,
} from "@lucide/vue";

import AppButton from "@/components/ui/AppButton.vue";
import AppCard from "@/components/ui/AppCard.vue";
import { useAppStore } from "@/stores/app";
import * as api from "@/services/bridge";
import type { LogLevel } from "@/types";

const store = useAppStore();

const level = ref<LogLevel | "all">("all");
const keyword = ref("");
const autoScroll = ref(true);
const scroller = ref<HTMLElement | null>(null);

const levels: Array<{ id: LogLevel | "all"; label: string }> = [
  { id: "all", label: "全部" },
  { id: "error", label: "错误" },
  { id: "warn", label: "警告" },
  { id: "info", label: "信息" },
  { id: "debug", label: "调试" },
];

const filtered = computed(() => {
  const kw = keyword.value.trim().toLowerCase();
  return store.logs.filter((e) => {
    if (level.value !== "all" && e.level !== level.value) return false;
    if (!kw) return true;
    return (
      e.msg.toLowerCase().includes(kw) ||
      e.net.toLowerCase().includes(kw) ||
      e.level.includes(kw)
    );
  });
});

const counts = computed(() => {
  const c = { error: 0, warn: 0, info: 0, debug: 0 };
  for (const e of store.logs) c[e.level]++;
  return c;
});

// 新日志到达时滚到底（用户手动上滚/暂停时不打扰）
function scrollToBottom() {
  const el = scroller.value;
  if (!el) return;
  el.scrollTop = el.scrollHeight;
}

watch(
  () => filtered.value.length,
  async () => {
    if (!autoScroll.value) return;
    await nextTick();
    scrollToBottom();
  },
);

function onScroll() {
  const el = scroller.value;
  if (!el) return;
  // 距离底部超过 40px 视为「用户在往回看」，自动暂停跟随
  const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
  if (!atBottom && autoScroll.value) autoScroll.value = false;
  else if (atBottom && !autoScroll.value) autoScroll.value = true;
}

onMounted(async () => {
  await nextTick();
  scrollToBottom();
  window.addEventListener("resize", scrollToBottom);
});
onBeforeUnmount(() => window.removeEventListener("resize", scrollToBottom));

function fmtTime(ts: number): string {
  if (!ts) return "—";
  const d = new Date(ts);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

async function doClear() {
  // 只清界面上的缓冲，不动磁盘文件（文件是排障依据）
  await api.clearLogs().catch(() => {});
  store.clearLogsLocal();
  store.toast("ok", "已清空界面日志（磁盘文件保留）");
}

const exporting = ref(false);
async function doExport() {
  exporting.value = true;
  const p = await store.guard(() => api.exportLogs());
  exporting.value = false;
  if (p) {
    store.toast("ok", `已导出到：${p}`);
    api.revealPath(p).catch(() => {});
  }
}

async function copyAll() {
  const text = filtered.value
    .map((e) => `${fmtTime(e.ts)} [${e.level.toUpperCase()}] ${e.net ? `[${e.net}] ` : ""}${e.msg}`)
    .join("\n");
  const ok = await api.copyText(text).catch(() => false);
  store.toast(ok ? "ok" : "err", ok ? `已复制 ${filtered.value.length} 行` : "复制失败");
}
</script>

<template>
  <div class="view">
    <header class="head">
      <div>
        <h1 class="head__title">日志</h1>
        <p class="head__sub">
          网络引擎的实时输出。日志不包含密码或密钥。
        </p>
      </div>
      <div class="head__actions">
        <AppButton variant="ghost" size="sm" @click="copyAll">
          复制当前视图
        </AppButton>
        <AppButton variant="subtle" size="sm" :loading="exporting" @click="doExport">
          <template #icon><Download :size="13" /></template>
          导出
        </AppButton>
      </div>
    </header>

    <!-- 筛选条 -->
    <div class="filters">
      <div class="levelchips">
        <button
          v-for="l in levels"
          :key="l.id"
          class="chip"
          :class="{ 'chip--on': level === l.id }"
          type="button"
          @click="level = l.id"
        >
          {{ l.label }}
          <span v-if="l.id !== 'all'" class="chip__n tnum">{{ counts[l.id] }}</span>
        </button>
      </div>

      <div class="filters__right">
        <div class="search">
          <Search :size="13" class="search__icon" />
          <input
            v-model="keyword"
            class="search__input"
            type="text"
            placeholder="搜索关键词"
            spellcheck="false"
          />
        </div>
        <AppButton
          variant="ghost"
          size="sm"
          :title="autoScroll ? '暂停跟随' : '恢复跟随'"
          @click="autoScroll = !autoScroll"
        >
          <template #icon>
            <Pause v-if="autoScroll" :size="13" />
            <Play v-else :size="13" />
          </template>
          {{ autoScroll ? "跟随中" : "已暂停" }}
        </AppButton>
        <AppButton variant="ghost" size="sm" icon-only title="清空界面" @click="doClear">
          <template #icon><Trash2 :size="13" /></template>
        </AppButton>
      </div>
    </div>

    <AppCard flush class="logcard">
      <div ref="scroller" class="logpane selectable" @scroll.passive="onScroll">
        <div v-if="filtered.length === 0" class="logempty">
          <ScrollText :size="24" />
          <p>{{ store.logs.length === 0 ? "暂无日志" : "没有匹配的日志" }}</p>
        </div>

        <div v-for="(e, i) in filtered" :key="i" class="logline" :class="`logline--${e.level}`">
          <span class="logline__t mono">{{ fmtTime(e.ts) }}</span>
          <span class="logline__lv">{{ e.level.toUpperCase() }}</span>
          <span v-if="e.net" class="logline__net mono">{{ e.net }}</span>
          <span class="logline__msg">{{ e.msg }}</span>
        </div>
      </div>

      <div class="logfoot">
        <span class="tnum">{{ filtered.length }} / {{ store.logs.length }} 行</span>
        <button class="linklike" type="button" @click="doExport">
          <FolderOpen :size="11" /> 打开导出目录
        </button>
      </div>
    </AppCard>
  </div>
</template>

<style scoped>
.head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: var(--sp-4);
  margin-bottom: var(--sp-4);
}
.head__title {
  font-size: var(--fs-20);
  font-weight: 600;
  letter-spacing: -0.015em;
}
.head__sub {
  margin-top: 3px;
  font-size: var(--fs-12);
  color: var(--text-dim);
}
.head__actions {
  display: flex;
  gap: var(--sp-2);
}

.filters {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  margin-bottom: var(--sp-3);
  flex-wrap: wrap;
}

.levelchips {
  display: flex;
  gap: var(--sp-1);
}

.chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 26px;
  padding: 0 10px;
  border-radius: var(--r-full);
  font-size: var(--fs-12);
  color: var(--text-dim);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}
.chip:hover {
  background: var(--surface-hover);
  color: var(--text);
}
.chip--on {
  background: var(--accent-soft);
  color: var(--accent-text);
}
.chip__n {
  font-size: 10px;
  opacity: 0.7;
}

.filters__right {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.search {
  display: flex;
  align-items: center;
  gap: 6px;
  height: 30px;
  padding: 0 10px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
}
.search:focus-within {
  border-color: var(--accent);
  box-shadow: 0 0 0 3px var(--accent-softer);
}
.search__icon {
  color: var(--text-faint);
}
.search__input {
  width: 170px;
  background: transparent;
  border: none;
  outline: none;
  font-size: var(--fs-12);
  color: var(--text);
}
.search__input::placeholder {
  color: var(--text-faint);
}

/* ---------- 日志面板 ---------- */
.logcard {
  display: flex;
  flex-direction: column;
  /* 减去头部/筛选条高度，让日志区吃掉剩余空间 */
  height: calc(100vh - 250px);
  min-height: 260px;
}

.logpane {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: var(--sp-2) 0;
  font-family: var(--font-mono);
  font-size: var(--fs-11);
  line-height: 1.65;
}

.logline {
  display: grid;
  grid-template-columns: 62px 46px auto minmax(0, 1fr);
  gap: var(--sp-2);
  padding: 1px var(--sp-4);
  align-items: baseline;
}
.logline:hover {
  background: var(--surface-2);
}

.logline__t {
  color: var(--text-faint);
  font-size: 10px;
}

.logline__lv {
  font-size: 9px;
  letter-spacing: 0.03em;
  color: var(--text-faint);
  font-weight: 600;
}

.logline__net {
  font-size: 10px;
  color: var(--text-faint);
  padding: 0 4px;
  border-radius: 3px;
  background: var(--surface-2);
  justify-self: start;
  max-width: 100px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.logline__msg {
  color: var(--text-dim);
  word-break: break-word;
  white-space: pre-wrap;
}

/* 级别着色：只改关键部分，不做整行高亮 */
.logline--error .logline__lv {
  color: var(--danger);
}
.logline--error .logline__msg {
  color: var(--danger);
}
.logline--error {
  background: var(--danger-soft);
}

.logline--warn .logline__lv {
  color: var(--warning);
}
.logline--warn .logline__msg {
  color: var(--text);
}

.logline--debug .logline__msg {
  color: var(--text-faint);
}

.logempty {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--sp-2);
  color: var(--text-faint);
  font-family: var(--font-ui);
  font-size: var(--fs-12);
}

.logfoot {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 30px;
  padding: 0 var(--sp-4);
  border-top: 1px solid var(--border);
  font-size: var(--fs-11);
  color: var(--text-faint);
  background: var(--surface-2);
}

.linklike {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: var(--fs-11);
  color: var(--text-dim);
}
.linklike:hover {
  color: var(--accent-text);
}

@media (max-width: 900px) {
  .logcard {
    height: calc(100vh - 290px);
  }
  .logline {
    grid-template-columns: 56px 42px minmax(0, 1fr);
  }
  .logline__net {
    display: none;
  }
}
</style>
