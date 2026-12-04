/**
 * 主题控制。
 *
 * 三种模式：跟随系统 / 浅色 / 深色。
 * 「跟随系统」用 `prefers-color-scheme`，WebView2 会跟随 Windows 的应用模式。
 */
import { onBeforeUnmount, onMounted, ref } from "vue";
import type { Settings } from "@/types";

type ThemeSetting = Settings["theme"];

const current = ref<"light" | "dark">("dark");
let mql: MediaQueryList | null = null;

function applyResolved(resolved: "light" | "dark") {
  current.value = resolved;
  document.documentElement.dataset.theme = resolved;
}

function resolve(mode: ThemeSetting): "light" | "dark" {
  if (mode === "light" || mode === "dark") return mode;
  // 跟随系统
  return window.matchMedia("(prefers-color-scheme: light)").matches
    ? "light"
    : "dark";
}

/** 应用主题设置。设置页改动后调用。 */
export function applyTheme(mode: ThemeSetting) {
  applyResolved(resolve(mode));
}

/** 应用「减少动态效果」。 */
export function applyReducedMotion(reduced: boolean) {
  document.documentElement.dataset.reducedMotion = reduced ? "true" : "false";
}

/** 在根组件里调用一次：监听系统主题变化。 */
export function useSystemThemeWatch(getMode: () => ThemeSetting) {
  const onChange = () => {
    if (getMode() === "system") applyResolved(resolve("system"));
  };

  onMounted(() => {
    mql = window.matchMedia("(prefers-color-scheme: light)");
    mql.addEventListener("change", onChange);
  });

  onBeforeUnmount(() => {
    mql?.removeEventListener("change", onChange);
  });
}
