/**
 * 频谱分析的数值处理
 *
 * 移植自 WaveFlow 的 `audio/spectrum.rs`，只搬计算，不搬界面。
 *
 * 三件事，各自解决一个能看见的毛病：
 *
 * 1. **对数频段取峰值**（`bandMagnitudes`）：现在的实现每段取一个 bin，宽频段
 *    只看到那一个 bin 的值；改成在段内取峰值，窄于一个 bin 的段则在几何中心
 *    线性插值 —— 相邻两个窄段不会再报同一个 bin。
 *
 * 2. **电平跟随**（`followLevel`）：旧实现对每个 bin 除以固定值 255，安静母带
 *    永远到不了顶，响的又全部撞顶成一条平线。改成对**本曲自身近期电平**归一化：
 *    快速上升（250 ms）、缓慢下降（15 s）、有下限（40，防止淡出时把噪声放大），
 *    上面再留 1.15 的余量，让音乐的重音能碰到顶。
 *
 * 3. **软拐点**（`softLimit`）：比参考电平还响的瞬态不再被硬砍到 1（那会让
 *    所有柱子在顶上一字排开），而是在 0.8 处平滑弯曲、双曲逼近 1、永不触顶。
 */

/** 48 段对数频段，30 Hz → 16 kHz */
export const BAND_COUNT = 48;
const MIN_HZ = 30;
const MAX_HZ = 16_000;

/** 电平参考的上升 / 下落时间常数 */
const LEVEL_ATTACK_MS = 250;
const LEVEL_RELEASE_MS = 15_000;
/** 电平参考的下限：淡出或静音段不会被放大到铺满显示 */
const MIN_LEVEL = 40;
/** 参考电平之上的余量：柱子在音乐的重音处到顶，而不是在平均值处 */
const HEADROOM = 1.15;

/** 拐点：低于它按线性，高于它双曲逼近 1 */
const KNEE = 0.8;
/** 底噪门限：低于它当作静音，避免量化噪声铺成一层灰雾 */
const FLOOR = 0.02;

/**
 * 每个频段的边界（单位：bin 序号，浮点）。
 *
 * 对数等距：第 b 段覆盖 `[exp(lo + span·b/N), exp(lo + span·(b+1)/N)]` Hz。
 * 只在采样率或 FFT 长度变化时算一次。
 */
export function bandEdges(binCount: number, sampleRate: number, fftSize: number): Float32Array {
  const edges = new Float32Array(BAND_COUNT * 2);
  const binHz = sampleRate / fftSize;
  const logMin = Math.log(MIN_HZ);
  const logMax = Math.log(MAX_HZ);
  const span = logMax - logMin;
  for (let b = 0; b < BAND_COUNT; b++) {
    const loHz = Math.exp(logMin + (span * b) / BAND_COUNT);
    const hiHz = Math.exp(logMin + (span * (b + 1)) / BAND_COUNT);
    edges[b * 2] = Math.min(binCount - 1, loHz / binHz);
    edges[b * 2 + 1] = Math.min(binCount - 1, hiHz / binHz);
  }
  return edges;
}

/**
 * 把 FFT 幅度谱归到 48 个对数频段里。
 *
 * - 段宽 ≥ 1 个 bin：取段内**峰值**（平均会把让视觉器活起来的那点瞬态压平）
 * - 段宽 < 1 个 bin：取段几何中心处的线性插值（否则相邻两个窄段会读同一个 bin）
 *
 * `mags` 是各 bin 的幅度（不是 dB，不是 0-255）。
 */
export function bandMagnitudes(
  mags: Float32Array,
  edges: Float32Array,
  out: Float32Array
): void {
  const binCount = mags.length;
  if (binCount === 0) {
    out.fill(0);
    return;
  }
  for (let b = 0; b < BAND_COUNT; b++) {
    const lo = edges[b * 2];
    const hi = edges[b * 2 + 1];
    if (hi - lo < 1) {
      const centre = Math.sqrt(lo * hi);
      const i = Math.min(binCount - 1, Math.floor(centre));
      const j = Math.min(binCount - 1, i + 1);
      const t = centre - i;
      out[b] = mags[i] * (1 - t) + mags[j] * t;
      continue;
    }
    const loBin = Math.ceil(lo);
    const hiBin = Math.min(binCount, Math.max(loBin + 1, Math.floor(hi) + 1));
    let peak = 0;
    for (let i = loBin; i < hiBin; i++) {
      if (mags[i] > peak) peak = mags[i];
    }
    out[b] = peak;
  }
}

/**
 * 电平参考跟随本帧最响的频段：比参考响就快跟（250 ms），
 * 比参考轻就慢落（15 s），永不低于 `MIN_LEVEL`。
 *
 * 一阶平滑，系数由**距上一帧的真实时长**推出，所以和采样率、
 * 以及解码器切块大小无关。
 */
export function followLevel(level: number, framePeak: number, elapsedSec: number): number {
  const tau = framePeak > level ? LEVEL_ATTACK_MS : LEVEL_RELEASE_MS;
  const alpha = 1 - Math.exp(-(elapsedSec * 1000) / tau);
  return Math.max(MIN_LEVEL, level + (framePeak - level) * alpha);
}

/** 拐点前线性，拐点后双曲逼近 1；在拐点处连续且斜率相同，永不到 1 */
export function softLimit(x: number): number {
  if (!(x > KNEE)) return x > 0 ? x : 0;
  const room = 1 - KNEE;
  const over = (x - KNEE) / room;
  return KNEE + (room * over) / (1 + over);
}

/**
 * 把原始频段幅度压到 0..1。
 *
 * 先按参考电平归一化（含余量），过拐点软化，再减掉底噪，
 * 最后开方 —— 低端被拉开，人耳对响度变化最敏感的那一段更耐看。
 */
export function scaleBands(raw: Float32Array, level: number, out: Float32Array): void {
  const reference = Math.max(level, MIN_LEVEL) * HEADROOM;
  for (let i = 0; i < raw.length; i++) {
    const normalised = softLimit(Math.max(0, raw[i] / reference));
    const cut = Math.max(0, normalised - FLOOR) / (1 - FLOOR);
    out[i] = Math.sqrt(cut);
  }
}
