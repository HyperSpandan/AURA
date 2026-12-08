use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f64::consts::{LN_2, PI};
use std::sync::Arc;

/// Standard 10-band ISO graphic equalizer center frequencies (Hz).
pub const EQ_BAND_FREQS_HZ: [f64; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeqFilterKind {
    Peaking,
    LowShelf,
    HighShelf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeqBand {
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
    pub kind: PeqFilterKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp_db: f64,
    pub bands: [f64; 10],
    pub autoeq_preset: Option<String>,
    pub custom_peq: Vec<PeqBand>,
    pub loudness_norm: bool,
    pub target_lufs: f64,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands: [0.0; 10],
            autoeq_preset: None,
            custom_peq: Vec::new(),
            loudness_norm: true,
            target_lufs: -14.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoEqPresetInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub bands: [f64; 10],
}

pub fn builtin_autoeq_presets() -> Vec<AutoEqPresetInfo> {
    vec![
        AutoEqPresetInfo {
            id: "flat".into(),
            name: "Flat (Reference)".into(),
            category: "Studio".into(),
            bands: [0.0; 10],
        },
        AutoEqPresetInfo {
            id: "harman_2018".into(),
            name: "Harman Over-Ear Target".into(),
            category: "AutoEq".into(),
            bands: [3.2, 4.0, 2.2, 0.0, -0.8, 0.0, 1.5, 2.8, 1.8, 0.5],
        },
        AutoEqPresetInfo {
            id: "airpods_pro_2".into(),
            name: "AirPods Pro (2nd Gen) Clarity".into(),
            category: "Headphones".into(),
            bands: [1.5, 1.0, -0.5, -1.2, 0.4, 1.2, 2.2, 1.8, 0.8, 1.2],
        },
        AutoEqPresetInfo {
            id: "sony_xm5".into(),
            name: "Sony WH-1000XM5 Balanced".into(),
            category: "Headphones".into(),
            bands: [-2.5, -3.2, -2.0, -0.5, 1.0, 1.5, 2.4, 2.8, 2.0, 1.0],
        },
        AutoEqPresetInfo {
            id: "hd650".into(),
            name: "Sennheiser HD 650 Sub-Bass Lift".into(),
            category: "Headphones".into(),
            bands: [4.5, 3.0, 1.0, -0.5, 0.0, 0.5, 1.2, 2.0, 1.5, 1.0],
        },
        AutoEqPresetInfo {
            id: "bass_boost".into(),
            name: "Deep Bass".into(),
            category: "Mood".into(),
            bands: [5.0, 4.5, 3.0, 1.2, 0.0, 0.0, 0.5, 1.0, 1.2, 0.8],
        },
        AutoEqPresetInfo {
            id: "vocal_clarity".into(),
            name: "Vocal & Acoustic Clarity".into(),
            category: "Mood".into(),
            bands: [-1.5, -1.0, -0.5, 0.5, 1.8, 2.8, 3.0, 2.2, 1.0, 0.5],
        },
        AutoEqPresetInfo {
            id: "late_night".into(),
            name: "Late Night".into(),
            category: "Mood".into(),
            bands: [2.5, 2.0, 0.5, 0.0, 0.5, 1.2, 1.5, 1.0, -0.5, -1.5],
        },
    ]
}

/// Stereo biquad filter in Transposed Direct Form II with f64 state.
#[derive(Debug, Clone)]
pub struct StereoBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
}

impl StereoBiquad {
    pub fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn peaking(freq_hz: f64, q: f64, gain_db: f64, sample_rate: f64) -> Self {
        if gain_db.abs() < 0.01 || sample_rate <= 0.0 || freq_hz >= sample_rate * 0.49 {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn low_shelf(freq_hz: f64, q: f64, gain_db: f64, sample_rate: f64) -> Self {
        if gain_db.abs() < 0.01 || sample_rate <= 0.0 || freq_hz >= sample_rate * 0.49 {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let sqrt_a2 = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + sqrt_a2);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - sqrt_a2);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + sqrt_a2;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - sqrt_a2;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn high_shelf(freq_hz: f64, q: f64, gain_db: f64, sample_rate: f64) -> Self {
        if gain_db.abs() < 0.01 || sample_rate <= 0.0 || freq_hz >= sample_rate * 0.49 {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let sqrt_a2 = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + sqrt_a2);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - sqrt_a2);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + sqrt_a2;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - sqrt_a2;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn high_pass(freq_hz: f64, q: f64, sample_rate: f64) -> Self {
        if sample_rate <= 0.0 || freq_hz <= 15.0 || freq_hz >= sample_rate * 0.49 {
            return Self::identity();
        }
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn low_pass(freq_hz: f64, q: f64, sample_rate: f64) -> Self {
        if sample_rate <= 0.0 || freq_hz >= sample_rate * 0.45 {
            return Self::identity();
        }
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));

        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    /// Update coefficients while preserving filter state (click-free parameter changes).
    pub fn set_coeffs_from(&mut self, other: &StereoBiquad) {
        self.b0 = other.b0;
        self.b1 = other.b1;
        self.b2 = other.b2;
        self.a1 = other.a1;
        self.a2 = other.a2;
    }

    pub fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    #[inline(always)]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let xl = l as f64;
        let yl = self.b0 * xl + self.z1_l;
        self.z1_l = self.b1 * xl - self.a1 * yl + self.z2_l;
        self.z2_l = self.b2 * xl - self.a2 * yl;

        let xr = r as f64;
        let yr = self.b0 * xr + self.z1_r;
        self.z1_r = self.b1 * xr - self.a1 * yr + self.z2_r;
        self.z2_r = self.b2 * xr - self.a2 * yr;

        (yl as f32, yr as f32)
    }
}

/// Per-deck DJ filter stage for Automix (bass-swap HPF + treble-tame LPF).
#[derive(Debug, Clone)]
pub struct DeckDjFilter {
    hp: StereoBiquad,
    lp: StereoBiquad,
    hp_hz: f64,
    lp_hz: f64,
    sample_rate: f64,
}

impl DeckDjFilter {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            hp: StereoBiquad::identity(),
            lp: StereoBiquad::identity(),
            hp_hz: 10.0,
            lp_hz: 20_000.0,
            sample_rate: sample_rate as f64,
        }
    }

    pub fn set_cuts(&mut self, hp_hz: f64, lp_hz: f64) {
        let hp_clamped = hp_hz.clamp(10.0, 2000.0);
        let lp_clamped = lp_hz.clamp(200.0, 22_000.0);
        if (hp_clamped - self.hp_hz).abs() > 0.5 {
            self.hp_hz = hp_clamped;
            let next = StereoBiquad::high_pass(hp_clamped, 0.707, self.sample_rate);
            self.hp.set_coeffs_from(&next);
        }
        if (lp_clamped - self.lp_hz).abs() > 5.0 {
            self.lp_hz = lp_clamped;
            let next = StereoBiquad::low_pass(lp_clamped, 0.707, self.sample_rate);
            self.lp.set_coeffs_from(&next);
        }
    }

    pub fn reset(&mut self) {
        self.hp_hz = 10.0;
        self.lp_hz = 20_000.0;
        self.hp.set_coeffs_from(&StereoBiquad::identity());
        self.lp.set_coeffs_from(&StereoBiquad::identity());
        self.hp.reset();
        self.lp.reset();
    }

    #[inline(always)]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (l1, r1) = if self.hp_hz > 15.0 {
            self.hp.process_stereo(l, r)
        } else {
            (l, r)
        };
        if self.lp_hz < self.sample_rate * 0.44 {
            self.lp.process_stereo(l1, r1)
        } else {
            (l1, r1)
        }
    }
}

