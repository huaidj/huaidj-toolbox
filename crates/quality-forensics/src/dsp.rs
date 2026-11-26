//! 频谱基元：Hann 窗、PSD、分位、频带能量、分带相关。全部纯 Rust（rustfft）。

use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

/// 周期 Hann 窗（sum(w^2) = 0.75 N）。
pub fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let x = std::f32::consts::TAU * i as f32 / n as f32;
            0.5 - 0.5 * x.cos()
        })
        .collect()
}

pub struct Fft {
    n: usize,
    inner: std::sync::Arc<dyn rustfft::Fft<f32>>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    sum_w2: f32,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        let mut planner = FftPlanner::new();
        let inner = planner.plan_fft_forward(n);
        let scratch = vec![Complex32::new(0.0, 0.0); inner.get_inplace_scratch_len()];
        let window = hann(n);
        let sum_w2: f32 = window.iter().map(|w| w * w).sum();
        Self {
            n,
            inner,
            buf: vec![Complex32::new(0.0, 0.0); n],
            scratch,
            window,
            sum_w2,
        }
    }

    pub fn n(&self) -> usize {
        self.n
    }

    /// 加窗后的复数谱（未归一化）：供需要相位信息的检测（镜像相位一致性）使用。
    pub fn spectrum(&mut self, samples: &[f32]) -> Vec<Complex32> {
        debug_assert_eq!(samples.len(), self.n);
        for (i, s) in samples.iter().enumerate() {
            self.buf[i] = Complex32::new(s * self.window[i], 0.0);
        }
        self.inner.process_with_scratch(&mut self.buf, &mut self.scratch);
        self.buf.clone()
    }

    /// 由复数谱得到单边功率谱（归一化与 `power_spectrum` 一致）。
    pub fn power_from(&self, spec: &[Complex32]) -> Vec<f32> {
        let half = self.n / 2;
        let norm = 1.0 / (self.sum_w2 * self.n as f32);
        let mut out = vec![0.0f32; half + 1];
        out[0] = spec[0].norm_sqr() * norm;
        for (k, slot) in out.iter_mut().enumerate().take(half).skip(1) {
            *slot = spec[k].norm_sqr() * norm * 2.0;
        }
        out[half] = spec[half].norm_sqr() * norm;
        out
    }

    /// 计算单边功率谱（长度 n/2+1），归一化使 sum(P over bins)*df = 窗内均方。
    /// 直接返回幅度平方（未取 dB），调用方决定怎么聚合。
    pub fn power_spectrum(&mut self, samples: &[f32]) -> Vec<f32> {
        debug_assert_eq!(samples.len(), self.n);
        for (i, s) in samples.iter().enumerate() {
            let v = s * self.window[i];
            self.buf[i] = Complex32::new(v, 0.0);
        }
        self.inner.process_with_scratch(&mut self.buf, &mut self.scratch);
        let half = self.n / 2;
        let norm = 1.0 / (self.sum_w2 * self.n as f32); // 单 bin 归一化（含 fs 采样的单位化在调用方）
        let mut out = vec![0.0f32; half + 1];
        out[0] = self.buf[0].norm_sqr() * norm;
        for (k, slot) in out.iter_mut().enumerate().take(half).skip(1) {
            *slot = self.buf[k].norm_sqr() * norm * 2.0;
        }
        out[half] = self.buf[half].norm_sqr() * norm;
        out
    }

    /// 交叉谱：返回 (Xl * conj(Xr)) 的实部与模，用于分带相关。
    pub fn cross_spectrum(&mut self, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
        debug_assert_eq!(l.len(), self.n);
        debug_assert_eq!(r.len(), self.n);
        let spectra: Vec<Vec<Complex32>> = [l, r]
            .iter()
            .map(|samples| {
                for (i, s) in samples.iter().enumerate() {
                    self.buf[i] = Complex32::new(s * self.window[i], 0.0);
                }
                self.inner.process_with_scratch(&mut self.buf, &mut self.scratch);
                self.buf.clone()
            })
            .collect();
        let (xl, xr) = (&spectra[0], &spectra[1]);
        let half = self.n / 2;
        let mut pxx = vec![0.0f32; half + 1];
        let mut pyy = vec![0.0f32; half + 1];
        let mut pre = vec![0.0f32; half + 1];
        let mut pim = vec![0.0f32; half + 1];
        for k in 0..=half {
            let a = xl[k];
            let b = xr[k];
            pxx[k] = a.norm_sqr();
            pyy[k] = b.norm_sqr();
            let c = a * b.conj();
            pre[k] = c.re;
            pim[k] = c.im;
        }
        (pxx, pyy, pre, pim)
    }
}

