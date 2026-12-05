<script setup lang="ts">
/**
 * 设备管理。
 *
 * 操作菜单是自绘的（不是原生菜单），危险操作走二次确认。
 * 所有数据来自引擎快照，没有本地臆造的「在线」状态。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  Search,
  MoreHorizontal,
  Copy,
  RadioTower,
  UserX,
  Pencil,
  ShieldOff,
  MonitorSmartphone,
  ArrowUpDown,
} from "@lucide/vue";

import AppButton from "@/components/ui/AppButton.vue";
import AppCard from "@/components/ui/AppCard.vue";
import AppInput from "@/components/ui/AppInput.vue";
import AppModal from "@/components/ui/AppModal.vue";
import { useAppStore } from "@/stores/app";
import * as api from "@/services/bridge";
import type { PeerDto } from "@/types";

const store = useAppStore();

// ---------------- 网络选择 ----------------
const activeNet = ref<string>("");
const nets = computed(() => store.snapshots.map((s) => s.net));

const activeSnap = computed(
  () => store.snapshots.find((s) => s.net === activeNet.value) ?? store.snapshots[0] ?? null,
);

// 首次进入或网络列表变化时自动选一个
function syncActive() {
  if (nets.value.length === 0) {
    activeNet.value = "";
    return;
  }
  if (!nets.value.includes(activeNet.value)) {
    activeNet.value = nets.value[0];
  }
}
onMounted(syncActive);

watch(nets, syncActive, { immediate: true });

// ---------------- 搜索 / 排序 ----------------
const keyword = ref("");
const sortKey = ref<"name" | "vip" | "rtt">("name");
const sortAsc = ref(true);

function toggleSort(k: "name" | "vip" | "rtt") {
  if (sortKey.value === k) sortAsc.value = !sortAsc.value;
  else {
    sortKey.value = k;
    sortAsc.value = true;
  }
}

const peers = computed<PeerDto[]>(() => {
  const list = [...(activeSnap.value?.peers ?? [])];
  const kw = keyword.value.trim().toLowerCase();
  const filtered = kw
    ? list.filter(
        (p) =>
          p.name.toLowerCase().includes(kw) ||
          p.device.toLowerCase().includes(kw) ||
          p.vip.includes(kw),
      )
    : list;

  filtered.sort((a, b) => {
    let r = 0;
    if (sortKey.value === "name") r = a.name.localeCompare(b.name, "zh");
    else if (sortKey.value === "vip") r = vipNum(a.vip) - vipNum(b.vip);
    else r = (a.rtt_ms ?? 9999) - (b.rtt_ms ?? 9999);
    return sortAsc.value ? r : -r;
  });
  return filtered;
});

function vipNum(v: string): number {
  const parts = v.split(".").map((x) => parseInt(x, 10) || 0);
  return ((parts[0] ?? 0) << 24) + ((parts[1] ?? 0) << 16) + ((parts[2] ?? 0) << 8) + (parts[3] ?? 0);
}

// ---------------- 操作菜单 ----------------
const menuFor = ref<number | null>(null);
const menuAnchor = ref<{ x: number; y: number } | null>(null);

function openMenu(e: MouseEvent, p: PeerDto) {
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
  // 菜单宽 168：贴右边缘时向左翻，避免被窗口裁掉
  const left = Math.max(8, Math.min(r.right - 168, window.innerWidth - 176));
  // 下方空间不足时向上翻
  const estH = 116;
  const top =
    r.bottom + 4 + estH > window.innerHeight ? r.top - estH - 4 : r.bottom + 4;
  menuFor.value = p.id;
  menuAnchor.value = { x: left, y: top };
  e.stopPropagation();
}

function closeMenu() {
  menuFor.value = null;
  menuAnchor.value = null;
}

function onGlobalClick() {
  closeMenu();
}
onMounted(() => window.addEventListener("click", onGlobalClick));
onBeforeUnmount(() => window.removeEventListener("click", onGlobalClick));

const currentPeer = computed(() =>
  peers.value.find((p) => p.id === menuFor.value) ?? null,
);

// ---------------- 各操作 ----------------
async function copyIp(p: PeerDto) {
  closeMenu();
  if (!p.vip) return;
  const ok = await api.copyText(p.vip).catch(() => false);
  store.toast(ok ? "ok" : "err", ok ? `已复制 ${p.vip}` : "复制失败");
}

async function pingPeer(p: PeerDto) {
  closeMenu();
  if (!activeSnap.value) return;
  await store.guard(() => api.pingPeer(activeSnap.value!.net, p.id));
  store.toast("info", `正在测量到 ${p.name || p.device} 的延迟…`);
}

// 重命名自己
const renaming = ref(false);
const newName = ref("");
function openRename() {
  closeMenu();
  newName.value = activeSnap.value?.my_name ?? "";
  renaming.value = true;
}
async function submitRename() {
  if (!activeSnap.value) return;
  const n = newName.value.trim();
  if (!n) {
    store.toast("err", "名字不能为空");
    return;
  }
  const ok = await store.guard(() =>
    api.renameSelf(activeSnap.value!.net, n),
  );
  if (ok !== null) {
    renaming.value = false;
    store.toast("ok", "已改名");
  }
}

// 踢人（二次确认）
const kicking = ref<PeerDto | null>(null);
async function doKick() {
  const p = kicking.value;
  const net = activeSnap.value?.net;
  kicking.value = null;
  if (!p || !net) return;
  await store.guard(() => api.kickDevice(net, p.device), `已移出 ${p.name || p.device}`);
}

// 解封
const bannedList = computed(() => activeSnap.value?.banned ?? []);
const unbanning = ref<string | null>(null);
async function doUnban(dev: string) {
  const net = activeSnap.value?.net;
  if (!net) return;
  unbanning.value = dev;
  await store.guard(() => api.unbanDevice(net, dev), `已解封 ${dev}`);
  unbanning.value = null;
}

function fmtRtt(v: number | null): string {
  return v === null ? "—" : `${Math.round(v)} ms`;
}
</script>

<template>
  <div class="view">
    <header class="head">
      <div>
        <h1 class="head__title">设备</h1>
        <p class="head__sub">同一网络中的其他设备与它们到你的链路质量</p>
      </div>
      <div class="head__actions">
        <AppButton
          v-if="activeSnap"
          variant="subtle"
          size="sm"
          @click="openRename"
        >
          <template #icon><Pencil :size="13" /></template>
          改我的名字
        </AppButton>
      </div>
    </header>

    <!-- 没有运行中的网络 -->
    <AppCard v-if="store.snapshots.length === 0">
      <div class="empty">
        <div class="empty__icon"><MonitorSmartphone :size="26" /></div>
        <p class="empty__title">当前没有连接任何网络</p>
        <p class="empty__text">设备列表需要有运行中的网络才能显示</p>
        <AppButton variant="primary" size="sm" @click="store.setView('networks')">
          去连接网络
        </AppButton>
      </div>
    </AppCard>

    <template v-else>
      <!-- 工具条 -->
      <div class="toolbar">
        <div v-if="nets.length > 1" class="netchips">
          <button
            v-for="n in nets"
            :key="n"
            class="chip"
            :class="{ 'chip--on': n === activeNet }"
            type="button"
            @click="activeNet = n"
          >
            {{ n }}
          </button>
        </div>

        <div class="toolbar__right">
          <div class="search">
            <Search :size="13" class="search__icon" />
            <input
              v-model="keyword"
              class="search__input"
              type="text"
              placeholder="搜索名字 / 设备码 / IP"
              spellcheck="false"
            />
          </div>
        </div>
      </div>

      <!-- 表格 -->
      <AppCard flush>
        <div class="table">
          <div class="tr tr--head">
            <button class="th th--sort" type="button" @click="toggleSort('name')">
              设备
              <ArrowUpDown :size="11" :class="{ 'th--active': sortKey === 'name' }" />
            </button>
            <button class="th th--sort" type="button" @click="toggleSort('vip')">
              虚拟 IP
              <ArrowUpDown :size="11" :class="{ 'th--active': sortKey === 'vip' }" />
            </button>
            <button class="th th--sort th--rtt" type="button" @click="toggleSort('rtt')">
              延迟
              <ArrowUpDown :size="11" :class="{ 'th--active': sortKey === 'rtt' }" />
            </button>
            <div class="th th--link">链路</div>
            <div class="th th--dev">设备码</div>
            <div class="th th--act" />
          </div>

          <div v-if="peers.length === 0" class="tbody-empty">
            {{ keyword ? "没有匹配的设备" : "该网络目前只有你一个人" }}
          </div>

          <TransitionGroup v-else name="list">
            <div v-for="p in peers" :key="p.id" class="tr tr--row">
              <div class="td td--name">
                <span class="dot" :class="p.direct ? 'dot--ok' : 'dot--relay'" />
                <span class="ellipsis">{{ p.name || "未命名" }}</span>
                <span v-if="p.owner" class="tag tag--owner">房主</span>
              </div>
              <div class="td td--vip mono selectable">{{ p.vip || "—" }}</div>
              <div class="td td--rtt tnum">{{ fmtRtt(p.rtt_ms) }}</div>
              <div class="td td--link">{{ p.direct ? "直连" : "中继" }}</div>
              <div class="td td--dev mono text-faint ellipsis">{{ p.device }}</div>
              <div class="td td--act">
                <button
                  class="iconbtn"
                  type="button"
                  title="更多操作"
                  @click="openMenu($event, p)"
                >
                  <MoreHorizontal :size="15" />
                </button>
              </div>
            </div>
          </TransitionGroup>
        </div>
      </AppCard>

      <!-- 封禁列表（仅房主且非空时显示） -->
      <AppCard v-if="activeSnap?.owner && bannedList.length" class="banned">
        <template #title>
          <ShieldOff :size="14" />
          已封禁设备
          <span class="count">{{ bannedList.length }}</span>
        </template>
        <ul class="blist">
          <li v-for="d in bannedList" :key="d" class="brow">
            <span class="mono selectable">{{ d }}</span>
            <AppButton
              variant="ghost"
              size="sm"
              :loading="unbanning === d"
              @click="doUnban(d)"
            >
              解除封禁
            </AppButton>
          </li>
        </ul>
      </AppCard>
    </template>

    <!-- 自绘操作菜单 -->
    <Teleport to="body">
      <Transition name="menu">
        <div
          v-if="menuFor !== null && menuAnchor && currentPeer"
          class="ctxmenu"
          :style="{ left: menuAnchor.x + 'px', top: menuAnchor.y + 'px' }"
          @click.stop
        >
          <button class="ctxmenu__item" type="button" @click="copyIp(currentPeer)">
            <Copy :size="13" /> 复制虚拟 IP
          </button>
          <button class="ctxmenu__item" type="button" @click="pingPeer(currentPeer)">
            <RadioTower :size="13" /> 测试延迟
          </button>
          <template v-if="activeSnap?.owner">
            <div class="ctxmenu__sep" />
            <button
              class="ctxmenu__item ctxmenu__item--danger"
              type="button"
              @click="kicking = currentPeer; closeMenu()"
            >
              <UserX :size="13" /> 移出网络
            </button>
          </template>
        </div>
      </Transition>
    </Teleport>

    <!-- 踢人确认 -->
    <AppModal
      :open="kicking !== null"
      title="将该设备移出网络"
      :width="420"
      @close="kicking = null"
    >
      <p class="confirm-text">
        确定把
        <strong>{{ kicking?.name || kicking?.device }}</strong>
        移出网络？
      </p>
      <p class="confirm-hint">
        同时会吊销它的设备身份——即使它换一个设备码也无法再自动加入，除非你解除封禁。
      </p>
      <template #footer>
        <AppButton variant="ghost" @click="kicking = null">取消</AppButton>
        <AppButton variant="danger" @click="doKick">移出并封禁</AppButton>
      </template>
    </AppModal>

    <!-- 改名 -->
    <AppModal :open="renaming" title="修改我的显示名" :width="420" @close="renaming = false">
      <AppInput
        v-model="newName"
        label="显示名"
        placeholder="其他人看到的名字"
        :maxlength="32"
        autofocus
        @enter="submitRename"
      />
      <template #footer>
        <AppButton variant="ghost" @click="renaming = false">取消</AppButton>
        <AppButton variant="primary" @click="submitRename">保存</AppButton>
      </template>
    </AppModal>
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

.toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  margin-bottom: var(--sp-3);
  flex-wrap: wrap;
}

.netchips {
  display: flex;
  gap: var(--sp-1);
  flex-wrap: wrap;
}

.chip {
  height: 26px;
  padding: 0 10px;
  border-radius: var(--r-full);
  font-size: var(--fs-12);
  color: var(--text-dim);
  border: 1px solid transparent;
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease),
    border-color var(--dur-fast) var(--ease);
}
.chip:hover {
  background: var(--surface-hover);
  color: var(--text);
}
.chip--on {
  background: var(--accent-soft);
  color: var(--accent-text);
  border-color: transparent;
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
  transition:
    border-color var(--dur-fast) var(--ease),
    box-shadow var(--dur-fast) var(--ease);
}
.search:focus-within {
  border-color: var(--accent);
  box-shadow: 0 0 0 3px var(--accent-softer);
}
.search__icon {
  color: var(--text-faint);
  flex: none;
}
.search__input {
  width: 190px;
  background: transparent;
  border: none;
  outline: none;
  font-size: var(--fs-12);
  color: var(--text);
}
.search__input::placeholder {
  color: var(--text-faint);
}

/* ---------- 表格 ---------- */
.table {
  display: flex;
  flex-direction: column;
}