/// Master EQ + AutoEq + Headroom + Soft Limiter processor running at `output_sample_rate`.
pub struct MasterEqProcessor {
    sample_rate: f64,
    config: EqConfig,
    filters: Vec<StereoBiquad>,
    preamp_linear: f32,
}

impl MasterEqProcessor {
    pub fn new(sample_rate: u32) -> Self {
        let mut p = Self {
            sample_rate: sample_rate.max(8000) as f64,
            config: EqConfig::default(),
            filters: Vec::new(),
            preamp_linear: 1.0,
        };
        p.rebuild_filters();
        p
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8000) as f64;
        self.rebuild_filters();
    }

    pub fn config(&self) -> EqConfig {
        self.config.clone()
    }

    pub fn update_config(&mut self, cfg: EqConfig) {
        self.config = cfg;
        self.rebuild_filters();
    }

    fn rebuild_filters(&mut self) {
        self.filters.clear();
        if !self.config.enabled {
            self.preamp_linear = 1.0;
            return;
        }
        let mut max_boost = 0.0f64;
        // 1. Graphic 10-band EQ (Q ~ 1.414 = 1 octave)
        let q_10 = 1.0 / (2.0 * (LN_2 / 2.0).sinh());
        for (i, &freq) in EQ_BAND_FREQS_HZ.iter().enumerate() {
            let g = self.config.bands[i].clamp(-18.0, 18.0);
            if g > max_boost {
                max_boost = g;
            }
            if g.abs() >= 0.05 {
                self.filters
                    .push(StereoBiquad::peaking(freq, q_10, g, self.sample_rate));
            }
        }
        // 2. Custom PEQ stages (e.g. AutoEq parametric profiles)
        for band in &self.config.custom_peq {
            let g = band.gain_db.clamp(-24.0, 24.0);
            if g > max_boost {
                max_boost = g;
            }
            let f = match band.kind {
                PeqFilterKind::Peaking => {
                    StereoBiquad::peaking(band.freq_hz, band.q, g, self.sample_rate)
                }
                PeqFilterKind::LowShelf => {
                    StereoBiquad::low_shelf(band.freq_hz, band.q, g, self.sample_rate)
                }
                PeqFilterKind::HighShelf => {
                    StereoBiquad::high_shelf(band.freq_hz, band.q, g, self.sample_rate)
                }
            };
            self.filters.push(f);
        }
        // Automatic headroom compensation so boosted bands never clip.
        let total_preamp = self.config.preamp_db - max_boost.max(0.0);
        self.preamp_linear = 10f64.powf(total_preamp.clamp(-24.0, 12.0) / 20.0) as f32;
    }

    #[inline]
    pub fn process_buffer(&mut self, stereo: &mut [f32]) {
        if !self.config.enabled || self.filters.is_empty() {
            // Still apply soft-clip safety at +/- 0.999
            for s in stereo.iter_mut() {
                if s.abs() > 0.98 {
                    *s = s.tanh();
                }
            }
            return;
        }
        let preamp = self.preamp_linear;
        for frame in stereo.chunks_exact_mut(2) {
            let mut l = frame[0] * preamp;
            let mut r = frame[1] * preamp;
            for f in &mut self.filters {
                (l, r) = f.process_stereo(l, r);
            }
            frame[0] = if l.abs() > 0.98 { l.tanh() } else { l };
            frame[1] = if r.abs() > 0.98 { r.tanh() } else { r };
        }
    }
}

