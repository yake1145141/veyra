<script setup lang="ts">
/**
 * 总览。
 *
 * 原则：**每个数字都来自后端快照**。取不到的指标显示「—」并说明原因，
 * 绝不填 0 或编造。速度由前后端计数器做差分得到，采样间隔 1s。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  ArrowUp,
  ArrowDown,
  Gauge,
  Users,
  Server,
  Waypoints,
  ShieldCheck,
  RefreshCw,
  Plug,
  Unplug,
  Copy,
} from "@lucide/vue";

import StatusOrb from "@/components/StatusOrb.vue";
import AppButton from "@/components/ui/AppButton.vue";
import AppCard from "@/components/ui/AppCard.vue";
import { useAppStore } from "@/stores/app";
import * as api from "@/services/bridge";
import type { Phase } from "@/types";

const store = useAppStore();

// ---------------- 速度采样 ----------------
// 引擎给的是累计字节，这里做差分得到瞬时速率。
// 单独用一个 timer 而不是依赖快照事件：快照只在内容变化时推送，
// 空闲时不会来，速度就永远不归零。
const upBps = ref(0);
const downBps = ref(0);
let lastSample: { sent: number; recv: number; at: number } | null = null;
let speedTimer: number | null = null;

function sampleSpeed() {
  const s = store.primarySnapshot;
  if (!s) {
    upBps.value = 0;
    downBps.value = 0;
    lastSample = null;
    return;
  }
  const now = performance.now();
  if (lastSample) {
    const dt = (now - lastSample.at) / 1000;
    if (dt > 0.2) {
      const dSent = Math.max(0, s.sent_bytes - lastSample.sent);
      const dRecv = Math.max(0, s.recv_bytes - lastSample.recv);
      // 简单指数平滑，避免数字剧烈跳动
      upBps.value = upBps.value * 0.55 + (dSent / dt) * 0.45;
      downBps.value = downBps.value * 0.55 + (dRecv / dt) * 0.45;
    }
    lastSample = { sent: s.sent_bytes, recv: s.recv_bytes, at: now };
  } else {
    lastSample = { sent: s.sent_bytes, recv: s.recv_bytes, at: now };
  }
}

onMounted(() => {
  speedTimer = window.setInterval(sampleSpeed, 1000);
});
onBeforeUnmount(() => {
  if (speedTimer !== null) window.clearInterval(speedTimer);
});

// 切换网络时重置基线，否则会算出一个巨大的假峰值
watch(
  () => store.primarySnapshot?.net,
  () => {
    lastSample = null;
    upBps.value = 0;
    downBps.value = 0;
  },
);

// ---------------- 派生数据 ----------------

const snap = computed(() => store.primarySnapshot);
const phase = computed<Phase>(() => snap.value?.phase ?? "idle");

/** 在线对端里最小的延迟；没有就是 null（不要显示 0） */
const bestRtt = computed<number | null>(() => {
  const rs = (snap.value?.peers ?? [])
    .map((p) => p.rtt_ms)
    .filter((v): v is number => v !== null && Number.isFinite(v));
  return rs.length ? Math.min(...rs) : null;
});

const recentPeers = computed(() =>
  [...(snap.value?.peers ?? [])]
    .sort((a, b) => {
      // 房主优先，其次延迟低的
      if (a.owner !== b.owner) return a.owner ? -1 : 1;
      return (a.rtt_ms ?? 9999) - (b.rtt_ms ?? 9999);
    })
    .slice(0, 5),
);

const serverAddr = computed(
  () => store.settings?.server?.trim() || "未配置",
);

const phaseHint = computed(() => {
  const s = snap.value;
  if (!s) {
    return store.savedNets.length
      ? "选择一个已保存的网络开始连接"
      : "还没有网络，先去「网络」页创建或加入一个";
  }
  if (s.error) return s.error;
  if (s.note) return s.note;
  return "";
});

// ---------------- 操作 ----------------

const busy = ref(false);

async function quickConnect() {
  const net = store.savedNets[0];
  if (!net) {
    store.setView("networks");
    return;
  }
  const pw = await api.getSavedPassword(net.net).catch(() => null);
  if (!pw) {
    store.setView("networks");
    store.toast("info", "需要先填写网络密码");
    return;
  }
  busy.value = true;
  const r = await store.guard(() => api.connect(net.net, pw));
  busy.value = false;
  if (r) {
    if (r.needs_elevation) store.toast("info", r.message);
    else if (r.ok) store.toast("ok", r.message);
  }
}

async function doDisconnect(net: string) {
  busy.value = true;
  await store.guard(() => api.disconnect(net), `已断开 ${net}`);
  busy.value = false;
}

