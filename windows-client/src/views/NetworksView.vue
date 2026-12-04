<script setup lang="ts">
/**
 * 网络管理。
 *
 * 创建与加入在这个版本里是同一个动作：服务端在第一次注册时会自动建网
 * （房主=第一个进来的人）。因此表单只问「网络名 + 密码 + 服务器」，
 * 比硬拆成两个按钮更符合实际行为，也少了用户的困惑。
 */
import { computed, reactive, ref } from "vue";
import {
  Plus,
  Plug,
  Unplug,
  Trash2,
  Network,
  KeyRound,
  Server,
  TriangleAlert,
} from "@lucide/vue";

import AppButton from "@/components/ui/AppButton.vue";
import AppCard from "@/components/ui/AppCard.vue";
import AppInput from "@/components/ui/AppInput.vue";
import AppModal from "@/components/ui/AppModal.vue";
import { useAppStore } from "@/stores/app";
import * as api from "@/services/bridge";

const store = useAppStore();

// ---------------- 表单 ----------------
const showForm = ref(false);
const submitting = ref(false);
const form = reactive({ net: "", password: "", server: "" });
const formErr = reactive<{ net: string | null; password: string | null; server: string | null }>({
  net: null,
  password: null,
  server: null,
});

function openForm() {
  form.net = "";
  form.password = "";
  form.server = store.settings?.server ?? "";
  formErr.net = null;
  formErr.password = null;
  formErr.server = null;
  showForm.value = true;
}

function validate(): boolean {
  formErr.net = null;
  formErr.password = null;
  formErr.server = null;

  const net = form.net.trim();
  if (!net) formErr.net = "请填写网络名";
  else if (net.length > 64) formErr.net = "网络名最长 64 个字符";
  else if (/\s/.test(net)) formErr.net = "网络名不能包含空格";

  if (!form.password) formErr.password = "请填写网络密码";
  else if (form.password.length < 6)
    formErr.password = "密码至少 6 位（该密码同时用于端到端加密，弱口令很危险）";

  const srv = form.server.trim();
  if (!srv) formErr.server = "请填写服务器地址";
  else if (!/^.+:\d+$/.test(srv)) formErr.server = "格式应为 host:port";

  return !formErr.net && !formErr.password && !formErr.server;
}

async function submit() {
  if (!validate()) return;
  submitting.value = true;

  const srv = form.server.trim();
  // 服务器地址与设置不一致时顺手更新设置，避免「连的是 A，设置里显示 B」
  if (srv !== (store.settings?.server ?? "")) {
    const s = await store.guard(async () => {
      const cur = await api.getSettings();
      return api.saveSettings({ ...cur, server: srv });
    });
    if (s) store.settings = s;
  }

  const r = await store.guard(() =>
    api.connect(form.net.trim(), form.password, srv),
  );
  submitting.value = false;

  if (!r) return;
  if (r.needs_elevation) {
    store.toast("info", r.message);
    showForm.value = false;
    return;
  }
  if (r.ok) {
    store.toast("ok", r.message);
    showForm.value = false;
    await store.refreshNetworks();
  }
}

// ---------------- 列表操作 ----------------
const busyNet = ref<string | null>(null);

/** 已保存网络 + 运行态快照合并，界面只需看这一个数组 */
const rows = computed(() =>
  store.savedNets.map((n) => {
    const snap = store.snapshots.find((s) => s.net === n.net);
    return {
      ...n,
      phase: snap?.phase ?? ("idle" as const),
      vip: snap?.my_vip ?? "",
      peers: snap?.peer_count ?? 0,
      owner: snap?.owner ?? false,
      err: snap?.error ?? null,
    };
  }),
);

async function toggle(net: string, running: boolean) {
  busyNet.value = net;
  if (running) {
    await store.guard(() => api.disconnect(net), `已断开 ${net}`);
  } else {
    const pw = await api.getSavedPassword(net).catch(() => null);
    if (!pw) {
      store.toast("info", "该网络没有保存密码，请重新加入");
      openForm();
      busyNet.value = null;
      return;
    }
    const r = await store.guard(() => api.connect(net, pw));
    if (r?.needs_elevation) store.toast("info", r.message);
    else if (r?.ok) store.toast("ok", r.message);
  }
  busyNet.value = null;
  await store.refreshNetworks();
}

const confirmForget = ref<string | null>(null);

