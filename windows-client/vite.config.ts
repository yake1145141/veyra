import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";
import { fileURLToPath, URL } from "node:url";

// Tauri 需要一个固定端口，且不能在端口被占用时静默换端口
// （否则 WebView 会连到一个不存在的地址，表现为白屏）。
export default defineConfig({
  plugins: [vue()],
  // 生产环境用相对路径：Tauri 用自定义协议加载资源，绝对路径 /assets/... 会 404
  base: "./",
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    watch: {
      // 不要监听 Rust 构建目录，否则每次 cargo 编译都会触发前端热重载
      ignored: ["**/src-tauri/**", "**/target/**"],
    },
  },
  build: {
    // 桌面应用不需要兼容老浏览器：WebView2 跟随系统更新
    target: "chrome110",
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
    // 体积控制：依赖拆开，首屏更快
    rollupOptions: {
      output: {
        manualChunks: {
          vue: ["vue", "pinia"],
          icons: ["@lucide/vue"],
        },
      },
    },
  },
});
