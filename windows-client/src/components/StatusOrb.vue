<script setup lang="ts">
/**
 * 连接状态指示器（总览页的视觉核心）。
 *
 * 用 SVG 描边做进度环而不是 CSS 锥形渐变：描边可控、抗锯齿好、
 * 在缩放与深色背景上都干净。
 *
 * 每种状态只有**一处**动态：连接中是旋转弧，已连接是极慢的呼吸环，
 * 失败是静态。避免「到处都在动」的廉价感。
 */
import { computed } from "vue";
import { Check, Loader, Power, TriangleAlert } from "@lucide/vue";
import type { Phase } from "@/types";

const props = defineProps<{ phase: Phase }>();

const R = 52;
const C = 2 * Math.PI * R;

const meta = computed(() => {
  switch (props.phase) {
    case "connected":
      return { icon: Check, label: "已连接", tone: "ok" as const };
    case "connecting":
      return { icon: Loader, label: "正在连接", tone: "busy" as const };
    case "reconnecting":
      return { icon: Loader, label: "正在重连", tone: "warn" as const };
    case "failed":
      return { icon: TriangleAlert, label: "连接失败", tone: "err" as const };
    default:
      return { icon: Power, label: "未连接", tone: "idle" as const };
  }
});

const spinning = computed(
  () => props.phase === "connecting" || props.phase === "reconnecting",
);

/** 只有「已连接」时有完整圆环，其余状态用不同长度暗示进度 */
const dash = computed(() => {
  switch (props.phase) {
    case "connected":
      return C;
    case "connecting":
      return C * 0.22;
    case "reconnecting":
      return C * 0.34;
    case "failed":
      return C * 0.62;
    default:
      return C * 0.08;
  }
});
</script>

<template>
  <div class="orb" :class="`orb--${meta.tone}`">
    <svg class="orb__ring" viewBox="0 0 120 120" aria-hidden="true">
      <!-- 底环：永远存在，提供稳定的圆形结构 -->
      <circle
        cx="60"
        cy="60"
        :r="R"
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        class="orb__track"
      />
      <!-- 进度环 -->
      <circle
        cx="60"
        cy="60"
        :r="R"
        fill="none"
        stroke="currentColor"
        stroke-width="2.4"
        stroke-linecap="round"
        :stroke-dasharray="`${dash} ${C}`"
        class="orb__arc"
        :class="{ 'orb__arc--spin': spinning }"
      />
    </svg>

    <div class="orb__core">
      <component
        :is="meta.icon"
        :size="26"
        class="orb__icon"
        :class="{ 'orb__icon--spin': spinning }"
        :stroke-width="2"
      />
    </div>

    <div class="orb__label">{{ meta.label }}</div>
  </div>
</template>

<style scoped>
.orb {
  position: relative;
  width: 132px;
  height: 132px;
  flex: none;
  display: grid;
  place-items: center;
  color: var(--text-faint);
}

.orb__ring {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  /* 从 12 点方向开始，进度看起来更自然 */
  transform: rotate(-90deg);
}

.orb__track {
  opacity: 0.16;
}

.orb__arc {
  transition:
    stroke-dasharray var(--dur-slow) var(--ease-out),
    color var(--dur) var(--ease);
}

.orb__core {
  width: 72px;
  height: 72px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--surface-2);
  border: 1px solid var(--border);
  transition:
    background var(--dur) var(--ease),
    border-color var(--dur) var(--ease),
    color var(--dur) var(--ease);
}

.orb__label {
  position: absolute;
  bottom: -2px;
  font-size: var(--fs-11);
  letter-spacing: 0.04em;
  color: var(--text-faint);
  text-transform: none;
}

/* ---------- 状态配色 ---------- */
.orb--ok {
  color: var(--success);
}
.orb--ok .orb__core {
  background: var(--success-soft);
  border-color: transparent;
}
.orb--ok .orb__label {
  color: var(--success);
}

.orb--busy {
  color: var(--accent);
}
.orb--busy .orb__core {
  background: var(--accent-soft);
  border-color: transparent;
}
.orb--busy .orb__label {
  color: var(--accent-text);
}

.orb--warn {
  color: var(--warning);
}
.orb--warn .orb__core {
  background: var(--warning-soft);
  border-color: transparent;
}
.orb--warn .orb__label {
  color: var(--warning);
}

.orb--err {
  color: var(--danger);
}
.orb--err .orb__core {
  background: var(--danger-soft);
  border-color: transparent;
}
.orb--err .orb__label {
  color: var(--danger);
}

.orb--idle .orb__core {
  background: var(--surface-2);
}

/* ---------- 动效 ---------- */

/* 连接中：弧线旋转 */
.orb__arc--spin {
  transform-origin: 60px 60px;
  animation: veyra-spin 1.1s linear infinite;
}

/* 图标也缓慢转，暗示「在处理」而不是卡住 */
.orb__icon--spin {
  animation: veyra-spin 1.6s linear infinite;
}

/* 已连接：极慢的呼吸光晕，只在外圈，不影响内容可读性 */
.orb--ok::after {
  content: "";
  position: absolute;
  inset: 6px;
  border-radius: 50%;
  border: 1px solid var(--success);
  opacity: 0;
  animation: orb-breathe 3.4s var(--ease) infinite;
  pointer-events: none;
}

@keyframes orb-breathe {
  0%,
  100% {
    opacity: 0;
    transform: scale(0.94);
  }
  50% {
    opacity: 0.22;
    transform: scale(1.02);
  }
}

/* 减少动效时全部静止：保留最终视觉，不保留运动 */
:global([data-reduced-motion="true"]) .orb__arc--spin,
:global([data-reduced-motion="true"]) .orb__icon--spin,
:global([data-reduced-motion="true"]) .orb--ok::after {
  animation: none;
}
:global([data-reduced-motion="true"]) .orb--ok::after {
  opacity: 0.14;
  transform: scale(1);
}
</style>
