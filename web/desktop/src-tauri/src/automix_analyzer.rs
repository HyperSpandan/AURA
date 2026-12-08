use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixCueAnalysis {
    pub bpm: Option<f64>,
    pub head_energy_db: f64,
    pub tail_energy_db: f64,
    /// Recommended seconds from start where incoming track should fade in.
    pub mix_in_sec: f64,
    /// Recommended seconds before track end where outgoing transition should begin.
    pub mix_out_before_end_sec: f64,
    pub crossfade_sec: f64,
}

impl Default for MixCueAnalysis {
    fn default() -> Self {
        Self {
            bpm: None,
            head_energy_db: -18.0,
            tail_energy_db: -18.0,
            mix_in_sec: 0.0,
            mix_out_before_end_sec: 8.0,
            crossfade_sec: 8.0,
        }
    }
}

/// Analyze a stereo PCM slice (e.g. 20s tail or head) for RMS energy and beat tempo (BPM).
pub fn analyze_pcm_segment(stereo: &[f32], sample_rate: u32, is_tail: bool) -> (f64, Option<f64>, f64) {
    if stereo.is_empty() || sample_rate == 0 {
        return (-60.0, None, 8.0);
    }
    let frames = stereo.len() / 2;
    if frames < sample_rate as usize {
        return (-60.0, None, 4.0);
    }

    // 50ms energy windows
    let win_frames = (sample_rate as usize / 20).max(1);
    let mut energies = Vec::with_capacity(frames / win_frames + 1);
    let mut total_sq = 0.0f64;

    for chunk in stereo.chunks_exact(win_frames * 2) {
        let mut sq = 0.0f64;
        for frame in chunk.chunks_exact(2) {
            let m = 0.5 * (frame[0] as f64 + frame[1] as f64);
            sq += m * m;
        }
        let rms = (sq / win_frames as f64).sqrt();
        energies.push(rms);
        total_sq += sq;
    }

    let overall_rms = (total_sq / frames as f64).sqrt();
    let overall_db = if overall_rms > 1e-6 {
        20.0 * overall_rms.log10()
    } else {
        -90.0
    };

    // Detect quiet outro / intro drop-off (threshold -34 dB)
    let quiet_thresh = 10f64.powf(-34.0 / 20.0);
    let suggested_fade = if is_tail {
        let mut quiet_windows = 0usize;
        for &e in energies.iter().rev() {
            if e < quiet_thresh {
                quiet_windows += 1;
            } else {
                break;
            }
        }
        let quiet_sec = quiet_windows as f64 * 0.05;
        (quiet_sec.max(5.0)).min(14.0)
    } else {
        let mut quiet_windows = 0usize;
        for &e in &energies {
            if e < quiet_thresh {
                quiet_windows += 1;
            } else {
                break;
            }
        }
        (quiet_windows as f64 * 0.05).min(6.0)
    };

    // Simple onset-flux autocorrelation BPM estimator (60..180 BPM range)
    let mut flux = vec![0.0f64; energies.len()];
    for i in 1..energies.len() {
        flux[i] = (energies[i] - energies[i - 1]).max(0.0);
    }
    let min_lag = (60.0f64 / 180.0 / 0.05).round() as usize; // 20Hz -> 6..20 windows
    let max_lag = (60.0f64 / 65.0 / 0.05).round() as usize;
    let mut best_lag = 0usize;
    let mut best_corr = 0.0f64;

    if flux.len() > max_lag + 4 {
        for lag in min_lag..=max_lag {
            let mut sum = 0.0f64;
            for i in 0..(flux.len() - lag) {
                sum += flux[i] * flux[i + lag];
            }
            if sum > best_corr {
                best_corr = sum;
                best_lag = lag;
            }
        }
    }

    let bpm = if best_lag > 0 && best_corr > 1e-4 {
        let raw = 60.0 / (best_lag as f64 * 0.05);
        Some((raw * 10.0).round() / 10.0)
    } else {
        None
    };

    (overall_db, bpm, suggested_fade)
}

pub struct MixAnalysisCache {
    entries: Mutex<HashMap<String, MixCueAnalysis>>,
}

impl MixAnalysisCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, key: &str) -> Option<MixCueAnalysis> {
        self.entries.lock().unwrap().get(key).cloned()
    }

    pub fn put(&self, key: String, val: MixCueAnalysis) {
        let mut g = self.entries.lock().unwrap();
        if g.len() > 256 {
            g.clear();
        }
        g.insert(key, val);
    }
}
