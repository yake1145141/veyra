<script setup lang="ts">
withDefaults(
  defineProps<{
    /** 无内边距，用于表格等需要贴边的场景 */
    flush?: boolean;
    /** 悬停时轻微抬起（可点击卡片用） */
    interactive?: boolean;
  }>(),
  { flush: false, interactive: false },
);
</script>

<template>
  <div class="card" :class="{ 'card--flush': flush, 'card--interactive': interactive }">
    <header v-if="$slots.title || $slots.actions" class="card__head">
      <div class="card__title">
        <slot name="title" />
      </div>
      <div class="card__actions">
        <slot name="actions" />
      </div>
    </header>
    <div class="card__body" :class="{ 'card__body--flush': flush }">
      <slot />
    </div>
  </div>
</template>

<style scoped>
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--r-lg);
  /* 边框 + 极轻阴影：靠层次而不是重描边区分区域 */
  box-shadow: var(--shadow-sm);
  overflow: hidden;
  transition:
    border-color var(--dur) var(--ease),
    background var(--dur) var(--ease),
    box-shadow var(--dur) var(--ease);
}

.card--interactive:hover {
  border-color: var(--border-strong);
  box-shadow: var(--shadow-md);
}

.card__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  padding: var(--sp-3) var(--sp-4);
  border-bottom: 1px solid var(--border);
  min-height: 46px;
}

.card__title {
  font-size: var(--fs-13);
  font-weight: 600;
  color: var(--text);
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  min-width: 0;
}

.card__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.card__body {
  padding: var(--sp-4);
}

.card__body--flush {
  padding: 0;
}
</style>
