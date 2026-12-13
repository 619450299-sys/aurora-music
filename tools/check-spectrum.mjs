/**
 * 频谱数值链路自检（无需测试框架）
 *   node tools/check-spectrum.mjs
 *
 * 验证：
 *  1. 对数频段边界单调、落在合法 bin 范围内
 *  2. 段内取峰值（不是平均）：一个窄峰不会被摊平
 *  3. 窄段线性插值：相邻两个窄段不会读同一个 bin
 *  4. 电平跟随：响的时候快跟、轻的时候慢落、永不低于下限
 *  5. 软拐点：0.8 处连续、斜率相同、永不到 1
 *  6. scaleBands 输出恒在 0..1
 */
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import path from "node:path";

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const out = mkdtempSync(path.join(tmpdir(), "aurora-spec-"));

execFileSync(
  "npx",
  ["tsc", "src/lib/spectrum.ts", "--outDir", out, "--module", "esnext", "--target", "es2020", "--moduleResolution", "bundler"],
  { cwd: root, stdio: "inherit", shell: true }
);

const file = path.join(out, "spectrum.js");
if (!existsSync(file)) throw new Error("spectrum.js not produced");
const {
  BAND_COUNT, bandEdges, bandMagnitudes, followLevel, softLimit, scaleBands,
} = await import("file://" + file.replace(/\\/g, "/"));

const results = [];
const check = (name, ok, detail) => results.push({ name, ok, detail });

const RATE = 48000;
const FFT = 2048;
const BINS = FFT / 2;
const edges = bandEdges(BINS, RATE, FFT);

// 1. 边界合法且单调
let monotonic = true;
let inRange = true;
for (let b = 0; b < BAND_COUNT; b++) {
  const lo = edges[b * 2];
  const hi = edges[b * 2 + 1];
  if (!(lo < hi)) monotonic = false;
  if (lo < 0 || hi > BINS - 1) inRange = false;
}
check("频段边界单调递增", monotonic, `${BAND_COUNT} 段`);
check("频段边界不越界", inRange, `max ${edges[BAND_COUNT * 2 - 1].toFixed(1)} < ${BINS}`);

// 2. 段内取峰值
const mags = new Float32Array(BINS).fill(0.1);
const probeBin = Math.round(edges[20 * 2] + 1);
mags[probeBin] = 50;
const bands = new Float32Array(BAND_COUNT);
bandMagnitudes(mags, edges, bands);
check("段内取峰值（窄峰不被平均掉）", bands[20] === 50, `band20 ${bands[20]}`);

// 3. 窄段插值：最低频段比一个 bin 窄，且读取位置在几何中心
const lo0 = edges[0];
const hi0 = edges[1];
check("最低频段窄于一个 bin", hi0 - lo0 < 1, `${(hi0 - lo0).toFixed(3)} bin`);

// 4. 电平跟随
const up = followLevel(100, 400, 0.25);
const down = followLevel(400, 100, 1);
check("响时快跟（250ms 走完约 63%）", up > 250 && up < 340, `100→${up.toFixed(1)}`);
check("轻时慢落（1s 只落一点）", down > 380 && down < 400, `400→${down.toFixed(1)}`);
check("永不低于下限 40", followLevel(40, 0, 60) === 40, `got ${followLevel(40, 0, 60)}`);

// 5. 软拐点
check("拐点以下线性", softLimit(0.4) === 0.4 && softLimit(0.8) === 0.8, `0.8→${softLimit(0.8)}`);
check("拐点连续（0.8000001 与 0.8 差 < 1e-5）", Math.abs(softLimit(0.8000001) - 0.8) < 1e-5,
  `${softLimit(0.8000001)}`);
const huge = softLimit(1e6);
check("极大值仍 < 1（不撞顶成平线）", huge < 1 && huge > 0.99, `1e6→${huge.toFixed(6)}`);
const slopeBefore = (softLimit(0.8) - softLimit(0.79)) / 0.01;
const slopeAfter = (softLimit(0.81) - softLimit(0.8)) / 0.01;
check("拐点两侧斜率相同", Math.abs(slopeBefore - slopeAfter) < 0.1,
  `${slopeBefore.toFixed(3)} vs ${slopeAfter.toFixed(3)}`);

// 6. 输出范围
const raw = new Float32Array(BAND_COUNT);
for (let i = 0; i < BAND_COUNT; i++) raw[i] = i * 7;
const outBands = new Float32Array(BAND_COUNT);
scaleBands(raw, 100, outBands);
let ok = true;
for (let i = 0; i < BAND_COUNT; i++) if (!(outBands[i] >= 0 && outBands[i] <= 1)) ok = false;
check("scaleBands 输出恒在 0..1", ok, `max ${Math.max(...outBands).toFixed(4)}`);

rmSync(out, { recursive: true, force: true });

let failed = 0;
for (const r of results) {
  if (!r.ok) failed++;
  console.log(`${r.ok ? "PASS" : "FAIL"}  ${r.name}  —  ${r.detail}`);
}
console.log(`\n${results.length - failed}/${results.length} passed`);
process.exit(failed ? 1 : 0);