pub fn db(x: f32) -> f32 {
    10.0 * (x.max(1e-30)).log10()
}

/// 完整复数谱（长度 n），供合成信号（滤波/镜像）使用。
pub fn fft_spectrum(x: &[f32]) -> Vec<Complex32> {
    let n = x.len();
    let mut planner = FftPlanner::new();
    let fwd = planner.plan_fft_forward(n);
    let mut buf: Vec<Complex32> = x.iter().map(|v| Complex32::new(*v, 0.0)).collect();
    fwd.process(&mut buf);
    buf
}

/// 由完整复数谱反变换回实数样本（长度 n）。
pub fn fft_inverse(spec: &[Complex32], n: usize) -> Vec<f32> {
    let mut planner = FftPlanner::new();
    let inv = planner.plan_fft_inverse(n);
    let mut buf: Vec<Complex32> = spec.to_vec();
    inv.process(&mut buf);
    let norm = 1.0 / n as f32;
    buf.iter().map(|c| c.re * norm).collect()
}

/// 反变换的复数版（保留虚部）：构造解析信号等需要。
pub fn fft_inverse_complex(spec: &[Complex32]) -> Vec<Complex32> {
    let n = spec.len();
    let mut planner = FftPlanner::new();
    let inv = planner.plan_fft_inverse(n);
    let mut buf: Vec<Complex32> = spec.to_vec();
    inv.process(&mut buf);
    let norm = 1.0 / n as f32;
    buf.iter()
        .map(|c| Complex32::new(c.re * norm, c.im * norm))
        .collect()
}

/// 频域掩码滤波（brick wall，供合成夹具/自检使用）。
pub fn fft_filter(x: &[f32], fs: f64, keep: impl Fn(f64) -> bool) -> Vec<f32> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let mut spec = fft_spectrum(x);
    let df = fs / n as f64;
    for (k, c) in spec.iter_mut().enumerate() {
        let f = if k <= n / 2 {
            k as f64 * df
        } else {
            (n - k) as f64 * df
        };
        if !keep(f) {
            *c = Complex32::new(0.0, 0.0);
        }
    }
    fft_inverse(&spec, n)
}

pub fn power_to_db(v: &[f32]) -> Vec<f32> {
    v.iter().map(|x| db(*x)).collect()
}

/// 滑动平均（半径 r）。
pub fn smooth(v: &[f32], r: usize) -> Vec<f32> {
    if r == 0 {
        return v.to_vec();
    }
    let n = v.len();
    let mut out = vec![0.0f32; n];
    let mut acc = 0.0f32;
    for i in 0..n {
        // 维护 [i-r, i+r] 的和（简单 O(n*r) 也不大，但保持线性）
        if i == 0 {
            for item in v.iter().take((r + 1).min(n)) {
                acc += *item;
            }
        } else {
            let add = i + r;
            if add < n {
                acc += v[add];
            }
            if i >= r + 1 {
                acc -= v[i - r - 1];
            }
        }
        let lo = i.saturating_sub(r);
        let hi = (i + r).min(n - 1);
        out[i] = acc / (hi - lo + 1) as f32;
    }
    out
}

pub fn percentile(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((s.len() - 1) as f64 * p).round() as usize;
    s[idx]
}

pub fn median(v: &[f32]) -> f32 {
    percentile(v, 0.5)
}