.tr {
  display: grid;
  grid-template-columns: minmax(0, 2.1fr) 118px 74px 60px minmax(0, 1.25fr) 40px;
  align-items: center;
  gap: var(--sp-3);
  padding: 0 var(--sp-4);
}

.tr--head {
  height: 36px;
  border-bottom: 1px solid var(--border);
  background: var(--surface-2);
}

.th {
  font-size: var(--fs-11);
  color: var(--text-faint);
  font-weight: 500;
  text-align: left;
  display: flex;
  align-items: center;
  gap: 3px;
}
.th--sort:hover {
  color: var(--text-dim);
}
.th--active {
  color: var(--accent);
}
.th--rtt {
  justify-content: flex-start;
}
.th--act {
  width: 40px;
}

.tr--row {
  height: 40px;
  transition: background var(--dur-fast) var(--ease);
}
.tr--row:hover {
  background: var(--surface-2);
}
.tr--row + .tr--row {
  border-top: 1px solid var(--border);
}

.td {
  font-size: var(--fs-12);
  min-width: 0;
  overflow: hidden;
}

.td--name {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.td--vip {
  font-size: var(--fs-11);
  color: var(--text-dim);
}

.td--rtt {
  color: var(--text-dim);
}

.td--link {
  color: var(--text-faint);
  font-size: var(--fs-11);
}

.td--dev {
  font-size: var(--fs-11);
}

.td--act {
  display: flex;
  justify-content: flex-end;
}

.dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  flex: none;
}
.dot--ok {
  background: var(--success);
}
.dot--relay {
  background: var(--warning);
}

