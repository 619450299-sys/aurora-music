//! 实时频谱分析
//!
//! 移植自 WaveFlow 的 `audio/spectrum.rs`。跑在**解码线程**上，
//! 在样本进入环形缓冲之前处理 —— 音频回调线程一次都不会碰 FFT。
//!
//! 流程：交错样本混单声道 → 攒够 N 个 → Hann 窗 → 实数 FFT →
//! 取对数频段峰值 → 时间平滑 → 按本曲自身电平归一化 → 软拐点。
//!
//! **按输出计时，不按解码计时。** 解码线程最多可以领先耳朵一整圈环形缓冲
//! （约一秒），算完立刻发出去的每一帧都会早一整拍显示。所以每帧带上
//! `delay_ms`（这帧窗口的中点还要多久才被听到），前端拿着它等。
//!
//! 大约每 33 ms 音频发一帧（正常速度下约 30 Hz）。前端自己每帧做衰减和
//! 峰值保持，后端不需要按帧率喂。
//!
//! 分配策略：`feed` 全程使用预分配好的暂存缓冲，热路径不分配。FFT 计划、
//! 加窗缓冲、频段输出都跟着 `SpectrumAnalyzer` 活到底。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

/// 每次 FFT 分析的帧数。4096 @ 44.1 kHz 是 10.8 Hz 一个 bin；
/// 2048 时 30–144 Hz 之间的低频段只有 6 个不同的 bin 喂，会成对同步跳动。
const FFT_SIZE: usize = 4096;

/// 窗口每次滑动多少。固定值，不是 `FFT_SIZE / 2`：窗口加倍不该让刷新频率减半。
const HOP: usize = 1024;

/// 电平参考的上升 / 下降速度
const LEVEL_ATTACK: Duration = Duration::from_millis(250);
const LEVEL_RELEASE: Duration = Duration::from_secs(15);

/// 每段功率的平均时间窗，约一帧。
/// 一窗对稳态声的估计自己就会晃（单个噪声 bin 会摆掉一半），原样画出来整块形状会抖；
/// 而底鼓的能量持续约 100 ms，30 ms 的平滑仍能几乎完整地放它过去。
const BAND_SMOOTHING: Duration = Duration::from_millis(30);

/// 电平参考的下限。没有下限的话，淡出或静音段会被放大到铺满显示。
const MIN_LEVEL: f32 = 40.0;

/// 参考电平之上的余量：柱子在音乐的重音处到顶，而不是在平均值处
const HEADROOM: f32 = 1.15;

/// 输出给界面的频段数
pub const BAND_COUNT: usize = 48;

const MIN_HZ: f32 = 30.0;
const MAX_HZ: f32 = 16_000.0;

/// 两帧之间的音频间隔（约 30 Hz）
const EMIT_INTERVAL: Duration = Duration::from_millis(33);

/// 拐点：低于它按线性，高于它双曲逼近 1
const KNEE: f32 = 0.8;

