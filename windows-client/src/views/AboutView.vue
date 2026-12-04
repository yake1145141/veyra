<script setup lang="ts">
/**
 * 关于页。
 *
 * 只写真实信息：版本、许可证、真实的开源地址由构建方提供；
 * 没有仓库地址时不显示假链接。
 */
import { computed } from "vue";
import { Code2, Globe, Scale, ShieldCheck, Cpu, FileText } from "@lucide/vue";
import AppCard from "@/components/ui/AppCard.vue";
import { useAppStore } from "@/stores/app";

const store = useAppStore();

const v = computed(() => store.version);
</script>

<template>
  <div class="view">
    <header class="head">
      <div>
        <h1 class="head__title">关于</h1>
        <p class="head__sub">Veyra 是一个可自托管的虚拟局域网工具</p>
      </div>
    </header>

    <!-- 品牌区 -->
    <section class="hero">
      <svg class="hero__mark" viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path
          d="M5 7.6 L12 19 L19 7.6"
          stroke="currentColor"
          stroke-width="1.6"
          stroke-linecap="round"
          stroke-linejoin="round"
        />
        <circle cx="5" cy="7.6" r="2" fill="currentColor" />
        <circle cx="19" cy="7.6" r="2" fill="currentColor" />
        <circle cx="12" cy="19" r="1.6" fill="currentColor" />
      </svg>
      <div class="hero__text">
        <h2 class="hero__name">Veyra</h2>
        <p class="hero__ver mono">
          {{ v?.version ?? "—" }} · {{ v?.arch ?? "—" }}
        </p>
        <p class="hero__tag">
          输入网络名与密码即可组网；服务端完全开源，可自己部署。
        </p>
      </div>
    </section>

    <div class="grid">
      <AppCard>
        <template #title>
          <Cpu :size="14" />
          运行信息
        </template>
        <div class="kv">
          <span class="kv__k">控制面协议</span>
          <span class="kv__v mono">v{{ v?.protocol ?? "—" }}</span>
        </div>
        <div class="kv">
          <span class="kv__k">密钥派生</span>
          <span class="kv__v mono">Argon2id + HKDF v{{ v?.kdf_version ?? "—" }}</span>
        </div>
        <div class="kv">
          <span class="kv__k">前向保密</span>
          <span class="kv__v mono">X25519 · v{{ v?.fs_version ?? "—" }}</span>
        </div>
        <div class="kv">
          <span class="kv__k">数据面</span>
          <span class="kv__v mono">ChaCha20-Poly1305</span>
        </div>
        <div class="kv">
          <span class="kv__k">设备身份</span>
          <span class="kv__v mono">Ed25519</span>
        </div>
      </AppCard>

      <AppCard>
        <template #title>
          <ShieldCheck :size="14" />
          安全边界
        </template>
        <ul class="notes">
          <li>服务端只保存口令校验值，<b>无法解密</b>任何流量。</li>
          <li>数据密钥由你的密码派生，永不离开本机。</li>
          <li>会话密钥每次连接都不同，密码事后泄露也解不开已结束的会话。</li>
          <li>私钥由 Windows DPAPI 保护，绑定当前用户账户。</li>
        </ul>
      </AppCard>
    </div>

    <AppCard>
      <template #title>
        <Scale :size="14" />
        许可证与来源
      </template>
      <div class="kv">
        <span class="kv__k">许可证</span>
        <span class="kv__v">MIT</span>
      </div>
      <div class="kv">
        <span class="kv__k">第三方组件</span>
        <span class="kv__v">Vue / Tauri / Lucide / Rust crates，详见仓库 THIRD_PARTY_LICENSES.md</span>
      </div>
      <div class="kv">
        <span class="kv__k">Wintun</span>
        <span class="kv__v">WireGuard 项目提供，GPL-2.0 / MIT 双许可</span>
      </div>

      <div class="links">
        <span class="linknote">
          <Globe :size="12" />
          客户端不内置任何服务器地址，也不内置更新站点
        </span>
        <span class="linknote">
          <Code2 :size="12" />
          源码与文档随安装包一同分发
        </span>
        <span class="linknote">
          <FileText :size="12" />
          日志与诊断报告可随时导出，不包含密码或密钥
        </span>
      </div>
    </AppCard>
  </div>
</template>

<style scoped>
.head {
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

.hero {
  display: flex;
  align-items: center;
  gap: var(--sp-4);
  padding: var(--sp-5);
  margin-bottom: var(--sp-4);
  border-radius: var(--r-xl);
  background: var(--surface);
  border: 1px solid var(--border);
}

.hero__mark {
  width: 44px;
  height: 44px;
  flex: none;
  color: var(--accent);
}

.hero__name {
  font-size: var(--fs-20);
  font-weight: 600;
  letter-spacing: -0.01em;
}

.hero__ver {
  font-size: var(--fs-12);
  color: var(--text-faint);
  margin-top: 2px;
}

.hero__tag {
  margin-top: var(--sp-2);
  font-size: var(--fs-12);
  color: var(--text-dim);
}

.grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: var(--sp-4);
  margin-bottom: var(--sp-4);
  align-items: start;
}

.kv {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--sp-4);
  padding: 7px 0;
  font-size: var(--fs-12);
}
.kv + .kv {
  border-top: 1px solid var(--border);
}
.kv__k {
  flex: none;
  color: var(--text-faint);
}
.kv__v {
  text-align: right;
  color: var(--text);
  min-width: 0;
  word-break: break-word;
}

.notes {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}
.notes li {
  position: relative;
  padding-left: 14px;
  font-size: var(--fs-12);
  color: var(--text-dim);
  line-height: 1.6;
}
.notes li::before {
  content: "";
  position: absolute;
  left: 2px;
  top: 8px;
  width: 4px;
  height: 4px;
  border-radius: 50%;
  background: var(--success);
}
.notes b {
  color: var(--text);
  font-weight: 600;
}

.links {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-top: var(--sp-3);
  padding-top: var(--sp-3);
  border-top: 1px solid var(--border);
}
.linknote {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: var(--fs-11);
  color: var(--text-faint);
}

@media (max-width: 900px) {
  .grid {
    grid-template-columns: 1fr;
  }
}
</style>
