<script setup lang="ts">
/**
 * 设置。
 *
 * 原则：**不做假开关**。
 * 只提供后端真正支持并会用到的选项；后端不支持的（例如中继策略是服务端
 * 参数、自动重连是引擎内置行为）如实说明，而不是放一个点了没用的滑块。
 */
import { computed, onMounted, reactive, ref, watch } from "vue";
import {
  Settings2,
  Server,
  Palette,
  Network,
  DownloadCloud,
  Activity,
  Check,
  Plus,
  Trash2,
  Zap,
  FolderSearch,
  TriangleAlert,
  ShieldCheck,
} from "@lucide/vue";

import AppButton from "@/components/ui/AppButton.vue";
import AppCard from "@/components/ui/AppCard.vue";
import AppInput from "@/components/ui/AppInput.vue";
import AppSwitch from "@/components/ui/AppSwitch.vue";
import AppModal from "@/components/ui/AppModal.vue";
import { useAppStore } from "@/stores/app";
import * as api from "@/services/bridge";
import type { Settings, ServerTestResult, UpdateInfo } from "@/types";

const store = useAppStore();

type Section = "general" | "server" | "appearance" | "network" | "update";
const section = ref<Section>("general");

const sections: Array<{ id: Section; label: string; icon: unknown }> = [
  { id: "general", label: "常规", icon: Settings2 },
  { id: "server", label: "服务器", icon: Server },
  { id: "appearance", label: "外观", icon: Palette },
  { id: "network", label: "网络", icon: Network },
  { id: "update", label: "更新", icon: DownloadCloud },
];

// ---------------- 本地草稿 ----------------
// 用草稿而不是直接改 store，避免每次切换开关都触发一次写盘 + 事件风暴。
const draft = reactive<Settings>({
  device: "",
  name: "",
  nets: [],
  autostart: false,
  minimize_to_tray: true,
  close_action: "tray",
  auto_connect: true,
  animations: true,
  server: "",
  backup_servers: [],
  udp_port: 0,
  tcp_fallback: true,
  theme: "system",
  auto_check_update: true,
  server_fingerprint: "",
  forward_secrecy: true,
});

const dirty = ref(false);
const saving = ref(false);

function fillFrom(s: Settings) {
  Object.assign(draft, JSON.parse(JSON.stringify(s)) as Settings);
  dirty.value = false;
}

onMounted(async () => {
  const s = await store.guard(() => api.getSettings());
  if (s) {
    store.settings = s;
    fillFrom(s);
  }
  const realAutostart = await api.getAutostart().catch(() => null);
  if (realAutostart !== null) draft.autostart = realAutostart;
});

watch(
  () => draft,
  () => {
    dirty.value = true;
  },
  { deep: true },
);

async function save() {
  saving.value = true;
  const s = await store.guard(() => api.saveSettings({ ...draft }));
  saving.value = false;
  if (s) {
    store.settings = s;
    fillFrom(s);
    store.toast("ok", "设置已保存");
  }
}

function reset() {
  if (store.settings) fillFrom(store.settings);
}

// ---------------- 服务器 ----------------
const testing = ref(false);
const testResult = ref<ServerTestResult | null>(null);

async function testPrimary() {
  if (!draft.server.trim()) {
    store.toast("err", "请先填写服务器地址");
    return;
  }
  testing.value = true;
  testResult.value = null;
  const r = await store.guard(() => api.testServer(draft.server.trim()));
  testing.value = false;
  if (r) testResult.value = r;
}

/** UDP 端口在设置里是数字，输入框只认字符串，这里做双向转换。 */
const udpPortStr = computed({
  get: () => (draft.udp_port === 0 ? "" : String(draft.udp_port)),
  set: (v: string) => {
    const n = parseInt(v.replace(/\D/g, ""), 10);
    draft.udp_port = Number.isFinite(n) && n >= 0 && n <= 65535 ? n : 0;
  },
});

const newBackup = ref("");
function addBackup() {
  const v = newBackup.value.trim();
  if (!v) return;
  if (!/^.+:\d+$/.test(v)) {
    store.toast("err", "格式应为 host:port");
    return;
  }
  if (v === draft.server) {
    store.toast("err", "与主服务器相同");
    return;
  }
  if (draft.backup_servers.includes(v)) {
    store.toast("err", "已存在");
    return;
  }
  draft.backup_servers.push(v);
  newBackup.value = "";
}

function removeBackup(i: number) {
  draft.backup_servers.splice(i, 1);
}

