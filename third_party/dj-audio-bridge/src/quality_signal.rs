//! Pure, bounded PCM evidence. Process execution belongs to the native converter.
use rustfft::{num_complex::Complex, FftPlanner};
#[derive(Debug)]
pub struct Signal {
    pub active: usize,
    pub grid16: bool,
    pub peak: Option<f64>,
    pub clipped: usize,
    pub cutoff: Option<f64>,
    pub edge: Option<(f64, f64)>,
}

pub fn signal(samples: &[i32], rate: u32, channels: usize) -> Signal {
    let active = samples.iter().filter(|s| s.unsigned_abs() > 65536).count();
    let grid16 = active > 1000
        && samples
            .iter()
            .filter(|s| s.unsigned_abs() > 65536 && (**s as u32 & 0xffff) == 0)
            .count()
            == active;
    let max = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f64 / 2147483648.0;
    let clipped = samples
        .iter()
        .filter(|s| s.unsigned_abs() as f64 >= 2147483648.0 * 0.99999)
        .count();
    let mut result = Signal {
        active,
        grid16,
        peak: if max > 0.0 {
            Some(20.0 * max.log10())
        } else {
            None
        },
        clipped,
        cutoff: None,
        edge: None,
    };
    // Analyze channels separately. Averaging antiphase stereo would hide content.
    const N: usize = 16384;
    if active < 1000
        || !(32000..=384000).contains(&rate)
        || !(1..=2).contains(&channels)
        || samples.len() / channels < N * 2
    {
        return result;
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(N);
    let hann: Vec<f64> = (0..N)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (N - 1) as f64).cos())
        .collect();
    let mut bands = vec![0.0; (rate as usize / 2) / 250 + 1];
    for channel in 0..channels {
        for start in (0..samples.len() / channels - N).step_by(N / 2) {
            let mut buffer: Vec<Complex<f64>> = (0..N)
                .map(|i| {
                    Complex::new(
                        samples[(start + i) * channels + channel] as f64 / 2147483648.0 * hann[i],
                        0.0,
                    )
                })
                .collect();
            fft.process(&mut buffer);
            for (i, b) in buffer.iter().enumerate().take(N / 2).skip(1) {
                bands[(i * rate as usize / N) / 250] += b.norm_sqr();
            }
        }
    }
    let db: Vec<f64> = bands.iter().map(|v| 10.0 * (v + 1e-30).log10()).collect();
    let peak = db.iter().skip(4).copied().fold(f64::NEG_INFINITY, f64::max);
    result.cutoff = db
        .iter()
        .enumerate()
        .skip(20)
        .filter(|(_, v)| **v > peak - 60.0)
        .map(|(i, _)| (i as f64 * 250.0 + 125.0).min(rate as f64 / 2.0))
        .next_back();
    // Narrow-band synth tones cannot establish a provenance verdict.
    let broad = db
        .iter()
        .skip(4)
        .take(28)
        .filter(|v| **v > peak - 30.0)
        .count()
        >= 12;
    if broad && db.len() > 44 {
        for i in 32..db.len() - 9 {
            let below = (db[i - 2] + db[i - 1]) / 2.0;
            let above = db[i + 1..i + 9].iter().sum::<f64>() / 8.0;
            let drop = below - above;
            if below > peak - 30.0
                && above < peak - 45.0
                && drop > 35.0
                && result.edge.map_or(true, |(_, old)| drop > old)
            {
                result.edge = Some((i as f64 * 250.0, drop));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_grid_is_evidence_not_header_claim() {
        let pcm: Vec<i32> = (0..50000)
            .map(|i| (((i * 977) % 20000) as i32 - 10000) << 16)
            .collect();
        let measured = signal(&pcm, 44100, 1);
        assert!(
            measured.grid16 && measured.active > 1000,
            "16-bit signal padded to 32 bits must be detected"
        );
    }
    #[test]
    fn silence_is_undetermined() {
        let s = signal(&vec![0; 50000], 96000, 1);
        assert!(s.active == 0 && s.cutoff.is_none() && !s.grid16);
    }
}