pub struct SpectrumAnalyzer {
    plan: Arc<dyn RealToComplex<f32>>,
    /// 混单声道后攒到 FFT_SIZE 的样本，复用，热路径不重新分配
    pending: Vec<f32>,
    input: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    window: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    bands: Vec<f32>,
    raw: Vec<f32>,
    power: Vec<f32>,
    level: f32,
    /// 距上一帧已经滑过多少音频帧。按音频计数而不是按墙钟：
    /// 解码器每次加载/seek 后都是突发填满，用墙钟节流会让那一整秒只漏过两三帧。
    since_emit: usize,
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let plan = planner.plan_fft_forward(FFT_SIZE);
        let scratch = plan.make_scratch_vec();
        let spectrum = plan.make_output_vec();
        let window = hann_window(FFT_SIZE);
        Self {
            plan,
            pending: Vec::with_capacity(FFT_SIZE * 2),
            input: vec![0.0; FFT_SIZE],
            spectrum,
            window,
            scratch,
            bands: vec![0.0; BAND_COUNT],
            raw: vec![0.0; BAND_COUNT],
            power: vec![0.0; BAND_COUNT],
            level: MIN_LEVEL,
            // 第一个完整窗口立刻发
            since_emit: usize::MAX,
        }
    }

    /// seek 之后丢掉等待中的样本。环形缓冲刚被清空，下一帧必须只由新位置构成。
    /// 电平参考保留：还是同一首歌，重置它会让柱子闪到满高。
    pub fn discard_pending(&mut self) {
        self.pending.clear();
        self.since_emit = usize::MAX;
    }

    /// 换歌：连电平参考一起重置，新歌的第一帧不继承上一首的响度。
    pub fn reset(&mut self) {
        self.pending.clear();
        self.level = MIN_LEVEL;
        self.since_emit = usize::MAX;
    }

    /// 喂进去解码器刚产出、即将进入环形缓冲的交错样本。
    /// `queued_samples` 是环形缓冲里已经排在这批之前的样本数（交错计数）。
    ///
    /// `enabled` 为假时快速返回，并把残留清掉 —— 否则重新打开会显示旧歌的数据。
    pub fn feed(
        &mut self,
        samples: &[f32],
        channels: usize,
        sample_rate: f32,
        queued_samples: u64,
        enabled: &AtomicBool,
        mut on_frame: impl FnMut(&[f32], u32),
    ) {
        if !enabled.load(Ordering::Relaxed) {
            if !self.pending.is_empty() {
                self.pending.clear();
            }
            self.level = MIN_LEVEL;
            self.since_emit = usize::MAX;
            return;
        }
        if channels == 0 || sample_rate <= 0.0 {
            return;
        }

        // 混单声道：逐帧取各声道平均，多声道源才不会偏向交错流里排第一的那个声道。
        // 只用真正有内容的声道 —— 立体声歌在 7.1 输出上会被算低 12 dB。
        let in_use = channels_in_use(samples, channels) as f32;
        let mut i = 0;
        while i + channels <= samples.len() {
            let mut sum = 0.0f32;
            for ch in 0..channels {
                sum += samples[i + ch];
            }
            self.pending.push(sum / in_use);
            i += channels;
        }

        let interval = ((sample_rate * EMIT_INTERVAL.as_secs_f32()) as usize).max(1);
        while self.pending.len() >= FFT_SIZE {
            if self.since_emit >= interval {
                let first = self.since_emit == usize::MAX;
                let audio = if first { interval } else { self.since_emit };
                let elapsed = Duration::from_secs_f32((audio as f32 / sample_rate).min(1.0));
                self.run_one_frame(sample_rate, elapsed, first);
                let delay = delay_ms(
                    queued_samples,
                    samples.len(),
                    self.pending.len(),
                    channels,
                    sample_rate,
                );
                on_frame(&self.bands, delay);
                self.since_emit = if first {
                    0
                } else {
                    (self.since_emit - interval).min(interval)
                };
            }
            // 滑动 HOP，相邻两次重叠 3/4，视觉上才是连续的而不是频闪
            let slid = HOP.min(self.pending.len());
            self.pending.drain(..slid);
            self.since_emit = self.since_emit.saturating_add(slid);
        }
    }

    fn run_one_frame(&mut self, sample_rate: f32, elapsed: Duration, first: bool) {
        for (i, dst) in self.input.iter_mut().enumerate() {
            *dst = self.pending[i] * self.window[i];
        }
        if self
            .plan
            .process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch)
            .is_err()
        {
            return;
        }
        band_magnitudes(&self.spectrum, sample_rate, &mut self.raw);
        smooth_bands(&mut self.power, &mut self.raw, elapsed, first);
        let frame_peak = self.raw.iter().copied().fold(0.0f32, f32::max);
        self.level = follow_level(self.level, frame_peak, elapsed);
        scale_bands(&self.raw, self.level, &mut self.bands);
    }
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

/// 窗口中点还有多久被听到，毫秒。
///
/// `pending` 里最新的一个单声道样本，是这批数据的最后一帧，排在环形缓冲
/// 已有的 `queued_samples` 之后 —— 它将在 `queued + 这批` 帧之后播放。
/// 窗口中点比它早 `pending_len - FFT_SIZE / 2` 帧。设备自身的缓冲没算进来，
/// 那只有几十毫秒，低于眼睛能和节拍配对的分辨率。
fn delay_ms(
    queued_samples: u64,
    fed_samples: usize,
    pending_len: usize,
    channels: usize,
    sample_rate: f32,
) -> u32 {
    let channels = channels.max(1) as u64;
    let ahead = queued_samples / channels + (fed_samples as u64) / channels;
    let behind = (pending_len as u64).saturating_sub(FFT_SIZE as u64 / 2);
    let frames = ahead.saturating_sub(behind);
    (frames as f64 * 1000.0 / f64::from(sample_rate.max(1.0))).round() as u32
}