function promoteBackup(i: number) {
  const v = draft.backup_servers[i];
  if (!v) return;
  const old = draft.server;
  draft.server = v;
  draft.backup_servers.splice(i, 1);
  if (old) draft.backup_servers.push(old);
  store.toast("info", "已切换，点击「保存设置」生效");
}

/** 清除已固定的服务端指纹：下次连接重新走 TOFU。 */
function clearFingerprint() {
  draft.server_fingerprint = "";
  // 只清草稿不够——指纹是写进配置的，这里同时落盘，避免用户忘了点保存
  api
    .saveSettings({ ...draft })
    .then((s) => {
      store.settings = s;
      fillFrom(s);
      store.toast("ok", "已清除服务端指纹，下次连接会重新记录");
    })
    .catch(() => store.toast("err", "清除失败"));
}

// ---------------- 外观 ----------------
const themes = [
  { id: "system", label: "跟随系统" },
  { id: "light", label: "浅色" },
  { id: "dark", label: "深色" },
] as const;

// 主题与动画立即生效（预览），保存后写盘
watch(
  () => draft.theme,
  (t) => {
    document.documentElement.dataset.theme =
      t === "system"
        ? window.matchMedia("(prefers-color-scheme: light)").matches
          ? "light"
          : "dark"
        : t;
  },
);
watch(
  () => draft.animations,
  (on) => {
    document.documentElement.dataset.reducedMotion = String(
      !on || store.reducedMotionOS,
    );
  },
);

// ---------------- 网络诊断 ----------------
const diaging = ref(false);
async function runDiag() {
  diaging.value = true;
  const p = await store.guard(() => api.runDiagnostics());
  diaging.value = false;
  if (p) {
    store.toast("ok", `诊断报告：${p}`);
    api.revealPath(p).catch(() => {});
  }
}

// ---------------- 更新 ----------------
const checking = ref(false);
const update = ref<UpdateInfo | null>(null);
const installing = ref(false);

async function doCheck() {
  checking.value = true;
  const r = await store.guard(() => api.checkUpdate());
  checking.value = false;
  if (r) {
    update.value = r;
    if (r.update_disabled) {
      store.toast("info", "未配置更新源（VEYRA_UPDATE_BASE），已跳过检查");
    } else if (r.available) {
      store.toast("info", `发现新版本 ${r.latest}`);
    } else {
      store.toast("ok", "当前已是最新版本");
    }
  }
}

async function doInstall() {
  if (!update.value) return;
  installing.value = true;
  const p = await store.guard(() => api.installUpdate(update.value!));
  installing.value = false;
  if (p) store.toast("ok", `安装包已下载并启动：${p}`);
}

// 确认框：清空所有网络
const confirmWipe = ref(false);
async function wipeNets() {
  confirmWipe.value = false;
  const list = [...draft.nets];
  for (const n of list) {
    await api.forgetNetwork(n.net).catch(() => {});
  }
  await store.refreshNetworks();
  store.toast("ok", "已清空本地网络记录");
}

const versionText = computed(() => store.version?.version ?? "—");
const archText = computed(() => store.version?.arch ?? "—");
</script>

