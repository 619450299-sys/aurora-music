/**
 * 开发期视觉自检：通过 WebView2 的 CDP 端口截取真实界面。
 * 用法：node tools/shot.mjs out.png [width] [height]
 */
import { chromium } from "playwright-core";

const out = process.argv[2] ?? "shot.png";
const width = Number(process.argv[3] ?? 0);
const height = Number(process.argv[4] ?? 0);

const browser = await chromium.connectOverCDP("http://127.0.0.1:9222");
const contexts = browser.contexts();
const ctx = contexts[0];
const pages = ctx.pages();
let page = pages.find((p) => p.url().includes("tauri") || p.url().includes("index")) ?? pages[0];
if (!page) {
  console.error("no page");
  process.exit(1);
}

const logs = [];
page.on("console", (m) => logs.push(`[${m.type()}] ${m.text()}`));
page.on("pageerror", (e) => logs.push(`[pageerror] ${e.message}`));

if (width && height) {
  await page.setViewportSize({ width, height }).catch(() => {});
}
await page.waitForTimeout(1500);
await page.screenshot({ path: out, scale: "css" });
console.log("saved", out, page.url());
if (logs.length) console.log(logs.slice(-25).join("\n"));
process.exit(0);