async function doForget() {
  const net = confirmForget.value;
  if (!net) return;
  confirmForget.value = null;
  await store.guard(() => api.forgetNetwork(net), `已移除 ${net}`);
  await store.refreshNetworks();
}

function phaseLabel(p: string): string {
  switch (p) {
    case "connected":
      return "已连接";
    case "connecting":
      return "连接中";
    case "reconnecting":
      return "重连中";
    case "failed":
      return "连接失败";
    default:
      return "未连接";
  }
}
</script>

<template>
  <div class="view">
    <header class="head">
      <div>
        <h1 class="head__title">网络</h1>
        <p class="head__sub">
          创建或加入网络。第一个用同名词+密码进入的人自动成为房主。
        </p>
      </div>
      <AppButton variant="primary" @click="openForm">
        <template #icon><Plus :size="14" /></template>
        创建 / 加入网络
      </AppButton>
    </header>

    <!-- 未配置服务器时的引导 -->
    <div v-if="!store.settings?.server" class="banner banner--warn">
      <TriangleAlert :size="15" />
      <div class="banner__body">
        <strong>还没有配置服务器</strong>
        <span>
          1.0.0 不内置任何服务器。请先在
          <button class="linkbtn" type="button" @click="store.setView('settings')">
            设置 → 服务器
          </button>
          里填写你自己的服务器地址。
        </span>
      </div>
    </div>

    <!-- 列表 -->
    <AppCard flush>
      <template #title>
        <Network :size="14" />
        我的网络
        <span class="count">{{ rows.length }}</span>
      </template>

      <div v-if="rows.length === 0" class="empty">
        <div class="empty__icon"><Network :size="26" /></div>
        <p class="empty__title">还没有任何网络</p>
        <p class="empty__text">点击右上角「创建 / 加入网络」开始</p>
      </div>

      <ul v-else class="nlist">
        <TransitionGroup name="list">
          <li v-for="r in rows" :key="r.net" class="nrow">
            <div class="nrow__main">
              <div class="nrow__title">
                <span class="nrow__name ellipsis">{{ r.net }}</span>
                <span v-if="r.owner" class="tag tag--owner">房主</span>
                <span class="state" :class="`state--${r.phase}`">
                  <span class="state__dot" />
                  {{ phaseLabel(r.phase) }}
                </span>
              </div>

              <div class="nrow__meta">
                <span v-if="r.vip" class="meta-item mono selectable">{{ r.vip }}</span>
                <span v-else class="meta-item meta-item--dim">无虚拟 IP</span>
                <span class="meta-sep" />
                <span class="meta-item">{{ r.peers }} 台在线</span>
                <span v-if="r.adapter" class="meta-sep" />
                <span v-if="r.adapter" class="meta-item mono text-faint">{{ r.adapter }}</span>
                <span v-if="!r.has_password" class="meta-sep" />
                <span v-if="!r.has_password" class="meta-item meta-item--dim">未保存密码</span>
              </div>

              <p v-if="r.err" class="nrow__err">{{ r.err }}</p>
            </div>

            <div class="nrow__actions">
              <AppButton
                :variant="r.running ? 'subtle' : 'primary'"
                size="sm"
                :loading="busyNet === r.net"
                @click="toggle(r.net, r.running)"
              >
                <template #icon>
                  <Unplug v-if="r.running" :size="13" />
                  <Plug v-else :size="13" />
                </template>
                {{ r.running ? "断开" : "连接" }}
              </AppButton>
              <AppButton
                variant="ghost"
                size="sm"
                icon-only
                title="从本地列表移除"
                @click="confirmForget = r.net"
              >
                <template #icon><Trash2 :size="13" /></template>
              </AppButton>
            </div>
          </li>
        </TransitionGroup>
      </ul>
    </AppCard>

    <!-- 创建/加入表单 -->
    <AppModal
      :open="showForm"
      title="创建 / 加入网络"
      description="输入相同的网络名与密码的人会进入同一个虚拟局域网。第一个进入的人成为房主。"
      :width="480"
      :dismissible="!submitting"
      @close="showForm = false"
    >
      <AppInput
        v-model="form.net"
        label="网络名"
        placeholder="例如：home、office、我的内网"
        :error="formErr.net"
        :maxlength="64"
        autofocus
      />
      <AppInput
        v-model="form.password"
        label="网络密码"
        type="password"
        placeholder="至少 6 位"
        :error="formErr.password"
        hint="该密码同时用于派生端到端加密密钥，服务端不保存密码本身。"
      />
      <AppInput
        v-model="form.server"
        label="服务器地址"
        placeholder="vpn.example.com:7777"
        :error="formErr.server"
        mono
        hint="所有成员必须填同一个服务器。"
      >
        <template #prefix><Server :size="13" class="prefix-icon" /></template>
      </AppInput>

      <p class="form-note">
        <KeyRound :size="12" />
        密码一旦设定，同一网络的所有成员必须完全一致，包括大小写。
      </p>

      <template #footer>
        <AppButton variant="ghost" :disabled="submitting" @click="showForm = false">
          取消
        </AppButton>
        <AppButton variant="primary" :loading="submitting" @click="submit">
          {{ submitting ? "正在连接" : "连接" }}
        </AppButton>
      </template>
    </AppModal>

    <!-- 移除确认 -->
    <AppModal
      :open="confirmForget !== null"
      title="从本地移除网络"
      :width="400"
      @close="confirmForget = null"
    >
      <p class="confirm-text">
        将从本地列表移除
        <strong class="mono">{{ confirmForget }}</strong>
        及其保存的密码。
      </p>
      <p class="confirm-hint">
        这不会删除服务端的网络，其他人仍可继续使用。要重新加入需要再次输入密码。
      </p>
      <template #footer>
        <AppButton variant="ghost" @click="confirmForget = null">取消</AppButton>
        <AppButton variant="danger" @click="doForget">移除</AppButton>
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