/// Compute ReplayGain / LUFS normalization linear gain from YouTube's `loudnessDb`
/// or measured LUFS. Targets `target_lufs` (default -14.0 LUFS), clamped safely.
pub fn compute_loudness_gain(loudness_db: Option<f64>, target_lufs: f64, enabled: bool) -> f32 {
    if !enabled {
        return 1.0;
    }
    let Some(track_db) = loudness_db else {
        return 1.0;
    };
    if !track_db.is_finite() {
        return 1.0;
    }
    // YouTube's `playerConfig.audioConfig.loudnessDb` is relative to -14 LUFS:
    // e.g. +4.0 means the track is 4 dB louder than -14 LUFS, so gain = -4 dB.
    // Standard ReplayGain/LUFS values are negative (e.g. -9.5 LUFS).
    let delta_db = if track_db > -20.0 && track_db < 20.0 && track_db > -3.0 {
        // Likely YouTube's loudnessDb offset relative to -14 LUFS
        (target_lufs - (-14.0)) - track_db
    } else {
        // Absolute LUFS measurement
        target_lufs - track_db
    };
    let clamped_db = delta_db.clamp(-14.0, 9.0);
    10f64.powf(clamped_db / 20.0) as f32
}

/// Real-time 1024-point Hann-windowed FFT spectrum analyzer outputting 32 smoothed bands (0..1).
pub struct SpectrumAnalyzer {
    fft: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    ring: Vec<f32>,
    ring_pos: usize,
    scratch: Vec<Complex<f32>>,
    smoothed: [f32; 32],
}

