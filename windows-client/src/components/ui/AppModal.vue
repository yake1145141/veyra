<script setup lang="ts">
import { onBeforeUnmount, onMounted } from "vue";
import { X } from "@lucide/vue";
import AppButton from "./AppButton.vue";

const props = withDefaults(
  defineProps<{
    open: boolean;
    title?: string;
    description?: string;
    /** 面板宽度，px */
    width?: number;
    /** 点击遮罩是否关闭 */
    dismissible?: boolean;
  }>(),
  {
    title: "",
    description: "",
    width: 460,
    dismissible: true,
  },
);

const emit = defineEmits<{ close: [] }>();

function onBackdrop() {
  if (props.dismissible) emit("close");
}

function onKey(e: KeyboardEvent) {
  if (e.key === "Escape" && props.open && props.dismissible) emit("close");
}

onMounted(() => window.addEventListener("keydown", onKey));
onBeforeUnmount(() => window.removeEventListener("keydown", onKey));
</script>

<template>
  <Teleport to="body">
    <Transition name="modal">
      <div v-if="open" class="modal-root" @mousedown.self="onBackdrop">
        <div
          class="modal-panel"
          :style="{ width: width + 'px' }"
          role="dialog"
          aria-modal="true"
        >
          <header class="modal-head">
            <div class="modal-head__text">
              <h2 v-if="title" class="modal-title">{{ title }}</h2>
              <p v-if="description" class="modal-desc">{{ description }}</p>
            </div>
            <AppButton variant="ghost" size="sm" icon-only @click="emit('close')">
              <template #icon><X :size="15" /></template>
            </AppButton>
          </header>

          <div class="modal-body">
            <slot />
          </div>

          <footer v-if="$slots.footer" class="modal-foot">
            <slot name="footer" />
          </footer>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.modal-root {
  position: fixed;
  inset: 0;
  z-index: var(--z-modal);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: var(--sp-6);
  /* 遮罩用半透明深色 + 轻微模糊，突出前景但不做重玻璃拟态 */
  background: rgba(6, 8, 12, 0.55);
  backdrop-filter: blur(3px);
}

[data-theme="light"] .modal-root {
  background: rgba(28, 36, 52, 0.32);
}

.modal-panel {
  max-width: 100%;
  max-height: calc(100vh - 2 * var(--sp-6));
  display: flex;
  flex-direction: column;
  background: var(--bg-elev);
  border: 1px solid var(--border-strong);
  border-radius: var(--r-xl);
  box-shadow: var(--shadow-lg);
  overflow: hidden;
}

.modal-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: var(--sp-4);
  padding: var(--sp-4) var(--sp-5);
  border-bottom: 1px solid var(--border);
}

.modal-head__text {
  min-width: 0;
}

.modal-title {
  font-size: var(--fs-16);
  font-weight: 600;
  letter-spacing: -0.01em;
}

.modal-desc {
  margin-top: 4px;
  font-size: var(--fs-12);
  color: var(--text-dim);
  line-height: 1.5;
}

.modal-body {
  padding: var(--sp-5);
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
}

.modal-foot {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--sp-2);
  padding: var(--sp-3) var(--sp-5);
  border-top: 1px solid var(--border);
  background: var(--surface-2);
}
</style>
