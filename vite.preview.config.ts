import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";

const r = (p: string) => resolve(__dirname, p);

/** 纯浏览器预览构建：把 Tauri 相关模块替换成内存替身 */
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: [
      { find: /^@\/lib\/api$/, replacement: r("src/preview/api.ts") },
      { find: "@tauri-apps/api/window", replacement: r("src/preview/window.ts") },
      { find: "@tauri-apps/api/event", replacement: r("src/preview/event.ts") },
      { find: "@tauri-apps/plugin-dialog", replacement: r("src/preview/dialog.ts") },
      { find: "@", replacement: r("src") },
    ],
  },
  build: {
    outDir: "preview-dist",
    emptyOutDir: true,
    target: "chrome110",
    rollupOptions: {
      input: { preview: r("preview.html"), lyrics: r("lyrics.html") },
    },
  },
  server: { port: 4180, strictPort: true },
  preview: { port: 4180, strictPort: true },
});