.iconbtn {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border-radius: var(--r-sm);
  color: var(--text-faint);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}
.iconbtn:hover {
  background: var(--surface-active);
  color: var(--text);
}

.tbody-empty {
  padding: var(--sp-10) var(--sp-4);
  text-align: center;
  font-size: var(--fs-12);
  color: var(--text-faint);
}

/* ---------- 操作菜单 ---------- */
.ctxmenu {
  position: fixed;
  z-index: var(--z-toast);
  min-width: 168px;
  padding: var(--sp-1);
  background: var(--bg-elev);
  border: 1px solid var(--border-strong);
  border-radius: var(--r-md);
  box-shadow: var(--shadow-lg);
}

.ctxmenu__item {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  width: 100%;
  height: 30px;
  padding: 0 var(--sp-2);
  border-radius: var(--r-sm);
  font-size: var(--fs-12);
  color: var(--text);
  transition: background var(--dur-fast) var(--ease);
}
.ctxmenu__item:hover {
  background: var(--surface-hover);
}
.ctxmenu__item--danger {
  color: var(--danger);
}
.ctxmenu__item--danger:hover {
  background: var(--danger-soft);
}

.ctxmenu__sep {
  height: 1px;
  margin: var(--sp-1) 0;
  background: var(--border);
}

/* ---------- 封禁列表 ---------- */
.banned {
  margin-top: var(--sp-4);
}
.blist {
  list-style: none;
  margin: 0;
  padding: 0;
}
.brow {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  padding: 7px 0;
  font-size: var(--fs-12);
}
.brow + .brow {
  border-top: 1px solid var(--border);
}