/// 这批样本里有几个声道真的带内容，至少 1
fn channels_in_use(samples: &[f32], channels: usize) -> usize {
    (0..channels)
        .filter(|ch| {
            samples[(*ch).min(samples.len())..]
                .iter()
                .step_by(channels)
                .any(|s| *s != 0.0)
        })
        .count()
        .max(1)
}

fn hann_window(n: usize) -> Vec<f32> {
    use std::f32::consts::PI;
    let denom = (n - 1) as f32;
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / denom).cos()))
        .collect()
}

/// 电平参考朝本帧最响的段移动：更响就快跟，更轻就慢落，永不低于 `MIN_LEVEL`。
/// 一阶平滑，系数由**距上一帧的真实时长**推出，所以手感与采样率、与解码器
/// 切块大小无关。
fn follow_level(level: f32, frame_peak: f32, elapsed: Duration) -> f32 {
    let tau = if frame_peak > level {
        LEVEL_ATTACK
    } else {
        LEVEL_RELEASE
    };
    let alpha = 1.0 - (-elapsed.as_secs_f32() / tau.as_secs_f32()).exp();
    (level + (frame_peak - level) * alpha).max(MIN_LEVEL)
}

/// 每段功率按最近若干帧平均，再开方回幅度。
/// 一阶平滑作用在**功率**上而不是幅度上，一次爆发才按它的能量算。
fn smooth_bands(power: &mut [f32], bands: &mut [f32], elapsed: Duration, first: bool) {
    let alpha = 1.0 - (-elapsed.as_secs_f32() / BAND_SMOOTHING.as_secs_f32()).exp();
    for (p, band) in power.iter_mut().zip(bands.iter_mut()) {
        let next = *band * *band;
        if !next.is_finite() {
            *p = 0.0;
            *band = 0.0;
            continue;
        }
        if first || !p.is_finite() {
            *p = next;
        } else {
            *p += (next - *p) * alpha;
        }
        *band = p.sqrt();
    }
}

/// 每个对数频段的幅度：段内峰值 bin；比一个 bin 还窄的段，则在几何中心
/// 用相邻两个 bin 线性插值读取。
///
/// 取峰值而不是平均：跨 20+ 个 bin 平均会把让视觉器活起来的瞬态全压平。
/// 插值是为了让相邻两个窄段不会报同一个 bin。
fn band_magnitudes(spectrum: &[Complex<f32>], sample_rate: f32, bands: &mut [f32]) {
    let bin_count = spectrum.len();
    if bin_count == 0 {
        bands.fill(0.0);
        return;
    }
    let bin_hz = sample_rate / (FFT_SIZE as f32);
    let log_min = MIN_HZ.ln();
    let log_max = MAX_HZ.ln();
    let band_count = bands.len();

    for (b, band) in bands.iter_mut().enumerate() {
        let lo_hz = (log_min + (log_max - log_min) * b as f32 / band_count as f32).exp();
        let hi_hz = (log_min + (log_max - log_min) * (b + 1) as f32 / band_count as f32).exp();
        let lo = lo_hz / bin_hz;
        let hi = hi_hz / bin_hz;

        if hi - lo < 1.0 {
            let centre = (lo * hi).sqrt();
            let i = (centre.floor() as usize).min(bin_count - 1);
            let j = (i + 1).min(bin_count - 1);
            let t = centre - i as f32;
            *band = spectrum[i].norm() * (1.0 - t) + spectrum[j].norm() * t;
            continue;
        }

        let lo_bin = lo.ceil() as usize;
        let hi_bin = (hi.floor() as usize + 1).max(lo_bin + 1).min(bin_count);
        let mut peak_sq = 0.0f32;
        for bin_val in spectrum.iter().take(hi_bin).skip(lo_bin) {
            peak_sq = peak_sq.max(bin_val.norm_sqr());
        }
        *band = peak_sq.sqrt();
    }
}

/// 把原始段幅度压进 0..1。
///
/// 按本曲自身近期电平（含余量）归一化：不管母带多轻，重音都能碰到顶。
/// 拐点以上双曲压缩而不是硬截到 1 —— 否则一次瞬态会让所有段在顶上
/// 变成同一条平线，最响的那根也分不出高下。
/// 最后减掉一个底噪门限并开方：底噪显示成零而不是一层灰雾，低端被拉开
/// （人耳对响度变化最敏感的那一段）。
fn scale_bands(raw: &[f32], level: f32, bands: &mut [f32]) {
    const FLOOR: f32 = 0.02;
    let reference = level.max(MIN_LEVEL) * HEADROOM;
    for (band, &mag) in bands.iter_mut().zip(raw) {
        let normalised = soft_limit((mag / reference).max(0.0));
        let cut = (normalised - FLOOR).max(0.0) / (1.0 - FLOOR);
        *band = cut.sqrt();
    }
}

