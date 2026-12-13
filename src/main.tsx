import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles/index.css";

/**
 * 启动期致命错误的兜底显示。
 *
 * 🔴 设计原则：**只有「应用真的起不来」才占满整屏**。
 *    任何一次 Promise reject 都占屏是错的 —— 音频引擎在刷新/切换独占时
 *    会短暂返回「解码线程未启动」，那是正常瞬时状态，不是崩溃。
 *
 *    血泪案例（2026-12-12 18:24）：用户在播放中刷新页面，
 *    `unhandledrejection` 捕获到 `解码线程未启动`，整屏变成红字
 *    「Promise 未捕获」，用户以为软件坏了。日志实证
 *    `[99.937s] [ui] pause 失败: 解码线程未启动`。
 *
 *    现在的分层：
 *      · 脚本执行期崩溃（window.onerror 带 e.error） → 占屏，这才是真的起不来
 *      · unhandledrejection                          → 只 console.error，绝不占屏
 *      · 资源加载失败（img/script，e.error 为 null）  → 只 console.error
 */
function showFatal(title: string, msg: string) {
  // 已经显示过就不再覆盖 —— 否则后续错误会把真正的首因冲掉
  if (document.getElementById("fatal-overlay")) return;
  const boot = document.getElementById("boot");
  if (boot) boot.remove();
  const el = document.createElement("pre");
  el.id = "fatal-overlay";
  el.style.cssText =
    "position:fixed;inset:0;padding:24px;overflow:auto;background:#fff;color:#c00;font:12px/1.6 monospace;z-index:99999;white-space:pre-wrap";
  el.textContent = `${title}\n\n${msg}`;
  document.body.appendChild(el);
}

window.addEventListener("error", (e) => {
  // 资源加载失败也会触发 error，但 e.error 为 null。
  // 那种不该占屏 —— 一张封面图挂了不该让整个应用显示红字。
  if (!e.error) {
    console.error("[startup] 资源加载失败:", e.filename);
    return;
  }
  showFatal(
    "启动失败：",
    `${e.message}\n\n${e.error?.stack ?? ""}\n\n${e.filename}:${e.lineno}`
  );
});

/**
 * Promise 拒绝：**只记日志，不占屏**。
 *
 * 音频链、网络请求、IPC 都会产生大量「可恢复」的拒绝
 * （设备忙、引擎重建中、链接过期重试…），这些不该让用户看到红屏。
 * 真正致命的会走上面的 `error` 事件，或下面 render 的 try/catch。
 */
window.addEventListener("unhandledrejection", (e) => {
  const reason = e.reason?.stack ?? String(e.reason);
  console.error("[startup] 未捕获的 Promise 拒绝（已忽略，不影响使用）:", reason);
});

const root = document.getElementById("root") as HTMLElement;

try {
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
} catch (e) {
  // 只有「root 节点都渲染不出来」才走这里 —— 真·启动失败
  showFatal("启动失败：", e instanceof Error ? (e.stack ?? e.message) : String(e));
}
