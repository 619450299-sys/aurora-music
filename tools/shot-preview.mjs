/**
 * 用 Playwright 截取浏览器预览（内存替身数据），用于设计自检。
 * 用法：node tools/shot-preview.mjs out.png [width] [height]
 */
import { chromium } from "playwright";

const out = process.argv[2] ?? "shot.png";
const width = Number(process.argv[3] ?? 1320);
const height = Number(process.argv[4] ?? 860);
const url = process.argv[5] ?? "http://localhost:4180/preview.html";

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
const logs = [];
page.on("console", (m) => logs.push(`[${m.type()}] ${m.text()}`));
page.on("pageerror", (e) => logs.push(`[pageerror] ${e.message}`));

await page.goto(url, { waitUntil: "networkidle" });
await page.waitForTimeout(1400);
await page.screenshot({ path: out });
console.log("saved", out);
if (logs.length) console.log(logs.slice(-20).join("\n"));
await browser.close();
