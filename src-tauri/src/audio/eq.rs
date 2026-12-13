//! 6 段峰值均衡器 DSP
//!
//! 移植自 WaveFlow 的 `audio/eq.rs`，逻辑原样保留：
//!
//! - 6 个双二阶峰值滤波器串联，固定频率 60 / 150 / 400 / 1000 / 2400 / 15000 Hz
//! - Q = 0.707（约一个倍频程带宽，相邻段能自然重叠）
//! - 增益存在原子变量里，界面拉滑块可以实时改；系数在**解码线程**里按脏标记
//!   惰性重算 —— 音频回调线程里一次都不会算
//! - 旁路是**一个原子检查**：关掉时 `process()` 整个跳过，不是把增益设成 0
//!
//! **头部余量**：提升会把本来就很响的母带推过满刻度，链路末端只能硬削。
//! 所以链前面放一个预衰减，值等于**这一串滤波器的响应峰值**（不是滑块最大值，
//! 相邻段会叠加），再留 1 dB 给瞬态。全平的时候预衰减精确为 1.0，信号不动。
//!
//! 滤波器数学：RBJ Audio EQ Cookbook（二阶峰值双二阶），逐样本用
//! Direct Form II Transposed —— f32 在音频速率下数值稳定，且比 DF1 少一个寄存器。

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicI16, Ordering};

/// 各段中心频率：常见的 6 段消费级布局
pub const BAND_FREQS: [f32; 6] = [60.0, 150.0, 400.0, 1000.0, 2400.0, 15000.0];

/// 段数。抽成常量，保证各处数组长度一致
pub const BAND_COUNT: usize = BAND_FREQS.len();

/// 每段统一 Q。约 1/√2 —— 中心频率处约一个倍频程带宽
const BAND_Q: f32 = 0.707;

/// 单段增益上限（绝对值，dB），消费级 EQ 常见的 ±12
pub const MAX_GAIN_DB: f32 = 12.0;

