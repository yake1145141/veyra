<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    modelValue: boolean;
    disabled?: boolean;
    label?: string;
    description?: string;
  }>(),
  { disabled: false, label: "", description: "" },
);

const emit = defineEmits<{ "update:modelValue": [v: boolean] }>();

function toggle() {
  if (props.disabled) return;
  emit("update:modelValue", !props.modelValue);
}
</script>

<template>
  <div class="sw-row" :class="{ 'sw-row--disabled': disabled }">
    <div v-if="label || description" class="sw-text">
      <div v-if="label" class="sw-label">{{ label }}</div>
      <div v-if="description" class="sw-desc">{{ description }}</div>
    </div>
    <button
      class="sw"
      :class="{ 'sw--on': modelValue }"
      type="button"
      role="switch"
      :aria-checked="modelValue"
      :disabled="disabled"
      @click="toggle"
    >
      <span class="sw__knob" />
    </button>
  </div>
</template>

<style scoped>
.sw-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-4);
  min-height: 34px;
}

.sw-row--disabled {
  opacity: 0.5;
}

.sw-text {
  min-width: 0;
}

.sw-label {
  font-size: var(--fs-13);
  color: var(--text);
}

.sw-desc {
  font-size: var(--fs-11);
  color: var(--text-faint);
  margin-top: 2px;
  line-height: 1.45;
}

.sw {
  position: relative;
  flex: none;
  width: 40px;
  height: 22px;
  border-radius: var(--r-full);
  background: var(--surface-active);
  border: 1px solid var(--border);
  transition:
    background var(--dur) var(--ease),
    border-color var(--dur) var(--ease);
}

.sw--on {
  background: var(--accent);
  border-color: transparent;
}

.sw__knob {
  position: absolute;
  top: 50%;
  left: 2px;
  width: 16px;
  height: 16px;
  margin-top: -8px;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.35);
  transition: transform var(--dur) var(--ease-out);
}

.sw--on .sw__knob {
  transform: translateX(18px);
}

.sw:not(:disabled):hover {
  border-color: var(--border-strong);
}
</style>