.count {
  margin-left: 4px;
  font-size: var(--fs-11);
  color: var(--text-faint);
  font-weight: 400;
}

.tag {
  display: inline-flex;
  align-items: center;
  height: 16px;
  padding: 0 5px;
  border-radius: var(--r-sm);
  font-size: 10px;
  background: var(--accent-soft);
  color: var(--accent-text);
  flex: none;
}

.empty {
  padding: var(--sp-10) var(--sp-4);
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--sp-2);
  text-align: center;
}
.empty__icon {
  color: var(--text-faint);
  opacity: 0.5;
}
.empty__title {
  font-size: var(--fs-13);
  color: var(--text-dim);
}
.empty__text {
  font-size: var(--fs-12);
  color: var(--text-faint);
  margin-bottom: var(--sp-2);
}

.confirm-text {
  font-size: var(--fs-13);
  line-height: 1.6;
}
.confirm-hint {
  font-size: var(--fs-12);
  color: var(--text-dim);
  line-height: 1.6;
}

@media (max-width: 1080px) {
  .tr {
    grid-template-columns: minmax(0, 1.8fr) 110px 66px 40px;
  }
  .th--link,
  .td--link,
  .th--dev,
  .td--dev {
    display: none;
  }
}

@media (max-width: 860px) {
  .tr {
    grid-template-columns: minmax(0, 1.6fr) 100px 40px;
  }
  .th--rtt,
  .td--rtt {
    display: none;
  }
}
</style>