async function copyVip() {
  if (!snap.value?.my_vip) return;
  const ok = await api.copyText(snap.value.my_vip).catch(() => false);
  store.toast(ok ? "ok" : "err", ok ? "已复制虚拟 IP" : "复制失败");
}

function fmtRate(bps: number): string {
  if (bps < 1024) return `${Math.round(bps)} B/s`;
  if (bps < 1024 * 1024) return `${(bps / 1024).toFixed(1)} KB/s`;
  return `${(bps / 1024 / 1024).toFixed(2)} MB/s`;
}

/** 指纹很长，界面上只显示前 8/后 4 位，悬停看全文 */
function shortFp(fp: string): string {
  const clean = fp.replace(/[^0-9a-fA-F:]/g, "");
  if (clean.length <= 20) return clean;
  return clean.slice(0, 12) + "…" + clean.slice(-4);
}

function fmtLatency(ms: number | null): string {
  return ms === null ? "—" : `${Math.round(ms)} ms`;
}
</script>

<template>
  <div class="view">
    <!-- 顶部：标题 + 主操作 -->
    <header class="head">
      <div>
        <h1 class="head__title">总览</h1>
        <p class="head__sub">当前网络运行状态与设备概况</p>
      </div>
      <div class="head__actions">
        <AppButton
          v-if="!store.anyConnected && store.savedNets.length"
          variant="primary"
          size="md"
          :loading="busy"
          @click="quickConnect"
        >
          <template #icon><Plug :size="14" /></template>
          快速连接
        </AppButton>
        <AppButton
          v-else-if="snap"
          variant="subtle"
          size="md"
          :loading="busy"
          @click="doDisconnect(snap.net)"
        >
          <template #icon><Unplug :size="14" /></template>
          断开
        </AppButton>
      </div>
    </header>

    <!-- 主状态区 -->
    <section class="hero">
      <div class="hero__left">
        <StatusOrb :phase="phase" />
      </div>

      <div class="hero__right">
        <div class="hero__net">
          <span class="hero__label">网络</span>
          <span class="hero__netname">{{ snap?.net ?? "—" }}</span>
          <span v-if="snap?.owner" class="tag tag--owner">房主</span>
          <span v-if="snap?.kicked" class="tag tag--err">已被移出</span>
        </div>

        <div class="hero__vip">
          <span class="hero__label">虚拟 IP</span>
          <button
            v-if="snap?.my_vip"
            class="vip"
            type="button"
            title="点击复制"
            @click="copyVip"
          >
            <span class="vip__text mono">{{ snap.my_vip }}</span>
            <Copy :size="12" class="vip__copy" />
          </button>
          <span v-else class="vip vip--none">尚未分配</span>
          <span v-if="snap?.adapter" class="hero__adapter mono">
            {{ snap.adapter }}
          </span>
        </div>

        <p v-if="phaseHint" class="hero__hint" :class="{ 'hero__hint--err': !!snap?.error }">
          {{ phaseHint }}
        </p>

        <div v-if="snap?.error" class="hero__errbox">
          <span>{{ snap.error }}</span>
        </div>
      </div>
    </section>

    <!-- 统计 -->
    <section class="stats">
      <div class="stat">
        <Users :size="14" class="stat__icon" />
        <div class="stat__body">
          <div class="stat__value tnum">{{ snap?.peer_count ?? 0 }}</div>
          <div class="stat__label">在线设备</div>
        </div>
      </div>

      <div class="stat">
        <Gauge :size="14" class="stat__icon" />
        <div class="stat__body">
          <div class="stat__value tnum">{{ fmtLatency(bestRtt) }}</div>
          <div class="stat__label">最佳延迟</div>
        </div>
      </div>

      <div class="stat">
        <ArrowUp :size="14" class="stat__icon stat__icon--up" />
        <div class="stat__body">
          <div class="stat__value tnum">{{ fmtRate(upBps) }}</div>
          <div class="stat__label">上传</div>
        </div>
      </div>

      <div class="stat">
        <ArrowDown :size="14" class="stat__icon stat__icon--down" />
        <div class="stat__body">
          <div class="stat__value tnum">{{ fmtRate(downBps) }}</div>
          <div class="stat__label">下载</div>
        </div>
      </div>
    </section>

    <!-- 两列：最近设备 / 服务器 -->
    <div class="grid">
      <AppCard>
        <template #title>
          <Waypoints :size="14" />
          最近设备
        </template>
        <template #actions>
          <AppButton v-if="snap" variant="ghost" size="sm" @click="store.setView('devices')">
            查看全部
          </AppButton>
        </template>

        <div v-if="recentPeers.length === 0" class="empty">
          <p class="empty__text">
            {{ snap ? "该网络暂无其他设备" : "连接后这里会显示同一网络中的设备" }}
          </p>
        </div>

        <ul v-else class="plist">
          <TransitionGroup name="list">
            <li v-for="p in recentPeers" :key="p.id" class="plist__row">
              <span class="dot" :class="p.direct ? 'dot--ok' : 'dot--relay'" />
              <span class="plist__name ellipsis">
                {{ p.name || p.device }}
                <span v-if="p.owner" class="tag tag--owner tag--xs">房主</span>
              </span>
              <span class="plist__vip mono text-dim">{{ p.vip || "—" }}</span>
              <span class="plist__rtt tnum text-dim">{{ fmtLatency(p.rtt_ms) }}</span>
              <span class="plist__link text-faint">{{ p.direct ? "直连" : "中继" }}</span>
            </li>
          </TransitionGroup>
        </ul>
      </AppCard>

      <AppCard>
        <template #title>
          <Server :size="14" />
          服务器
        </template>
        <template #actions>
          <AppButton variant="ghost" size="sm" @click="store.setView('settings')">
            配置
          </AppButton>
        </template>

        <div class="kv">
          <span class="kv__k">地址</span>
          <span class="kv__v mono selectable">{{ serverAddr }}</span>
        </div>
        <div class="kv">
          <span class="kv__k">状态</span>
          <span class="kv__v">
            <span v-if="store.anyConnected" class="pill pill--ok">已建立连接</span>
            <span v-else-if="phase === 'connecting' || phase === 'reconnecting'" class="pill pill--busy">
              握手中
            </span>
            <span v-else class="pill pill--idle">未连接</span>
          </span>
        </div>
        <div class="kv">
          <span class="kv__k">加密</span>
          <span class="kv__v">
            <ShieldCheck :size="12" class="inline-icon" />
            ChaCha20-Poly1305
          </span>
        </div>
        <div class="kv">
          <span class="kv__k">前向保密</span>
          <span class="kv__v">
            <span
              class="pill"
              :class="store.fsState.active > 0 ? 'pill--ok' : 'pill--idle'"
            >
              {{ store.fsState.label }}
            </span>
          </span>
        </div>
        <div v-if="snap?.server_fp" class="kv">
          <span class="kv__k">服务端指纹</span>
          <span class="kv__v mono fp selectable" :title="snap.server_fp">
            {{ shortFp(snap.server_fp) }}
          </span>
        </div>
        <div class="kv">
          <span class="kv__k">协议</span>
          <span class="kv__v mono">
            v{{ store.version?.protocol ?? "—" }} · KDF v{{ store.version?.kdf_version ?? "—" }}
            <template v-if="store.version?.fs_version"> · FS v{{ store.version.fs_version }}</template>
          </span>
        </div>

        <p class="note">
          服务器是否在线只能通过实际连接判断——TCP 探测不代表 UDP 组网通道可用。
        </p>
      </AppCard>
    </div>

    <p v-if="!store.elevated" class="warnbar">
      <RefreshCw :size="13" />
      当前以普通权限运行，创建虚拟网卡时会请求管理员权限。
    </p>
  </div>
