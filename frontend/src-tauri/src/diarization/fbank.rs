//! Kaldi-compatible log-mel filterbank, the input of the CAM++ speaker-embedding model.
//!
//! Matches `kaldi-native-fbank` (and Kaldi `compute-fbank-feats`) with: 16 kHz, 25 ms frames,
//! 10 ms shift, `snip_edges`, no dither, DC removal, pre-emphasis 0.97, Povey window, 512-point
//! FFT, power spectrum, 80 mel bins from 20 Hz to Nyquist (Kaldi mel scale), natural log with an
//! epsilon floor. Checked against kaldi-native-fbank 1.x in the tests.

use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const SAMPLE_RATE: usize = 16_000;
pub const NUM_BINS: usize = 80;
const FRAME_LENGTH: usize = 400; // 25 ms
const FRAME_SHIFT: usize = 160; // 10 ms
const FFT_SIZE: usize = 512;
const PREEMPH: f32 = 0.97;
const LOW_FREQ: f32 = 20.0;

pub struct Fbank {
    window: Vec<f32>,
    /// For each mel bin: first FFT bin and its weights.
    banks: Vec<(usize, Vec<f32>)>,
    fft: Arc<dyn RealToComplex<f32>>,
}

impl Default for Fbank {
    fn default() -> Self {
        Self::new()
    }
}

impl Fbank {
    pub fn new() -> Self {
        let window = (0..FRAME_LENGTH)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI / (FRAME_LENGTH - 1) as f64;
                (0.5 - 0.5 * (a * i as f64).cos()).powf(0.85) as f32
            })
            .collect();
        Self { window, banks: mel_banks(), fft: RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE) }
    }

    pub fn num_frames(samples: usize) -> usize {
        if samples < FRAME_LENGTH {
            0
        } else {
            1 + (samples - FRAME_LENGTH) / FRAME_SHIFT
        }
    }

    /// Log-mel features, row-major `frames x 80`.
    pub fn compute(&self, samples: &[f32]) -> Vec<f32> {
        let frames = Self::num_frames(samples.len());
        let mut out = Vec::with_capacity(frames * NUM_BINS);
        let mut buf = vec![0f32; FFT_SIZE];
        let mut spectrum = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = vec![0f32; FFT_SIZE / 2 + 1];
        for f in 0..frames {
            let frame = &samples[f * FRAME_SHIFT..f * FRAME_SHIFT + FRAME_LENGTH];
            let mean = frame.iter().sum::<f32>() / FRAME_LENGTH as f32;
            buf[..FRAME_LENGTH].iter_mut().zip(frame).for_each(|(b, s)| *b = s - mean);
            for i in (1..FRAME_LENGTH).rev() {
                buf[i] -= PREEMPH * buf[i - 1];
            }
            buf[0] -= PREEMPH * buf[0];
            buf[..FRAME_LENGTH].iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
            buf[FRAME_LENGTH..].iter_mut().for_each(|b| *b = 0.0);
            self.fft
                .process_with_scratch(&mut buf, &mut spectrum, &mut scratch)
                .expect("fft sizes are fixed");
            power.iter_mut().zip(&spectrum).for_each(|(p, c)| *p = c.norm_sqr());
            for (start, weights) in &self.banks {
                let energy: f32 = weights.iter().zip(&power[*start..]).map(|(w, p)| w * p).sum();
                out.push(energy.max(f32::EPSILON).ln());
            }
        }
        out
    }

    /// Features with the per-utterance mean removed (CAM++ `feature_normalize_type: global-mean`).
    pub fn compute_mean_normalised(&self, samples: &[f32]) -> (Vec<f32>, usize) {
        let mut feats = self.compute(samples);
        let frames = feats.len() / NUM_BINS;
        if frames > 0 {
            let mut mean = [0f64; NUM_BINS];
            for row in feats.chunks(NUM_BINS) {
                mean.iter_mut().zip(row).for_each(|(m, v)| *m += *v as f64);
            }
            mean.iter_mut().for_each(|m| *m /= frames as f64);
            for row in feats.chunks_mut(NUM_BINS) {
                row.iter_mut().zip(&mean).for_each(|(v, m)| *v -= *m as f32);
            }
        }
        (feats, frames)
    }
}

fn mel(f: f32) -> f32 {
    1127.0 * (1.0 + f / 700.0).ln()
}

fn mel_banks() -> Vec<(usize, Vec<f32>)> {
    let num_fft_bins = FFT_SIZE / 2; // Kaldi leaves out the Nyquist bin
    let bin_width = SAMPLE_RATE as f32 / FFT_SIZE as f32;
    let (mel_low, mel_high) = (mel(LOW_FREQ), mel(SAMPLE_RATE as f32 / 2.0));
    let delta = (mel_high - mel_low) / (NUM_BINS + 1) as f32;
    (0..NUM_BINS)
        .map(|b| {
            let left = mel_low + b as f32 * delta;
            let center = left + delta;
            let right = center + delta;
            let mut first = None;
            let mut weights = Vec::new();
            for i in 0..num_fft_bins {
                let m = mel(bin_width * i as f32);
                if m > left && m < right {
                    first.get_or_insert(i);
                    weights.push(if m <= center { (m - left) / (center - left) } else { (right - m) / (right - center) });
                } else if first.is_some() {
                    break;
                }
            }
            (first.unwrap_or(0), weights)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Deterministic test signal, reproduced in the Python reference (see `reference_values`).
    pub(crate) fn test_signal(n: usize) -> Vec<f32> {
        let mut state: u32 = 12345;
        (0..n)
            .map(|i| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = ((state >> 16) & 0x7fff) as f32 / 32768.0 - 0.5;
                let t = i as f32 / 16000.0;
                0.3 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() + 0.1 * (2.0 * std::f32::consts::PI * 3000.0 * t).sin() + 0.05 * noise
            })
            .collect()
    }

    /// From kaldi-native-fbank 1.x on `test_signal(16000)`, same options:
    /// frames, then [frame 0 bins 0, 10, 40, 79], [frame 50 bins 5, 20, 60, 79].
    const REFERENCE: (usize, [f32; 4], [f32; 4]) = include!("fbank_reference.in");

    #[test]
    fn matches_kaldi_native_fbank() {
        let fb = Fbank::new();
        let feats = fb.compute(&test_signal(16000));
        let (frames, f0, f50) = REFERENCE;
        assert_eq!(feats.len() / NUM_BINS, frames);
        let got0 = [0, 10, 40, 79].map(|b| feats[b]);
        let got50 = [5, 20, 60, 79].map(|b| feats[50 * NUM_BINS + b]);
        for (g, r) in got0.iter().chain(&got50).zip(f0.iter().chain(&f50)) {
            assert!((g - r).abs() < 2e-3, "got {g}, kaldi {r}");
        }
    }

    #[test]
    fn frame_count_follows_snip_edges() {
        assert_eq!(Fbank::num_frames(399), 0);
        assert_eq!(Fbank::num_frames(400), 1);
        assert_eq!(Fbank::num_frames(16000), 98);
    }

    #[test]
    fn mean_normalisation_zeroes_every_bin() {
        let (feats, frames) = Fbank::new().compute_mean_normalised(&test_signal(8000));
        for b in 0..NUM_BINS {
            let mean: f32 = (0..frames).map(|f| feats[f * NUM_BINS + b]).sum::<f32>() / frames as f32;
            assert!(mean.abs() < 1e-4);
        }
    }
}