/// 频带内 bin 下标范围 [lo, hi]（含）。
pub fn bin_range(df: f64, bins: usize, lo_hz: f64, hi_hz: f64) -> (usize, usize) {
    let lo = ((lo_hz / df).ceil() as usize).min(bins - 1);
    let hi = ((hi_hz / df).floor() as usize).min(bins - 1).max(lo);
    (lo, hi)
}

pub fn band_mean_db(psd_db: &[f32], df: f64, lo_hz: f64, hi_hz: f64) -> f32 {
    let (lo, hi) = bin_range(df, psd_db.len(), lo_hz, hi_hz);
    let mut acc = 0.0f32;
    for v in &psd_db[lo..=hi] {
        acc += *v;
    }
    acc / (hi - lo + 1) as f32
}

pub fn band_power_mean(psd: &[f32], df: f64, lo_hz: f64, hi_hz: f64) -> f32 {
    let (lo, hi) = bin_range(df, psd.len(), lo_hz, hi_hz);
    let mut acc = 0.0f32;
    for v in &psd[lo..=hi] {
        acc += *v;
    }
    acc / (hi - lo + 1) as f32
}

/// Pearson 相关系数。
pub fn pearson(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n < 3 {
        return f32::NAN;
    }
    let (mut sa, mut sb) = (0.0f64, 0.0f64);
    for i in 0..n {
        sa += a[i] as f64;
        sb += b[i] as f64;
    }
    let (ma, mb) = (sa / n as f64, sb / n as f64);
    let (mut num, mut da, mut db) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let x = a[i] as f64 - ma;
        let y = b[i] as f64 - mb;
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da <= 0.0 || db <= 0.0 {
        return f32::NAN;
    }
    (num / (da.sqrt() * db.sqrt())) as f32
}

/// 谱平坦度（几何均值/算术均值），输入为功率谱切片。
pub fn flatness(psd: &[f32], lo: usize, hi: usize) -> f32 {
    let slice = &psd[lo..=hi.min(psd.len() - 1)];
    if slice.is_empty() {
        return f32::NAN;
    }
    let n = slice.len() as f64;
    let mut log_sum = 0.0f64;
    let mut sum = 0.0f64;
    for v in slice {
        let x = (*v).max(1e-30) as f64;
        log_sum += x.ln();
        sum += x;
    }
    ((log_sum / n).exp() / (sum / n)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hann_energy_matches_periodic_window() {
        // 峰值归一的 Hann 窗：sum(w²)/N = 3/8（周期窗，理论值），不是 0.75（那是 sum(w)²/N² 的错觉）。
        let w = hann(8192);
        let s: f32 = w.iter().map(|x| x * x).sum();
        assert!(
            (s / 8192.0 - 0.375).abs() < 2e-3,
            "sum(w^2)/N={}",
            s / 8192.0
        );
        assert!(w[0].abs() < 1e-6, "periodic Hann starts at 0");
        assert!((w[4096] - 1.0).abs() < 1e-3, "periodic Hann peaks at N/2");
    }

    #[test]
    fn pure_tone_lands_in_expected_bin() {
        let n = 4096usize;
        let fs = 44100.0f64;
        let f = 1000.0f64;
        let x: Vec<f32> = (0..n)
            .map(|i| (std::f64::consts::TAU * f * i as f64 / fs).sin() as f32)
            .collect();
        let mut fft = Fft::new(n);
        let p = fft.power_spectrum(&x);
        let df = fs / n as f64;
        let peak = p
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        let peak_hz = peak as f64 * df;
        assert!((peak_hz - f).abs() < 2.0 * df, "peak at {peak_hz}");
    }

    #[test]
    fn smooth_preserves_mean() {
        let v: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let s = smooth(&v, 3);
        let a: f32 = v.iter().sum::<f32>() / 100.0;
        let b: f32 = s.iter().sum::<f32>() / 100.0;
        assert!((a - b).abs() < 1e-3);
    }

    #[test]
    fn pearson_detects_sign() {
        let a: Vec<f32> = (0..50).map(|i| i as f32).collect();
        let b: Vec<f32> = (0..50).map(|i| -(i as f32)).collect();
        assert!(pearson(&a, &b) < -0.99);
        assert!(pearson(&a, &a) > 0.99);
    }
}