/// 按 RBJ cookbook 算一段峰值滤波器的系数，返回 `[b0,b1,b2,a1,a2]`
/// （已除以 a0，逐样本循环里不用再除）
fn peaking_biquad(freq_hz: f32, sample_rate: f32, gain_db: f32, q: f32) -> [f32; 5] {
    let a = 10f32.powf(gain_db / 40.0);
    let omega = 2.0 * PI * (freq_hz / sample_rate);
    let sin_w = omega.sin();
    let cos_w = omega.cos();
    let alpha = sin_w / (2.0 * q);

    let b0 = 1.0 + alpha * a;
    let b1 = -2.0 * cos_w;
    let b2 = 1.0 - alpha * a;
    let a0 = 1.0 + alpha / a;
    let a1 = -2.0 * cos_w;
    let a2 = 1.0 - alpha / a;
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

/// 整条级联在可听频段上的线性峰值增益。
///
/// 每个双二阶的幅度在单位圆上求值再相乘，扫 1024 个 20 Hz–20 kHz（或略低于
/// 奈奎斯特）对数等距点，外加各段中心频率（单独提升时峰正落在那里）。
/// 用 f64 算：只在设置或采样率变化时跑一次，不在逐样本路径上。
fn cascade_peak(coeffs: &[[f32; 5]; BAND_COUNT], sample_rate: f32) -> f32 {
    let rate = f64::from(sample_rate);
    if rate <= 0.0 {
        return 1.0;
    }
    let top = 20_000.0_f64.min(rate * 0.49);
    let low = 20.0_f64.min(top);
    const POINTS: usize = 1024;
    let sweep = (0..POINTS).map(|i| low * (top / low).powf(i as f64 / (POINTS - 1) as f64));
    let centres = BAND_FREQS
        .iter()
        .map(|&f| f64::from(f))
        .filter(|&f| f < rate * 0.5);
    let mut peak = 0.0_f64;
    for freq in sweep.chain(centres) {
        let w = 2.0 * std::f64::consts::PI * freq / rate;
        let (c1, s1) = (w.cos(), w.sin());
        let (c2, s2) = ((2.0 * w).cos(), (2.0 * w).sin());
        let mut gain = 1.0_f64;
        for c in coeffs {
            let [b0, b1, b2, a1, a2] = c.map(f64::from);
            let num_re = b0 + b1 * c1 + b2 * c2;
            let num_im = -(b1 * s1 + b2 * s2);
            let den_re = 1.0 + a1 * c1 + a2 * c2;
            let den_im = -(a1 * s1 + a2 * s2);
            gain *=
                ((num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im)).sqrt();
        }
        peak = peak.max(gain);
    }
    peak as f32
}

/// 瞬态余量：额外 −1 dB。
///
/// 响应峰值约束的是稳态信号，不是瞬态 —— 滤波器在陡峭的满刻度方波上会过冲。
/// 实测最坏情况（15 kHz +12 dB 输入 `[1,-1,-1,1,…]`）比响应峰值再高 0.9 dB。
/// 用严格上界（冲激响应之和）会让每个提升设置多花 2–4 dB，而音乐里没有那种波形，
/// 所以按实测最坏情况留余量，链路末端的 clamp 作为兜底。
const TRANSIENT_MARGIN: f32 = 0.891_250_9;

/// 让级联峰值不超过 1 的预衰减：提升时 `1/peak` 再乘瞬态余量；
/// 只衰减或全平时**精确返回 1.0**
fn headroom_preamp(coeffs: &[[f32; 5]; BAND_COUNT], sample_rate: f32) -> f32 {
    let peak = cascade_peak(coeffs, sample_rate);
    // 平坦链在浮点下会算出比 1.0 高一点点；0.01 dB 以内都当作没有提升
    if peak > 1.001 {
        TRANSIENT_MARGIN / peak
    } else {
        1.0
    }
}

/// 按一个增益在帧内线性铺开缩放交错缓冲，同一帧的各声道增益相同。
/// `start == target` 时整段就是这个值，所以稳态 1.0 会让样本逐位不变。
fn apply_preamp(buf: &mut [f32], channels: usize, start: f32, target: f32) {
    let frames = buf.len() / channels.max(1);
    if frames == 0 || (start == 1.0 && target == 1.0) {
        return;
    }
    let step = (target - start) / frames as f32;
    for (f, frame) in buf.chunks_exact_mut(channels).enumerate() {
        let gain = if start == target {
            target
        } else {
            start + step * (f + 1) as f32
        };
        for sample in frame {
            *sample *= gain;
        }
    }
}

/// 每声道、每段的双二阶状态（DF2T），两个状态变量 —— 最小开销
#[derive(Debug, Default, Clone, Copy)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline(always)]
    fn process(&mut self, x: f32, c: &[f32; 5]) -> f32 {
        let y = c[0] * x + self.z1;
        self.z1 = c[1] * x - c[3] * y + self.z2;
        self.z2 = c[2] * x - c[4] * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// 原子共享状态：Tauri 命令在用户拉滑块时写，解码线程每个数据包读一次
pub struct EqShared {
    /// 各段增益，单位「十分之一 dB」（`-30` = `-3.0 dB`）。
    /// 用 i16 因为 AtomicFloat 还不稳定，而这里不需要十分之一以下的精度。
    bands_db_x10: [AtomicI16; BAND_COUNT],
    /// 总旁路。关掉（默认）时完全跳过 DSP
    enabled: AtomicBool,
    /// 任一段或预设写入后置位，下一次解码迭代重算系数，用 `swap(false)` 清
    dirty: AtomicBool,
}

impl EqShared {
    pub fn new() -> Self {
        Self {
            bands_db_x10: Default::default(),
            enabled: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Release);
        // 同时置脏：重新开启时系数未必是按当前采样率算的
        self.dirty.store(true, Ordering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub fn set_band_db(&self, index: usize, gain_db: f32) {
        if index >= BAND_COUNT {
            return;
        }
        let clamped = gain_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB);
        let stored = (clamped * 10.0).round() as i16;
        self.bands_db_x10[index].store(stored, Ordering::Release);
        self.dirty.store(true, Ordering::Release);
    }

    pub fn read_bands_db(&self) -> [f32; BAND_COUNT] {
        let mut out = [0.0; BAND_COUNT];
        for (i, slot) in self.bands_db_x10.iter().enumerate() {
            out[i] = (slot.load(Ordering::Relaxed) as f32) / 10.0;
        }
        out
    }

    pub fn set_all_bands_db(&self, gains: &[f32]) {
        for (i, g) in gains.iter().take(BAND_COUNT).enumerate() {
            let clamped = g.clamp(-MAX_GAIN_DB, MAX_GAIN_DB);
            let stored = (clamped * 10.0).round() as i16;
            self.bands_db_x10[i].store(stored, Ordering::Release);
        }
        self.dirty.store(true, Ordering::Release);
    }
}

impl Default for EqShared {
    fn default() -> Self {
        Self::new()
    }
}

/// 每解码线程一套的滤波链：持有各声道的双二阶状态和缓存的系数，
/// 只在观察到脏标记时才从 `EqShared` 重算。
pub struct EqProcessor {
    /// 6 组 5 个归一化系数
    coeffs: [[f32; 5]; BAND_COUNT],
    /// 每声道 × 每段的状态。声道按需增长 —— 立体声曲库不该为 8 声道付内存
    states: Vec<[BiquadState; BAND_COUNT]>,
    /// 缓存系数算出来时的采样率。单独记着，44.1k 的歌接 48k 的歌时
    /// 即使滑块没动也要重算
    cached_rate: f32,
    /// 滤波器前面那个线性增益，让级联峰值不超过 1
    preamp: f32,
    /// 新设置要求的增益。**下降立刻生效，回升跨一个缓冲**：
    /// 新的提升从下一个样本就起作用，压住它的衰减也必须同步；
    /// 而把衰减还回去可以慢一点，几个 dB 的跳变会被听成咔哒声。
    preamp_target: f32,
}

impl EqProcessor {
    pub fn new() -> Self {
        Self {
            coeffs: [[1.0, 0.0, 0.0, 0.0, 0.0]; BAND_COUNT],
            states: Vec::new(),
            cached_rate: 0.0,
            preamp: 1.0,
            preamp_target: 1.0,
        }
    }

    /// 清空所有声道的状态。seek、切歌或任何不连续之后都要调，避免残留记忆造成咔哒声。
    pub fn reset_states(&mut self) {
        for chan in self.states.iter_mut() {
            for st in chan.iter_mut() {
                st.reset();
            }
        }
    }

    /// 当前预衰减（线性），给界面显示用
    pub fn preamp(&self) -> f32 {
        self.preamp_target
    }

    fn recompute(&mut self, shared: &EqShared, sample_rate: f32) {
        let bands = shared.read_bands_db();
        for (i, &freq) in BAND_FREQS.iter().enumerate() {
            self.coeffs[i] = peaking_biquad(freq, sample_rate, bands[i], BAND_Q);
        }
        self.preamp_target = headroom_preamp(&self.coeffs, sample_rate);
        self.cached_rate = sample_rate;
    }

    /// 就地处理交错 f32 缓冲。旁路关闭时是一次原子读就返回。
    pub fn process(
        &mut self,
        buf: &mut [f32],
        channels: usize,
        sample_rate: f32,
        shared: &EqShared,
    ) {
        if !shared.is_enabled() || channels == 0 || buf.is_empty() {
            return;
        }
        let dirty = shared.dirty.swap(false, Ordering::AcqRel);
        if dirty || self.cached_rate != sample_rate {
            self.recompute(shared, sample_rate);
        }
        while self.states.len() < channels {
            self.states.push([BiquadState::default(); BAND_COUNT]);
        }
        let start = self.preamp.min(self.preamp_target);
        apply_preamp(buf, channels, start, self.preamp_target);
        self.preamp = self.preamp_target;

        let frames = buf.len() / channels;
        for f in 0..frames {
            for ch in 0..channels {
                let i = f * channels + ch;
                let mut x = buf[i];
                let chan_state = &mut self.states[ch];
                for (b, biquad) in chan_state.iter_mut().enumerate().take(BAND_COUNT) {
                    x = biquad.process(x, &self.coeffs[b]);
                }
                buf[i] = x;
            }
        }
    }
}

impl Default for EqProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_setting_leaves_signal_untouched() {
        let mut proc = EqProcessor::new();
        let shared = EqShared::new();
        shared.set_enabled(true);
        let mut buf = vec![0.5f32, -0.25, 0.125, -0.0625];
        let orig = buf.clone();
        proc.process(&mut buf, 2, 48_000.0, &shared);
        // 全平时预衰减精确 1.0，系数是单位脉冲 → 输出必须逐位相同
        assert_eq!(buf, orig);
    }

    #[test]
    fn bypass_skips_everything() {
        let mut proc = EqProcessor::new();
        let shared = EqShared::new();
        shared.set_band_db(0, 12.0);
        // enabled 仍是 false
        let mut buf = vec![1.0f32, 1.0, 1.0, 1.0];
        let orig = buf.clone();
        proc.process(&mut buf, 2, 48_000.0, &shared);
        assert_eq!(buf, orig);
    }

    #[test]
    fn preamp_keeps_boost_under_full_scale() {
        let mut proc = EqProcessor::new();
        let shared = EqShared::new();
        shared.set_enabled(true);
        shared.set_all_bands_db(&[12.0; BAND_COUNT]);
        // 处理一段直流 0.99，任何一点过冲都会被最后的 clamp 变成削波
        let mut buf = vec![0.99f32; 4800];
        proc.process(&mut buf, 2, 48_000.0, &shared);
        let peak = buf.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak <= 1.0, "peak {peak}");
        // 预衰减必须真的加上了（全段 +12 dB 时应该明显小于 1）
        assert!(proc.preamp() < 0.95, "preamp {}", proc.preamp());
    }

    #[test]
    fn cut_only_has_no_preamp() {
        let shared = EqShared::new();
        shared.set_enabled(true);
        shared.set_all_bands_db(&[-12.0; BAND_COUNT]);
        let mut proc = EqProcessor::new();
        let mut buf = vec![0.5f32; 64];
        proc.process(&mut buf, 2, 48_000.0, &shared);
        assert_eq!(proc.preamp(), 1.0);
    }

    #[test]
    fn sample_rate_change_forces_recompute() {
        let shared = EqShared::new();
        shared.set_enabled(true);
        shared.set_band_db(2, 9.0);
        let mut proc = EqProcessor::new();
        let mut a = vec![0.3f32; 256];
        proc.process(&mut a, 2, 44_100.0, &shared);
        let rate_after_first = proc.cached_rate;
        // 不置脏，只换采样率
        let mut b = vec![0.3f32; 256];
        proc.process(&mut b, 2, 96_000.0, &shared);
        assert_eq!(rate_after_first, 44_100.0);
        assert_eq!(proc.cached_rate, 96_000.0);
    }

    #[test]
    fn gains_are_stored_in_tenths_of_db() {
        let shared = EqShared::new();
        shared.set_band_db(0, -3.04);
        let bands = shared.read_bands_db();
        assert!((bands[0] + 3.0).abs() < 0.05, "{}", bands[0]);
    }

    #[test]
    fn out_of_range_gain_is_clamped() {
        let shared = EqShared::new();
        shared.set_band_db(1, 99.0);
        assert!((shared.read_bands_db()[1] - 12.0).abs() < 1e-6);
        shared.set_band_db(1, -99.0);
        assert!((shared.read_bands_db()[1] + 12.0).abs() < 1e-6);
    }
}