</template>

<style scoped>
.head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: var(--sp-4);
  margin-bottom: var(--sp-5);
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

/* ---------- 主状态区 ---------- */
.hero {
  display: flex;
  align-items: center;
  gap: var(--sp-6);
  padding: var(--sp-5);
  border-radius: var(--r-xl);
  background: var(--surface);
  border: 1px solid var(--border);
  box-shadow: var(--shadow-sm);
  margin-bottom: var(--sp-4);
}

.hero__left {
  flex: none;
  padding-left: var(--sp-2);
}

.hero__right {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.hero__label {
  display: block;
  font-size: var(--fs-11);
  color: var(--text-faint);
  margin-bottom: 3px;
}

.hero__net {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.hero__netname {
  font-size: var(--fs-16);
  font-weight: 600;
  letter-spacing: -0.01em;
}

.hero__vip {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  flex-wrap: wrap;
}
.hero__vip .hero__label {
  margin-bottom: 0;
}

.vip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 3px 8px;
  border-radius: var(--r-sm);
  background: var(--surface-2);
  border: 1px solid var(--border);
  transition:
    background var(--dur-fast) var(--ease),
    border-color var(--dur-fast) var(--ease);
}
.vip:hover {
  background: var(--surface-hover);
  border-color: var(--border-strong);
}
.vip__text {
  font-size: var(--fs-13);
  color: var(--text);
}
.vip__copy {
  color: var(--text-faint);
}
.vip--none {
  background: transparent;
  border-color: transparent;
  color: var(--text-faint);
  font-size: var(--fs-13);
  padding-left: 0;
}

.hero__adapter {
  font-size: var(--fs-11);
  color: var(--text-faint);
}

.hero__hint {
  font-size: var(--fs-12);
  color: var(--text-dim);
  line-height: 1.5;
}
.hero__hint--err {
  color: var(--danger);
}

.hero__errbox {
  font-size: var(--fs-12);
  color: var(--danger);
  background: var(--danger-soft);
  border-radius: var(--r-md);
  padding: var(--sp-2) var(--sp-3);
  line-height: 1.5;
  user-select: text;
}

/* ---------- 统计 ---------- */
.stats {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: var(--sp-3);
  margin-bottom: var(--sp-4);
}

.stat {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  padding: var(--sp-3) var(--sp-4);
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--r-lg);
  transition: border-color var(--dur) var(--ease);
}
.stat:hover {
  border-color: var(--border-strong);
}

