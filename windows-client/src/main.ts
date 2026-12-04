import { createApp } from "vue";
import { createPinia } from "pinia";
import App from "./App.vue";

import "./styles/tokens.css";
import "./styles/global.css";

const app = createApp(App);
app.use(createPinia());
app.mount("#app");

// 桌面应用里禁用浏览器默认的右键菜单与拖放，
// 避免出现「另存为网页」这类不像桌面软件的菜单。
window.addEventListener("contextmenu", (e) => {
  const t = e.target as HTMLElement | null;
  // 只在输入框里保留系统右键菜单（复制/粘贴）
  if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA")) return;
  e.preventDefault();
});

window.addEventListener("dragover", (e) => e.preventDefault());
window.addEventListener("drop", (e) => e.preventDefault());