<template>
  <div class="view">
    <header class="head">
      <div>
        <h1 class="head__title">设置</h1>
        <p class="head__sub">修改后会立即保存到本机配置文件</p>
      </div>
      <div class="head__actions">
        <AppButton v-if="dirty" variant="ghost" size="sm" :disabled="saving" @click="reset">
          放弃修改
        </AppButton>
        <AppButton
          variant="primary"
          size="sm"
          :loading="saving"
          :disabled="!dirty"
          @click="save"
        >
          <template #icon><Check :size="13" /></template>
          保存设置
        </AppButton>
      </div>
    </header>

    <div class="layout">
      <!-- 子导航 -->
      <nav class="subnav">
        <button
          v-for="s in sections"
          :key="s.id"
          class="subnav__item"
          :class="{ 'subnav__item--on': section === s.id }"
          type="button"
          @click="section = s.id"
        >
          <component :is="s.icon" :size="14" />
          {{ s.label }}
        </button>
      </nav>

      <!-- 面板 -->
      <div class="panels">
        <!-- ============ 常规 ============ -->
        <template v-if="section === 'general'">
          <AppCard>
            <template #title>启动与运行</template>
            <div class="rows">
              <AppSwitch
                v-model="draft.autostart"
                label="开机自动启动"
                description="写入当前用户的启动项（HKCU Run），不需要管理员权限，不会弹 UAC。"
              />
              <AppSwitch
                v-model="draft.minimize_to_tray"
                label="开机启动时不显示窗口"
                description="开机自启时静默进入托盘，需要时再点开。"
              />
              <AppSwitch
                v-model="draft.auto_connect"
                label="启动时自动连接已保存的网络"
                description="仅对已保存密码的网络生效。"
              />
            </div>
          </AppCard>

          <AppCard>
            <template #title>关闭窗口时</template>
            <div class="rows">
              <div class="radio-row">
                <label class="radio" :class="{ 'radio--on': draft.close_action === 'tray' }">
                  <input v-model="draft.close_action" type="radio" value="tray" />
                  <span class="radio__dot" />
                  <span>
                    <strong>最小化到托盘</strong>
                    <em>网络保持连接，点托盘图标可恢复窗口。</em>
                  </span>
                </label>
                <label class="radio" :class="{ 'radio--on': draft.close_action === 'exit' }">
                  <input v-model="draft.close_action" type="radio" value="exit" />
                  <span class="radio__dot" />
                  <span>
                    <strong>退出程序</strong>
                    <em>会先断开所有网络并删除虚拟网卡再退出。</em>
                  </span>
                </label>
              </div>
            </div>
          </AppCard>

          <AppCard>
            <template #title>本机身份</template>
            <div class="rows">
              <AppInput
                v-model="draft.name"
                label="显示名"
                hint="同一网络里的其他人看到的名字。"
                :maxlength="32"
              />
              <div class="field-readonly">
                <span class="field-readonly__label">设备码</span>
                <span class="mono selectable">{{ draft.device || "—" }}</span>
                <span class="field-readonly__hint">
                  由设备 Ed25519 公钥派生，不可修改、不可转移。
                </span>
              </div>
            </div>
          </AppCard>
        </template>

        <!-- ============ 服务器 ============ -->
        <template v-else-if="section === 'server'">
          <AppCard>
            <template #title>主服务器</template>
            <div class="rows">
              <AppInput
                v-model="draft.server"
                label="地址"
                placeholder="vpn.example.com:7777"
                mono
                hint="所有成员必须使用同一个服务器。留空则无法连接。"
              />
              <div class="inline-actions">
                <AppButton variant="subtle" size="sm" :loading="testing" @click="testPrimary">
                  测试 TCP 连通性
                </AppButton>
              </div>

              <div v-if="testResult" class="testout" :class="testResult.tcp_ok ? 'testout--ok' : 'testout--err'">
                <template v-if="testResult.tcp_ok">
                  <Check :size="13" />
                  TCP 可达，{{ testResult.latency_ms }} ms
                </template>
                <template v-else>
                  <TriangleAlert :size="13" />
                  {{ testResult.error ?? "TCP 不可达" }}
                </template>
              </div>

              <p class="fineprint">
                注意：这里只能测 TCP 回退通道。Veyra 组网主要走 UDP，
                UDP 无法通过「连一下」判断存活——真正是否可用要看总览页的连接状态。
              </p>
            </div>
          </AppCard>

          <AppCard>
            <template #title>
              备用服务器
              <span class="count">{{ draft.backup_servers.length }}</span>
            </template>
            <div class="rows">
              <div v-if="draft.backup_servers.length === 0" class="hintbox">
                没有备用服务器。主服务器不可用时，可以在这里预存几个地址并一键切换。
              </div>
              <ul v-else class="srvlist">
                <li v-for="(b, i) in draft.backup_servers" :key="b" class="srvrow">
                  <span class="mono selectable ellipsis">{{ b }}</span>
                  <div class="srvrow__act">
                    <AppButton variant="ghost" size="sm" @click="promoteBackup(i)">
                      <template #icon><Zap :size="12" /></template>
                      设为主服务器
                    </AppButton>
                    <AppButton variant="ghost" size="sm" icon-only @click="removeBackup(i)">
                      <template #icon><Trash2 :size="12" /></template>
                    </AppButton>
                  </div>
                </li>
              </ul>

              <div class="addrow">
                <AppInput
                  v-model="newBackup"
                  placeholder="host:port"
                  mono
                  @enter="addBackup"
                />
                <AppButton variant="subtle" size="md" @click="addBackup">
                  <template #icon><Plus :size="13" /></template>
                  添加
                </AppButton>
              </div>
            </div>
          </AppCard>

          <AppCard>
            <template #title>传输</template>
            <div class="rows">
              <AppInput
                v-model="udpPortStr"
                label="固定本地 UDP 端口"
                hint="0 = 自动分配（推荐）。仅在只连一个网络且需要配合防火墙规则时设置。"
              />
              <p class="fineprint">
                多个网络同时连接时会各自使用独立端口，此设置只对第一个连接生效。
              </p>
            </div>
          </AppCard>

          <AppCard>
            <template #title>
              <ShieldCheck :size="14" />
              安全
            </template>
            <div class="rows">
              <AppSwitch
                v-model="draft.forward_secrecy"
                label="启用前向保密"
                description="与对端协商仅本次会话有效的密钥。服务端不支持时自动降级并记录日志；旧对端不受影响。"
              />

              <div class="fact">
                <div class="fact__k">服务端指纹</div>
                <div class="fact__v">
                  <span v-if="draft.server_fingerprint" class="mono fp-full">
                    {{ draft.server_fingerprint }}
                  </span>
                  <span v-else class="text-faint">
                    尚未记录。下次连接成功后会写入，之后指纹变化将拒绝连接。
                  </span>
                </div>
              </div>
              <div v-if="draft.server_fingerprint" class="inline-actions">
                <AppButton variant="subtle" size="sm" @click="clearFingerprint">
                  <template #icon><Trash2 :size="13" /></template>
                  清除已固定指纹
                </AppButton>
              </div>

              <p class="fineprint">
                指纹是服务端 Ed25519 公钥的摘要。服务端重装或换机后指纹会变，
                此时需要清除旧指纹再连接——这正是防止被冒充的关键。
              </p>
            </div>
          </AppCard>
        </template>

        <!-- ============ 外观 ============ -->
        <template v-else-if="section === 'appearance'">
          <AppCard>
            <template #title>主题</template>
            <div class="rows">
              <div class="segmented">
                <button
                  v-for="t in themes"
                  :key="t.id"
                  class="segmented__item"
                  :class="{ 'segmented__item--on': draft.theme === t.id }"
                  type="button"
                  @click="draft.theme = t.id"
                >
                  {{ t.label }}
                </button>
              </div>
              <p class="fineprint">
                「跟随系统」会读取 Windows 的应用模式设置，切换时界面自动跟随。
              </p>
            </div>
          </AppCard>

          <AppCard>
            <template #title>动效</template>
            <div class="rows">
              <AppSwitch
                v-model="draft.animations"
                label="启用界面动画"
                description="页面切换、弹窗与状态指示器的过渡效果。"
              />
              <div v-if="store.reducedMotionOS" class="hintbox hintbox--warn">
                系统已开启「减少动画效果」，界面动画已被强制关闭（这是无障碍设置，程序不覆盖它）。
              </div>
            </div>
          </AppCard>
        </template>

        <!-- ============ 网络 ============ -->
        <template v-else-if="section === 'network'">
          <AppCard>
            <template #title>连接行为</template>
            <div class="rows">
              <div class="fact">
                <div class="fact__k">自动重连</div>
                <div class="fact__v">
                  引擎内置，始终开启。注册失败后每 2 秒重试一次；遇到密码错误、
                  被移出、时钟偏差这类「重试也不会好」的错误会停止重试并显示原因。
                </div>
              </div>
              <div class="fact">
                <div class="fact__k">链路选择</div>
                <div class="fact__v">
                  局域网直连 → 公网打洞 → 服务端中继 → TCP 回退，按此顺序自动选择，
                  无需手动配置。
                </div>
              </div>
              <div class="fact">
                <div class="fact__k">中继限速</div>
                <div class="fact__v">
                  这是<b>服务端</b>参数（<code>relay_mbps</code>），由服务器管理员配置，
                  客户端无法修改。
                </div>
              </div>
            </div>
          </AppCard>

          <AppCard>
            <template #title>诊断</template>
            <div class="rows">
              <p class="fineprint">
                生成一份包含系统信息、网卡状态、路由、驱动版本与各网络运行快照的报告，
                用于排查连不上、IP 异常等问题。报告中不含密码与密钥。
              </p>
              <div class="inline-actions">
                <AppButton variant="subtle" size="sm" :loading="diaging" @click="runDiag">
                  <template #icon><Activity :size="13" /></template>
                  生成诊断报告
                </AppButton>
                <AppButton
                  variant="ghost"
                  size="sm"
                  @click="api.exportLogs().then(p => { store.toast('ok', '已导出：' + p); api.revealPath(p) })"
                >
                  <template #icon><FolderSearch :size="13" /></template>
                  导出日志
                </AppButton>
              </div>
            </div>
          </AppCard>

          <AppCard>
            <template #title>本机网络记录</template>
            <div class="rows">
              <p class="fineprint">
                清空后需要重新输入网络名与密码才能加入。服务端的网络与设备不会受影响。
              </p>
              <div class="inline-actions">
                <AppButton variant="danger" size="sm" @click="confirmWipe = true">
                  <template #icon><Trash2 :size="13" /></template>
                  清空所有本地网络记录
                </AppButton>
              </div>
            </div>
          </AppCard>
        </template>

        <!-- ============ 更新 ============ -->
        <template v-else>
          <AppCard>
            <template #title>版本</template>
            <div class="rows">
              <div class="fact">
                <div class="fact__k">当前版本</div>
                <div class="fact__v mono">{{ versionText }} · {{ archText }}</div>
              </div>
              <div class="fact">
                <div class="fact__k">协议</div>
                <div class="fact__v mono">
                  控制面 v{{ store.version?.protocol ?? "—" }} ·
                  KDF v{{ store.version?.kdf_version ?? "—" }} ·
                  前向保密 v{{ store.version?.fs_version ?? "—" }}
                </div>
              </div>

              <div class="inline-actions">
                <AppButton variant="subtle" size="sm" :loading="checking" @click="doCheck">
                  <template #icon><DownloadCloud :size="13" /></template>
                  检查更新
                </AppButton>
              </div>

              <div v-if="update" class="updbox">
                <template v-if="update.update_disabled">
                  <div class="updbox__title">未启用自动更新</div>
                  <p class="updbox__text">
                    Veyra 不内置任何更新站点。部署方设置了
                    <code>VEYRA_UPDATE_BASE</code> 环境变量后才会启用检查。
                  </p>
                </template>
                <template v-else-if="update.available">
                  <div class="updbox__title">发现新版本 {{ update.latest }}</div>
                  <p v-if="update.notes" class="updbox__text">{{ update.notes }}</p>
                  <p v-if="update.size" class="updbox__text text-faint">
                    安装包 {{ (update.size / 1024 / 1024).toFixed(1) }} MB
                  </p>
                  <AppButton
                    variant="primary"
                    size="sm"
                    :loading="installing"
                    @click="doInstall"
                  >
                    下载并安装
                  </AppButton>
                </template>
                <template v-else>
                  <div class="updbox__title">已是最新版本</div>
                  <p class="updbox__text">{{ update.notes }}</p>
                </template>
              </div>
            </div>
          </AppCard>

          <AppCard>
            <template #title>自动检查</template>
            <div class="rows">
              <AppSwitch
                v-model="draft.auto_check_update"
                label="启动时自动检查更新"
                description="仅在配置了更新源时生效。"
              />
            </div>
          </AppCard>
        </template>
      </div>
    </div>

    <AppModal
      :open="confirmWipe"
      title="清空所有本地网络记录"
      :width="420"
      @close="confirmWipe = false"
    >
      <p class="confirm-text">将删除本机保存的全部网络名、密码与网卡绑定记录。</p>
      <p class="confirm-hint">服务端的网络不会受影响，但你需要重新输入密码才能加入。</p>
      <template #footer>
        <AppButton variant="ghost" @click="confirmWipe = false">取消</AppButton>
        <AppButton variant="danger" @click="wipeNets">清空</AppButton>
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

