<script setup lang="ts">
import { computed, ref } from "vue";

const props = withDefaults(
  defineProps<{
    modelValue: string;
    label?: string;
    hint?: string;
    error?: string | null;
    placeholder?: string;
    /** password 会显示「显示/隐藏」按钮 */
    type?: "text" | "password";
    disabled?: boolean;
    maxlength?: number;
    autofocus?: boolean;
    mono?: boolean;
  }>(),
  {
    label: "",
    hint: "",
    error: null,
    placeholder: "",
    type: "text",
    disabled: false,
    maxlength: 128,
    autofocus: false,
    mono: false,
  },
);

const emit = defineEmits<{
  "update:modelValue": [value: string];
  enter: [];
}>();

const revealed = ref(false);
const focused = ref(false);

const inputType = computed(() =>
  props.type === "password" && !revealed.value ? "password" : "text",
);

function onInput(e: Event) {
  emit("update:modelValue", (e.target as HTMLInputElement).value);
}
</script>

<template>
  <label class="field">
    <span v-if="label" class="field__label">{{ label }}</span>

    <span
      class="field__box"
      :class="{
        'field__box--focus': focused,
        'field__box--error': !!error,
        'field__box--disabled': disabled,
      }"
    >
      <slot name="prefix" />
      <input
        class="field__input"
        :class="{ mono }"
        :type="inputType"
        :value="modelValue"
        :placeholder="placeholder"
        :disabled="disabled"
        :maxlength="maxlength"
        :autofocus="autofocus"
        spellcheck="false"
        autocomplete="off"
        @input="onInput"
        @focus="focused = true"
        @blur="focused = false"
        @keydown.enter="emit('enter')"
      />
      <button
        v-if="type === 'password'"
        class="field__reveal"
        type="button"
        tabindex="-1"
        :title="revealed ? '隐藏' : '显示'"
        @click="revealed = !revealed"
      >
        <slot :name="revealed ? 'eye-off' : 'eye'" />
        <span class="field__reveal-glyph">{{ revealed ? "隐藏" : "显示" }}</span>
      </button>
      <slot name="suffix" />
    </span>

    <span v-if="error" class="field__msg field__msg--error">{{ error }}</span>
    <span v-else-if="hint" class="field__msg">{{ hint }}</span>
  </label>
</template>

<style scoped>
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}

.field__label {
  font-size: var(--fs-12);
  font-weight: 500;
  color: var(--text-dim);
}

.field__box {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  height: 36px;
  padding: 0 10px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  transition:
    border-color var(--dur-fast) var(--ease),
    background var(--dur-fast) var(--ease),
    box-shadow var(--dur-fast) var(--ease);
}

/* 聚焦时只有一圈很淡的光晕，不做夸张的外发光 */
.field__box--focus {
  border-color: var(--accent);
  background: var(--bg-elev);
  box-shadow: 0 0 0 3px var(--accent-softer);
}

.field__box--error {
  border-color: var(--danger);
}
.field__box--error.field__box--focus {
  box-shadow: 0 0 0 3px var(--danger-soft);
}

.field__box--disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.field__input {
  flex: 1;
  min-width: 0;
  height: 100%;
  background: transparent;
  border: none;
  outline: none;
  color: var(--text);
  font-size: var(--fs-13);
}

.field__input.mono {
  font-family: var(--font-mono);
  font-size: var(--fs-12);
}

.field__input::placeholder {
  color: var(--text-faint);
}

.field__reveal {
  display: inline-flex;
  align-items: center;
  color: var(--text-faint);
  font-size: var(--fs-11);
  padding: 2px 4px;
  border-radius: var(--r-sm);
  transition: color var(--dur-fast) var(--ease);
}
.field__reveal:hover {
  color: var(--text);
}
.field__reveal-glyph {
  margin-left: 2px;
}

.field__msg {
  font-size: var(--fs-11);
  color: var(--text-faint);
  line-height: 1.4;
}
.field__msg--error {
  color: var(--danger);
}
</style>
