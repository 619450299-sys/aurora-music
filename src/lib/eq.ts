/**
 * 6 段均衡器的头部余量计算
 *
 * 提升增益会让响度较高的母带越过满刻度：+12 dB 低频在现代母带上听起来就是
 * 硬削波。所以整条链前面先放一个预衰减，值等于**级联后的响应峰值**。
 *
 * 关键是「级联」：相邻频段的响应会重叠、彼此叠加，所以峰值不是滑块里最大的
 * 那个数。这里按 RBJ cookbook 的峰值滤波器系数，在对数扫频加上各频段中心
 * 频率上逐点求级联幅度，取最大值。
 *
 * 滤波器数学与 `src/lib/audio.ts` 里 Web Audio 的 `peaking` 节点一致
 * （浏览器用的就是同一套 RBJ 公式、同样的 Q），所以这里算出的峰值就是
 * 实际链路的峰值。计算在滑块变化时跑一次，不在播放路径上。
 */

/** 各频段中心频率：常见的 6 段消费级布局 */
export const EQ_BANDS_HZ = [60, 150, 400, 1000, 2400, 15000];

/** 每段统一 Q。约 1/√2 —— 在中心频率处约一个倍频程带宽 */
const BAND_Q = 0.707;

/** 单段最大增益（绝对值，dB） */
export const MAX_GAIN_DB = 12;

/** 峰值滤波器的 5 个归一化系数：b0, b1, b2, a1, a2 */
export type BiquadCoeffs = readonly [number, number, number, number, number];

/** 按 RBJ cookbook 算一段峰值滤波器，已除以 a0，逐样本循环里不用再除 */
export function peakingBiquad(
  freqHz: number,
  sampleRate: number,
  gainDb: number,
  q = BAND_Q
): BiquadCoeffs {
  const a = 10 ** (gainDb / 40);
  const omega = (2 * Math.PI * freqHz) / sampleRate;
  const sinW = Math.sin(omega);
  const cosW = Math.cos(omega);
  const alpha = sinW / (2 * q);

  const b0 = 1 + alpha * a;
  const b1 = -2 * cosW;
  const b2 = 1 - alpha * a;
  const a0 = 1 + alpha / a;
  const a1 = -2 * cosW;
  const a2 = 1 - alpha / a;
  return [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0];
}

/** 一组增益（dB）对应的 6 段系数 */
export function eqCoefficients(gainsDb: readonly number[], sampleRate: number): BiquadCoeffs[] {
  return EQ_BANDS_HZ.map((f, i) =>
    peakingBiquad(f, sampleRate, clampBand(gainsDb[i] ?? 0))
  );
}

export function clampBand(db: number): number {
  if (!Number.isFinite(db)) return 0;
  return Math.max(-MAX_GAIN_DB, Math.min(MAX_GAIN_DB, db));
}

/**
 * 整条级联在可听频段上的线性峰值增益。
 *
 * 扫频点：20 Hz 到 min(20 kHz, 0.49×采样率) 之间 1024 个对数等距点，
 * 外加每个频段的中心频率（单独提升的峰正落在那里）。
 * 用 f64 计算 —— 只在一组设置或采样率变化时跑一次。
 */
export function cascadePeak(
  coeffs: readonly BiquadCoeffs[],
  sampleRate: number
): number {
  const rate = sampleRate;
  if (!Number.isFinite(rate) || rate <= 0) return 1;

  const top = Math.min(20_000, rate * 0.49);
  const low = Math.min(20, top);
  const POINTS = 1024;

  const freqs: number[] = [];
  for (let i = 0; i < POINTS; i++) {
    freqs.push(low * Math.pow(top / low, i / (POINTS - 1)));
  }
  for (const f of EQ_BANDS_HZ) {
    if (f < rate * 0.5) freqs.push(f);
  }

  let peak = 0;
  for (const freq of freqs) {
    const w = (2 * Math.PI * freq) / rate;
    const c1 = Math.cos(w);
    const s1 = Math.sin(w);
    const c2 = Math.cos(2 * w);
    const s2 = Math.sin(2 * w);
    let gain = 1;
    for (const [b0, b1, b2, a1, a2] of coeffs) {
      const numRe = b0 + b1 * c1 + b2 * c2;
      const numIm = -(b1 * s1 + b2 * s2);
      const denRe = 1 + a1 * c1 + a2 * c2;
      const denIm = -(a1 * s1 + a2 * s2);
      gain *= Math.sqrt(
        (numRe * numRe + numIm * numIm) / (denRe * denRe + denIm * denIm)
      );
    }
    if (gain > peak) peak = gain;
  }
  return peak;
}

/**
 * 瞬态余量：额外 −1 dB。
 *
 * 响应峰值约束的是稳态信号，不是瞬态 —— 滤波器在陡峭的满刻度方波上会过冲。
 * 实测最坏情况（15 kHz +12 dB，输入 `[1,-1,-1,1,…]`）比响应峰值再高 0.9 dB。
 * 用严格上界（冲激响应之和）会让每个提升设置多花 2–4 dB，而音乐里没有那种波形，
 * 所以这里按实测最坏情况留余量，链路末尾的 clamp 作为兜底。
 */
const TRANSIENT_MARGIN = 0.891_250_9;

/**
 * 让级联峰值不超过 1 的预衰减：提升时返回 `1 / peak × 瞬态余量`，
 * 只做衰减或全平时**精确返回 1.0**（此时信号一个比特都不动）。
 */
export function headroomPreamp(coeffs: readonly BiquadCoeffs[], sampleRate: number): number {
  const peak = cascadePeak(coeffs, sampleRate);
  // 平坦链在浮点下会算出比 1.0 高一点点；0.01 dB 以内都当作没有提升
  if (peak > 1.001) return TRANSIENT_MARGIN / peak;
  return 1;
}

/** 便捷入口：一组增益 → 线性预衰减 */
export function preampForGains(gainsDb: readonly number[], sampleRate: number): number {
  const coeffs = eqCoefficients(gainsDb, sampleRate);
  return headroomPreamp(coeffs, sampleRate);
}

/** 预衰减对应的 dB（负数 = 衰减），给界面显示用 */
export function preampDbForGains(gainsDb: readonly number[], sampleRate: number): number {
  const g = preampForGains(gainsDb, sampleRate);
  return 20 * Math.log10(g);
}