.layout {
  display: grid;
  grid-template-columns: 150px minmax(0, 1fr);
  gap: var(--sp-5);
  align-items: start;
}

.subnav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  position: sticky;
  top: 0;
}

.subnav__item {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 32px;
  padding: 0 10px;
  border-radius: var(--r-md);
  font-size: var(--fs-12);
  color: var(--text-dim);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}
.subnav__item:hover {
  background: var(--surface-hover);
  color: var(--text);
}
.subnav__item--on {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 500;
}

.panels {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  min-width: 0;
}

.rows {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.count {
  margin-left: 4px;
  font-size: var(--fs-11);
  color: var(--text-faint);
  font-weight: 400;
}

/* ---------- 单选 ---------- */
.radio-row {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.radio {
  display: flex;
  align-items: flex-start;
  gap: var(--sp-2);
  padding: 10px var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  cursor: pointer;
  transition:
    border-color var(--dur-fast) var(--ease),
    background var(--dur-fast) var(--ease);
}
.radio:hover {
  background: var(--surface-2);
}
.radio--on {
  border-color: var(--accent);
  background: var(--accent-softer);
}
.radio input {
  display: none;
}
.radio__dot {
  flex: none;
  width: 14px;
  height: 14px;
  margin-top: 2px;
  border-radius: 50%;
  border: 1.5px solid var(--border-strong);
  transition: border-color var(--dur-fast) var(--ease);
}
.radio--on .radio__dot {
  border-color: var(--accent);
  border-width: 4px;
}
.radio strong {
  display: block;
  font-size: var(--fs-12);
  font-weight: 500;
  color: var(--text);
}
.radio em {
  display: block;
  margin-top: 2px;
  font-size: var(--fs-11);
  font-style: normal;
  color: var(--text-faint);
  line-height: 1.5;
}

/* ---------- 只读字段 ---------- */
.field-readonly {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.field-readonly__label {
  font-size: var(--fs-12);
  font-weight: 500;
  color: var(--text-dim);
}
.field-readonly span.mono {
  font-size: var(--fs-12);
  color: var(--text);
  padding: 7px 10px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
}
.field-readonly__hint {
  font-size: var(--fs-11);
  color: var(--text-faint);
}

/* ---------- 服务器 ---------- */
.inline-actions {
  display: flex;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.testout {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px var(--sp-3);
  border-radius: var(--r-md);
  font-size: var(--fs-12);
}
.testout--ok {
  background: var(--success-soft);
  color: var(--success);
}
.testout--err {
  background: var(--danger-soft);
  color: var(--danger);
}

.fp-full {
  display: block;
  word-break: break-all;
  font-size: var(--fs-11);
  line-height: 1.5;
  color: var(--text);
}

.fineprint {
  font-size: var(--fs-11);
  color: var(--text-faint);
  line-height: 1.6;
}
.fineprint code,
.fact__v code {
  font-family: var(--font-mono);
  font-size: 0.95em;
  padding: 1px 4px;
  border-radius: 3px;
  background: var(--surface-2);
}

.hintbox {
  padding: 9px var(--sp-3);
  border-radius: var(--r-md);
  background: var(--surface-2);
  font-size: var(--fs-11);
  color: var(--text-dim);
  line-height: 1.55;
}
.hintbox--warn {
  background: var(--warning-soft);
  color: var(--warning);
}

.srvlist {
  list-style: none;
  margin: 0;
  padding: 0;
}
.srvrow {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  padding: 7px 0;
  font-size: var(--fs-12);
}
.srvrow + .srvrow {
  border-top: 1px solid var(--border);
}
.srvrow__act {
  display: flex;
  gap: var(--sp-2);
  flex: none;
}

.addrow {
  display: flex;
  gap: var(--sp-2);
  align-items: flex-end;
}
.addrow > :first-child {
  flex: 1;
}

/* ---------- 分段控件 ---------- */
.segmented {
  display: inline-flex;
  padding: 3px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  gap: 2px;
  align-self: flex-start;
}
.segmented__item {
  height: 26px;
  padding: 0 14px;
  border-radius: var(--r-sm);
  font-size: var(--fs-12);
  color: var(--text-dim);
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease);
}
.segmented__item:hover {
  color: var(--text);
}
.segmented__item--on {
  background: var(--bg-elev);
  color: var(--text);
  box-shadow: var(--shadow-sm);
}

/* ---------- 事实展示 ---------- */
.fact {
  display: flex;
  gap: var(--sp-4);
  padding: 8px 0;
  font-size: var(--fs-12);
}
.fact + .fact {
  border-top: 1px solid var(--border);
}
.fact__k {
  flex: none;
  width: 74px;
  color: var(--text-faint);
}
.fact__v {
  flex: 1;
  min-width: 0;
  color: var(--text-dim);
  line-height: 1.6;
}

/* ---------- 更新 ---------- */
.updbox {
  padding: var(--sp-3);
  border-radius: var(--r-md);
  background: var(--surface-2);
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  align-items: flex-start;
}
.updbox__title {
  font-size: var(--fs-13);
  font-weight: 600;
}
.updbox__text {
  font-size: var(--fs-11);
  color: var(--text-dim);
  line-height: 1.6;
  white-space: pre-wrap;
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

@media (max-width: 960px) {
  .layout {
    grid-template-columns: 1fr;
  }
  .subnav {
    flex-direction: row;
    flex-wrap: wrap;
    position: static;
  }
}
</style>