/// 拐点以下恒等，以上双曲逼近 1：在拐点处连续且斜率相同，
/// 压缩开始的地方不跳，而且无论多响都到不了 1。
fn soft_limit(x: f32) -> f32 {
    if x <= KNEE {
        return x;
    }
    let room = 1.0 - KNEE;
    let over = (x - KNEE) / room;
    KNEE + room * over / (1.0 + over)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_is_linear_then_continuous_and_bounded() {
        assert_eq!(soft_limit(0.4), 0.4);
        assert_eq!(soft_limit(0.8), 0.8);
        // 拐点连续
        let just_above = soft_limit(0.8000001);
        assert!((just_above - 0.8).abs() < 1e-5, "{just_above}");
        // 斜率大致相同（0.952 vs 1.0，允许双曲曲线的自然衰减）
        let before = (soft_limit(0.8) - soft_limit(0.79)) / 0.01;
        let after = (soft_limit(0.81) - soft_limit(0.8)) / 0.01;
        assert!((before - after).abs() < 0.1, "{before} vs {after}");
        // 双曲逼近 1：数学上永远小于 1，但 f32 在极大值处会round 到 1.0。
        // 真正要看的是「在音乐可能的范围内不会撞顶」——1e4 时仍明显小于 1。
        assert!(soft_limit(1e4) < 1.0, "{}", soft_limit(1e4));
        assert!(soft_limit(1e4) > 0.99);
        assert!(soft_limit(1e9) <= 1.0);
    }

    #[test]
    fn delay_ms_counts_the_ring_ahead_minus_half_window() {
        // 环形缓冲里排着 48000 帧（1 秒），这批 0，窗口满 4096
        let d = delay_ms(96_000, 0, FFT_SIZE, 2, 48_000.0);
        // ahead = 48000 帧，behind = 4096 - 2048 = 2048 帧 → 45952 帧 ≈ 957 ms
        assert!((d as i64 - 957).abs() < 3, "{d}");
        // 没有排队时，窗口中点已经在过去 → 0
        assert_eq!(delay_ms(0, 0, FFT_SIZE, 2, 48_000.0), 0);
    }

    #[test]
    fn channels_in_use_ignores_silent_channels() {
        // 立体声，右声道全零
        let s = [0.5f32, 0.0, 0.25, 0.0];
        assert_eq!(channels_in_use(&s, 2), 1);
        let both = [0.5f32, 0.1, 0.25, 0.2];
        assert_eq!(channels_in_use(&both, 2), 2);
    }

    #[test]
    fn follow_level_rises_fast_falls_slow() {
        let up = follow_level(100.0, 400.0, Duration::from_millis(250));
        assert!(up > 250.0 && up < 340.0, "{up}");
        let down = follow_level(400.0, 100.0, Duration::from_secs(1));
        assert!(down > 380.0, "{down}");
        assert_eq!(follow_level(40.0, 0.0, Duration::from_secs(60)), 40.0);
    }

    #[test]
    fn scale_bands_stays_in_range() {
        let raw: Vec<f32> = (0..BAND_COUNT).map(|i| i as f32 * 7.0).collect();
        let mut out = vec![0.0f32; BAND_COUNT];
        scale_bands(&raw, 100.0, &mut out);
        assert!(out.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(out[BAND_COUNT - 1] > out[0]);
    }

    #[test]
    fn band_magnitudes_takes_the_peak_inside_a_band() {
        let bins = 1024;
        let mut spectrum = vec![Complex::new(0.1f32, 0.0); bins];
        // 在一段的中频附近放一个尖峰
        let peak_bin = 200;
        spectrum[peak_bin] = Complex::new(50.0, 0.0);
        let mut bands = vec![0.0f32; BAND_COUNT];
        band_magnitudes(&spectrum, 48_000.0, &mut bands);
        // 找到覆盖 200 号 bin 的那一段（约 200 * 48000 / 4096 ≈ 2344 Hz）
        let covering = bands.iter().copied().fold(0.0f32, f32::max);
        assert!((covering - 50.0).abs() < 1e-3, "{covering}");
    }
}