.banner {
  display: flex;
  gap: var(--sp-3);
  padding: var(--sp-3) var(--sp-4);
  border-radius: var(--r-lg);
  margin-bottom: var(--sp-4);
  font-size: var(--fs-12);
  line-height: 1.55;
}
.banner--warn {
  background: var(--warning-soft);
  color: var(--warning);
}
.banner__body {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.linkbtn {
  color: var(--accent-text);
  text-decoration: underline;
  font-size: inherit;
}

.count {
  margin-left: 4px;
  font-size: var(--fs-11);
  color: var(--text-faint);
  font-weight: 400;
}

/* ---------- 列表 ---------- */
.nlist {
  list-style: none;
  margin: 0;
  padding: 0;
}

.nrow {
  display: flex;
  align-items: center;
  gap: var(--sp-4);
  padding: var(--sp-3) var(--sp-4);
  transition: background var(--dur-fast) var(--ease);
}
.nrow:hover {
  background: var(--surface-2);
}
.nrow + .nrow {
  border-top: 1px solid var(--border);
}

.nrow__main {
  flex: 1;
  min-width: 0;
}

.nrow__title {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  min-width: 0;
}

.nrow__name {
  font-size: var(--fs-14);
  font-weight: 500;
}

.state {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: var(--fs-11);
  color: var(--text-faint);
  flex: none;
}
.state__dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: currentColor;
}
.state--connected {
  color: var(--success);
}
.state--connecting,
.state--reconnecting {
  color: var(--warning);
}
.state--failed {
  color: var(--danger);
}

.nrow__meta {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  margin-top: 4px;
  font-size: var(--fs-11);
  color: var(--text-dim);
  flex-wrap: wrap;
}
.meta-item--dim {
  color: var(--text-faint);
}
.meta-sep {
  width: 1px;
  height: 9px;
  background: var(--border-strong);
}

.nrow__err {
  margin-top: 4px;
  font-size: var(--fs-11);
  color: var(--danger);
  line-height: 1.45;
}

.nrow__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex: none;
}

/* ---------- 空状态 ---------- */
.empty {
  padding: var(--sp-10) var(--sp-4);
  text-align: center;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--sp-2);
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
}

/* ---------- 表单辅助 ---------- */
.prefix-icon {
  color: var(--text-faint);
  flex: none;
}

.form-note {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  font-size: var(--fs-11);
  color: var(--text-faint);
  line-height: 1.55;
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

.tag {
  display: inline-flex;
  align-items: center;
  height: 17px;
  padding: 0 6px;
  border-radius: var(--r-sm);
  font-size: var(--fs-11);
  background: var(--accent-soft);
  color: var(--accent-text);
  flex: none;
}

@media (max-width: 900px) {
  .nrow {
    flex-wrap: wrap;
  }
  .nrow__actions {
    width: 100%;
    justify-content: flex-end;
  }
}
</style>
