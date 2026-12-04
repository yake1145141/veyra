<script setup lang="ts">
import { CheckCircle2, Info, XCircle, X } from "@lucide/vue";
import { useAppStore } from "@/stores/app";

const store = useAppStore();

const iconOf = {
  ok: CheckCircle2,
  err: XCircle,
  info: Info,
} as const;
</script>

<template>
  <Teleport to="body">
    <div class="toasts">
      <TransitionGroup name="toast">
        <div
          v-for="t in store.toasts"
          :key="t.id"
          class="toast"
          :class="`toast--${t.kind}`"
          role="status"
        >
          <component :is="iconOf[t.kind]" :size="15" class="toast__icon" />
          <span class="toast__text">{{ t.text }}</span>
          <button class="toast__close" type="button" @click="store.dismissToast(t.id)">
            <X :size="13" />
          </button>
        </div>
      </TransitionGroup>
    </div>
  </Teleport>
</template>

<style scoped>
.toasts {
  position: fixed;
  right: var(--sp-5);
  bottom: var(--sp-5);
  z-index: var(--z-toast);
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  max-width: 380px;
  pointer-events: none;
}

.toast {
  pointer-events: auto;
  display: flex;
  align-items: flex-start;
  gap: var(--sp-2);
  padding: 10px var(--sp-3);
  border-radius: var(--r-md);
  background: var(--bg-elev);
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow-md);
  font-size: var(--fs-12);
  line-height: 1.45;
  color: var(--text);
}

.toast__icon {
  flex: none;
  margin-top: 1px;
}

.toast--ok .toast__icon {
  color: var(--success);
}
.toast--err .toast__icon {
  color: var(--danger);
}
.toast--info .toast__icon {
  color: var(--accent);
}

/* 左侧色条：一眼分辨严重程度，又不喧宾夺主 */
.toast--err {
  border-left: 2px solid var(--danger);
}
.toast--ok {
  border-left: 2px solid var(--success);
}
.toast--info {
  border-left: 2px solid var(--accent);
}

.toast__text {
  flex: 1;
  min-width: 0;
  word-break: break-word;
  user-select: text;
}

.toast__close {
  flex: none;
  color: var(--text-faint);
  padding: 1px;
  border-radius: var(--r-sm);
  transition: color var(--dur-fast) var(--ease);
}
.toast__close:hover {
  color: var(--text);
}
</style>