impl SpectrumAnalyzer {
    const FFT_SIZE: usize = 1024;

    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(Self::FFT_SIZE);
        let window: Vec<f32> = (0..Self::FFT_SIZE)
            .map(|i| {
                0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (Self::FFT_SIZE - 1) as f32).cos())
            })
            .collect();
        Self {
            fft,
            window,
            ring: vec![0.0; Self::FFT_SIZE],
            ring_pos: 0,
            scratch: vec![Complex::new(0.0, 0.0); Self::FFT_SIZE],
            smoothed: [0.0; 32],
        }
    }

    pub fn push_stereo(&mut self, stereo: &[f32]) {
        for frame in stereo.chunks_exact(2) {
            self.ring[self.ring_pos] = (frame[0] + frame[1]) * 0.5;
            self.ring_pos = (self.ring_pos + 1) % Self::FFT_SIZE;
        }
    }

    pub fn compute_bands(&mut self, sample_rate: u32) -> [f32; 32] {
        for i in 0..Self::FFT_SIZE {
            let idx = (self.ring_pos + i) % Self::FFT_SIZE;
            self.scratch[i] = Complex::new(self.ring[idx] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.scratch);

        let nyquist = (sample_rate as f32 * 0.5).max(8000.0);
        let min_hz = 28.0f32;
        let max_hz = nyquist.min(18_000.0);
        let bin_hz = sample_rate as f32 / Self::FFT_SIZE as f32;
        let half = Self::FFT_SIZE / 2;

        for band in 0..32 {
            let t0 = band as f32 / 32.0;
            let t1 = (band + 1) as f32 / 32.0;
            let f0 = min_hz * (max_hz / min_hz).powf(t0);
            let f1 = min_hz * (max_hz / min_hz).powf(t1);
            let b0 = ((f0 / bin_hz).floor() as usize).clamp(1, half - 1);
            let b1 = ((f1 / bin_hz).ceil() as usize).clamp(b0 + 1, half);

            let mut peak = 0.0f32;
            for b in b0..b1 {
                let mag = self.scratch[b].norm() / (Self::FFT_SIZE as f32 * 0.25);
                if mag > peak {
                    peak = mag;
                }
            }
            let db = 20.0 * (peak + 1e-6).log10();
            let norm = ((db + 64.0) / 64.0).clamp(0.0, 1.0);
            // Fast attack, smooth decay
            let prev = self.smoothed[band];
            self.smoothed[band] = if norm > prev {
                prev * 0.35 + norm * 0.65
            } else {
                prev * 0.78 + norm * 0.22
            };
        }
        self.smoothed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_headroom_prevents_clipping_on_boost() {
        let mut eq = MasterEqProcessor::new(48_000);
        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        cfg.bands[1] = 12.0;
        eq.update_config(cfg);

        let mut buf = vec![0.8f32; 2048];
        eq.process_buffer(&mut buf);
        for s in buf {
            assert!(s.abs() <= 1.0, "sample clipped: {s}");
        }
    }

    #[test]
    fn loudness_gain_attenuates_hot_youtube_tracks() {
        let g = compute_loudness_gain(Some(6.0), -14.0, true);
        assert!(g < 0.6 && g > 0.45, "expected ~0.501, got {g}");
    }

    #[test]
    fn spectrum_detects_1khz_tone() {
        let mut spec = SpectrumAnalyzer::new();
        let sr = 48_000.0f32;
        let mut buf = Vec::with_capacity(2048);
        for i in 0..1024 {
            let s = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin() * 0.5;
            buf.push(s);
            buf.push(s);
        }
        spec.push_stereo(&buf);
        let bands = spec.compute_bands(48_000);
        let max_idx = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert!(max_idx >= 14 && max_idx <= 20, "1kHz peak at band {max_idx}");
    }
}
