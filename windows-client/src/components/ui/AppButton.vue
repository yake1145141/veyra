<script setup lang="ts">
import { computed } from "vue";

const props = withDefaults(
  defineProps<{
    variant?: "primary" | "ghost" | "subtle" | "danger" | "success";
    size?: "sm" | "md" | "lg";
    loading?: boolean;
    disabled?: boolean;
    block?: boolean;
    /** 纯图标按钮：去掉左右内边距，做成正方形 */
    iconOnly?: boolean;
  }>(),
  {
    variant: "subtle",
    size: "md",
    loading: false,
    disabled: false,
    block: false,
    iconOnly: false,
  },
);

const isDisabled = computed(() => props.disabled || props.loading);
</script>

<template>
  <button
    class="btn"
    :class="[
      `btn--${variant}`,
      `btn--${size}`,
      { 'btn--block': block, 'btn--icon': iconOnly, 'btn--loading': loading },
    ]"
    :disabled="isDisabled"
    type="button"
  >
    <span v-if="loading" class="btn__spinner" aria-hidden="true" />
    <slot v-else name="icon" />
    <span v-if="!iconOnly" class="btn__label"><slot /></span>
  </button>
</template>

<style scoped>
.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: var(--sp-2);
  border-radius: var(--r-md);
  font-weight: 500;
  white-space: nowrap;
  transition:
    background var(--dur-fast) var(--ease),
    color var(--dur-fast) var(--ease),
    border-color var(--dur-fast) var(--ease),
    transform var(--dur-fast) var(--ease),
    box-shadow var(--dur-fast) var(--ease);
  border: 1px solid transparent;
  position: relative;
}

.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

/* 按压时轻微下沉，是「物理感」而不是夸张缩放 */
.btn:not(:disabled):active {
  transform: translateY(0.5px) scale(0.994);
}

/* ---------- 尺寸 ---------- */
.btn--sm {
  height: 28px;
  padding: 0 10px;
  font-size: var(--fs-12);
}
.btn--md {
  height: 34px;
  padding: 0 14px;
  font-size: var(--fs-13);
}
.btn--lg {
  height: 42px;
  padding: 0 20px;
  font-size: var(--fs-14);
}
.btn--block {
  width: 100%;
}
.btn--icon {
  padding: 0;
  width: 34px;
}
.btn--icon.btn--sm {
  width: 28px;
}
.btn--icon.btn--lg {
  width: 42px;
}

/* ---------- 变体 ---------- */
.btn--primary {
  background: var(--accent);
  color: #fff;
  box-shadow: var(--shadow-sm);
}
.btn--primary:not(:disabled):hover {
  background: var(--accent-hover);
}

.btn--success {
  background: var(--success);
  color: #06160e;
  font-weight: 600;
}
.btn--success:not(:disabled):hover {
  filter: brightness(1.08);
}

.btn--danger {
  background: var(--danger-soft);
  color: var(--danger);
  border-color: transparent;
}
.btn--danger:not(:disabled):hover {
  background: var(--danger);
  color: #fff;
}

.btn--subtle {
  background: var(--surface-2);
  color: var(--text);
  border-color: var(--border);
}
.btn--subtle:not(:disabled):hover {
  background: var(--surface-hover);
  border-color: var(--border-strong);
}

.btn--ghost {
  background: transparent;
  color: var(--text-dim);
}
.btn--ghost:not(:disabled):hover {
  background: var(--surface-hover);
  color: var(--text);
}

/* ---------- 加载态 ---------- */
.btn__spinner {
  width: 14px;
  height: 14px;
  border-radius: 50%;
  border: 2px solid currentColor;
  border-right-color: transparent;
  animation: veyra-spin 620ms linear infinite;
}

/* 动画关闭时不要转圈，改成静态提示 */
:global([data-reduced-motion="true"]) .btn__spinner {
  animation: none;
  opacity: 0.7;
}

.btn__label {
  display: inline-flex;
  align-items: center;
}
</style>
