/**
 * 逐帧渲染 video/index.html → video/frames/f00000.png
 * 用法：
 *   node video/render.mjs            渲染全部，然后自动调 ffmpeg
 *   node video/render.mjs --shot 12.5   只截某一秒做预览
 *   node video/render.mjs --from 0 --to 8  只渲染片段（调试样片）
 */
import { chromium } from "playwright";
import { mkdirSync, writeFileSync, existsSync, rmSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";

const __dirname = dirname(fileURLToPath(import.meta.url));
const FRAME_DIR = join(__dirname, "frames");
const OUT_MP4 = join(__dirname, "aurora-60s.mp4");

const argv = process.argv.slice(2);
const argVal = (name) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : null; };

const SHOT = argVal("--shot");
const FROM = parseFloat(argVal("--from") ?? "0");
const TO = parseFloat(argVal("--to") ?? "-1");
const OUT_OVERRIDE = argVal("--out");
const NO_ENCODE = argv.includes("--no-encode");
const QUALITY = argVal("--quality") ?? "high";

mkdirSync(FRAME_DIR, { recursive: true });

const browser = await chromium.launch({
  channel: "msedge",   // 借用系统 Edge，避免下载 chromium
  args: ["--force-color-profile=srgb", "--disable-lcd-text", "--font-render-hinting=none"],
});
const page = await browser.newPage({
  viewport: { width: 1080, height: 1920 },
  deviceScaleFactor: 1,
});
await page.goto(pathToFileURL(join(__dirname, "index.html")).href, { waitUntil: "load" });
await page.waitForFunction("window.__ready !== undefined");
await page.evaluate("window.__ready");
await page.waitForTimeout(400);

const DUR = await page.evaluate("window.__DUR");
const FPS = await page.evaluate("window.__FPS");

/* ---------- 单帧预览模式 ---------- */
if (SHOT) {
  const t = parseFloat(SHOT);
  await page.evaluate((tt) => window.__render(tt), t);
  await page.waitForTimeout(120);
  const p = join(__dirname, `preview-${t}.png`);
  await page.screenshot({ path: p });
  console.log("shot →", p);
  await browser.close();
  process.exit(0);
}

/* ---------- 逐帧渲染 ---------- */
const tEnd = TO > 0 ? Math.min(TO, DUR) : DUR;
const startFrame = Math.round(FROM * FPS);
const endFrame = Math.round(tEnd * FPS);
const total = endFrame - startFrame;

// 清理旧帧
if (FROM === 0 && TO < 0) {
  for (const f of require("fs").readdirSync(FRAME_DIR)) {
    if (f.endsWith(".png")) rmSync(join(FRAME_DIR, f));
  }
}

console.log(`渲染 ${startFrame} → ${endFrame} （${total} 帧，${FPS}fps，${(total / FPS).toFixed(1)}s）`);

const t0 = Date.now();
for (let f = startFrame; f < endFrame; f++) {
  const t = f / FPS;
  await page.evaluate((tt) => window.__render(tt), t);
  await page.screenshot({
    path: join(FRAME_DIR, `f${String(f).padStart(5, "0")}.png`),
    type: "png",
    animations: "disabled",   // 冻结 CSS animation（打字机光标会变，但很小）
    caret: "initial",
  });
  if (f % 120 === 0) {
    const el = (Date.now() - t0) / 1000;
    const done = f - startFrame;
    const eta = done > 0 ? (el / done) * (endFrame - f) : 0;
    process.stdout.write(`  ${f}/${endFrame}  ${el.toFixed(0)}s  剩余约 ${eta.toFixed(0)}s\n`);
  }
}
console.log(`帧渲染完成：${((Date.now() - t0) / 1000).toFixed(1)}s`);

await browser.close();

/* ---------- 编码 ---------- */
if (NO_ENCODE) process.exit(0);

const out = OUT_OVERRIDE ?? OUT_MP4;
const crf = QUALITY === "high" ? "16" : QUALITY === "medium" ? "20" : "24";

const ff = spawnSync("ffmpeg", [
  "-y",
  "-framerate", String(FPS),
  "-start_number", String(startFrame),
  "-i", join(FRAME_DIR, "f%05d.png"),
  "-frames:v", String(total),
  "-c:v", "libx264",
  "-preset", "slow",
  "-crf", crf,
  "-pix_fmt", "yuv420p",
  "-profile:v", "high",
  "-level", "4.2",
  "-movflags", "+faststart",
  "-vf", "scale=1080:1920:flags=lanczos",
  out,
], { stdio: "inherit" });

if (ff.status !== 0) { console.error("ffmpeg 失败"); process.exit(1); }
console.log("成片 →", out);