.stat__icon {
  flex: none;
  color: var(--text-faint);
}
.stat__icon--up {
  color: var(--accent);
}
.stat__icon--down {
  color: var(--success);
}

.stat__body {
  min-width: 0;
}

.stat__value {
  font-size: var(--fs-16);
  font-weight: 600;
  letter-spacing: -0.01em;
  line-height: 1.2;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.stat__label {
  font-size: var(--fs-11);
  color: var(--text-faint);
  margin-top: 1px;
}

/* ---------- 两列 ---------- */
.grid {
  display: grid;
  grid-template-columns: 1.35fr 1fr;
  gap: var(--sp-4);
  align-items: start;
}

/* ---------- 设备列表 ---------- */
.plist {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
}

.plist__row {
  display: grid;
  grid-template-columns: 8px minmax(0, 1fr) auto auto auto;
  align-items: center;
  gap: var(--sp-3);
  padding: 9px var(--sp-2);
  border-radius: var(--r-sm);
  transition: background var(--dur-fast) var(--ease);
}
.plist__row:hover {
  background: var(--surface-hover);
}
.plist__row + .plist__row {
  border-top: 1px solid var(--border);
}

.dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
}
.dot--ok {
  background: var(--success);
}
.dot--relay {
  background: var(--warning);
}

.plist__name {
  font-size: var(--fs-13);
  display: flex;
  align-items: center;
  gap: 6px;
}

.plist__vip {
  font-size: var(--fs-11);
}

.plist__rtt {
  font-size: var(--fs-11);
  min-width: 52px;
  text-align: right;
}

.plist__link {
  font-size: var(--fs-11);
  min-width: 28px;
  text-align: right;
}

/* ---------- 键值 ---------- */
.kv {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  padding: 7px 0;
  font-size: var(--fs-12);
}
.kv + .kv {
  border-top: 1px solid var(--border);
}
.kv__k {
  color: var(--text-faint);
  flex: none;
}
.kv__v {
  color: var(--text);
  text-align: right;
  min-width: 0;
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.inline-icon {
  color: var(--success);
}

.note {
  margin-top: var(--sp-3);
  font-size: var(--fs-11);
  color: var(--text-faint);
  line-height: 1.55;
}

/* ---------- 标签 ---------- */
.tag {
  display: inline-flex;
  align-items: center;
  height: 17px;
  padding: 0 6px;
  border-radius: var(--r-sm);
  font-size: var(--fs-11);
  font-weight: 500;
}
.tag--xs {
  height: 15px;
  padding: 0 4px;
  font-size: 10px;
}
.tag--owner {
  background: var(--accent-soft);
  color: var(--accent-text);
}
.tag--err {
  background: var(--danger-soft);
  color: var(--danger);
}

.pill {
  display: inline-flex;
  align-items: center;
  height: 19px;
  padding: 0 8px;
  border-radius: var(--r-full);
  font-size: var(--fs-11);
}
.fp {
  font-size: var(--fs-11);
  cursor: help;
  max-width: 150px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pill--ok {
  background: var(--success-soft);
  color: var(--success);
}
.pill--busy {
  background: var(--warning-soft);
  color: var(--warning);
}
.pill--idle {
  background: var(--surface-2);
  color: var(--text-faint);
}

.empty {
  padding: var(--sp-6) 0;
  text-align: center;
}
.empty__text {
  font-size: var(--fs-12);
  color: var(--text-faint);
}

.warnbar {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: var(--sp-4);
  font-size: var(--fs-11);
  color: var(--text-faint);
}

/* ---------- 响应式 ---------- */
@media (max-width: 1080px) {
  .grid {
    grid-template-columns: 1fr;
  }
  .stats {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}

@media (max-width: 860px) {
  .hero {
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-4);
  }
  .hero__left {
    align-self: center;
  }
}
</style>
