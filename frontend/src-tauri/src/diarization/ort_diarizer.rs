//! Default [`Diarizer`] (FR-5.2): pyannote segmentation-3.0 → CAM++ embeddings → average-linkage
//! clustering, on the ONNX Runtime Meetily already ships. A port of the prototype measured in
//! docs/ARCHITECTURE_NOTES.md §7 (the sherpa-onnx recipe).
//!
//! 1. Segmentation: 10 s windows every 2.5 s; each gives 589 frames × 3 local speakers (powerset).
//! 2. One embedding per (window, local speaker) from that speaker's active frames.
//! 3. Embeddings are clustered into global speakers (distance cut, or the speaker-count hint).
//! 4. Frame-level reconstruction: in each frame, the expected number of active speakers is taken
//!    from segmentation, and the clusters with the highest average activity are chosen.

use super::clustering::{self, Cut};
use super::fbank::Fbank;
use super::{models, Cancelled, DiarizationOutput, DiarizeOptions, Diarizer, Progress, SpeakerProfile, SpeakerTurn};
use anyhow::{anyhow, bail, Context, Result};
use ndarray::{Array2, Array3};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;

const SAMPLE_RATE: usize = 16_000;
const WINDOW: usize = 160_000; // 10 s, fixed by segmentation-3.0
const STEP: usize = 40_000; // 2.5 s
const LOCAL_SPEAKERS: usize = 3;
const SEG_BATCH: usize = 8;
/// A local speaker needs this many active frames (~0.17 s) and samples (0.25 s) for an embedding.
const MIN_ACTIVE_FRAMES: usize = 10;
const MIN_EMBED_SAMPLES: usize = 4_000;
/// Gaps shorter than this inside one speaker's speech are bridged.
const MERGE_GAP_S: f64 = 0.5;
const MIN_TURN_S: f64 = 0.05;
/// Without a speaker-count hint, a cluster with less speech than this is merged into the closest
/// remaining speaker (noise, laughter and cross-talk otherwise show up as phantom speakers).
const MIN_SPEAKER_S: f64 = 2.0;

/// Powerset class → active local speakers (segmentation-3.0: max 2 simultaneous of 3).
const POWERSET: [[bool; LOCAL_SPEAKERS]; 7] = [
    [false, false, false],
    [true, false, false],
    [false, true, false],
    [false, false, true],
    [true, true, false],
    [true, false, true],
    [false, true, true],
];

pub struct OrtDiarizer {
    segmentation: Session,
    embedding: Session,
    fbank: Fbank,
}

impl OrtDiarizer {
    /// Loads both models from `<models>/diarization`.
    pub fn load(models_root: &Path, threads: usize) -> Result<Self> {
        Self::from_files(
            &models::path(models_root, &models::SEGMENTATION),
            &models::path(models_root, &models::EMBEDDING),
            threads,
        )
    }

    pub fn from_files(segmentation: &Path, embedding: &Path, threads: usize) -> Result<Self> {
        crate::ensure_onnx_runtime_available()?;
        let session = |path: &Path| -> Result<Session> {
            Ok(Session::builder()?
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .with_intra_threads(threads.max(1))?
                .with_inter_threads(1)?
                .commit_from_file(path)
                .with_context(|| format!("loading {}", path.display()))?)
        };
        Ok(Self { segmentation: session(segmentation)?, embedding: session(embedding)?, fbank: Fbank::new() })
    }

    /// Active local speakers per frame, `[window][frame][speaker]`, plus frames per window.
    fn segment(&mut self, audio: &[f32], windows: usize, progress: &dyn Progress) -> Result<(Vec<Vec<[bool; LOCAL_SPEAKERS]>>, usize)> {
        let mut out = Vec::with_capacity(windows);
        let mut frames = 0;
        for first in (0..windows).step_by(SEG_BATCH) {
            if progress.is_cancelled() {
                return Err(Cancelled.into());
            }
            let count = SEG_BATCH.min(windows - first);
            let mut batch = Array3::<f32>::zeros((count, 1, WINDOW));
            for b in 0..count {
                let start = (first + b) * STEP;
                let end = (start + WINDOW).min(audio.len());
                if start < end {
                    batch.slice_mut(ndarray::s![b, 0, ..end - start]).assign(&ndarray::ArrayView1::from(&audio[start..end]));
                }
            }
            let outputs = self.segmentation.run(ort::inputs!["x" => Tensor::from_array(batch)?])?;
            let y = outputs["y"].try_extract_array::<f32>()?;
            let shape = y.shape().to_vec();
            if shape.len() != 3 || shape[2] != POWERSET.len() {
                bail!("unexpected segmentation output shape {:?}", shape);
            }
            frames = shape[1];
            for b in 0..count {
                out.push(
                    (0..frames)
                        .map(|f| {
                            let row = y.slice(ndarray::s![b, f, ..]);
                            let class = row.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i);
                            POWERSET[class]
                        })
                        .collect(),
                );
            }
            progress.report(0.3 * (first + count) as f32 / windows as f32);
        }
        Ok((out, frames))
    }

    fn embed(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        let (feats, frames) = self.fbank.compute_mean_normalised(samples);
        let input = Array3::from_shape_vec((1, frames, super::fbank::NUM_BINS), feats)?;
        let outputs = self.embedding.run(ort::inputs!["x" => Tensor::from_array(input)?])?;
        let e = outputs["embedding"].try_extract_array::<f32>()?;
        let mut v: Vec<f32> = e.iter().copied().collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_finite() || norm == 0.0 {
            bail!("degenerate speaker embedding");
        }
        v.iter_mut().for_each(|x| *x /= norm);
        Ok(v)
    }
}

/// One embedded (window, local speaker).
struct Item {
    window: usize,
    local: usize,
    embedding: Vec<f32>,
}

impl Diarizer for OrtDiarizer {
    fn name(&self) -> &'static str {
        "pyannote-seg3+campplus"
    }

    fn embedding_model(&self) -> &'static str {
        models::EMBEDDING_MODEL_ID
    }

    fn diarize(&mut self, audio: &[f32], options: &DiarizeOptions, progress: &dyn Progress) -> Result<DiarizationOutput> {
        if audio.len() < SAMPLE_RATE {
            return Ok(DiarizationOutput::default());
        }
        let windows = if audio.len() <= WINDOW { 1 } else { (audio.len() - WINDOW).div_ceil(STEP) + 1 };
        let (activity, frames) = self.segment(audio, windows, progress)?;
        if frames == 0 {
            return Err(anyhow!("segmentation returned no frames"));
        }
        let samples_per_frame = WINDOW as f64 / frames as f64;

        // 2. Embeddings.
        let mut items = Vec::new();
        let mut buffer = Vec::with_capacity(WINDOW);
        for (w, window_activity) in activity.iter().enumerate() {
            if progress.is_cancelled() {
                return Err(Cancelled.into());
            }
            let offset = w * STEP;
            for s in 0..LOCAL_SPEAKERS {
                if window_activity.iter().filter(|f| f[s]).count() < MIN_ACTIVE_FRAMES {
                    continue;
                }
                buffer.clear();
                for (start, end) in runs(window_activity.iter().map(|f| f[s])) {
                    let a = (offset + (start as f64 * samples_per_frame) as usize).min(audio.len());
                    let b = (offset + (end as f64 * samples_per_frame) as usize).min(audio.len());
                    buffer.extend_from_slice(&audio[a..b]);
                }
                if buffer.len() < MIN_EMBED_SAMPLES {
                    continue;
                }
                match self.embed(&buffer) {
                    Ok(embedding) => items.push(Item { window: w, local: s, embedding }),
                    Err(e) => log::debug!("diarization: skipped one embedding: {}", e),
                }
            }
            progress.report(0.3 + 0.65 * (w + 1) as f32 / windows as f32);
        }
        if items.is_empty() {
            return Ok(DiarizationOutput::default());
        }

        // 3. Clustering.
        let embeddings: Vec<Vec<f32>> = items.iter().map(|i| i.embedding.clone()).collect();
        let cut = match options.num_speakers {
            Some(k) if k > 0 => Cut::Count(k),
            _ => Cut::Distance(clustering::DEFAULT_DISTANCE),
        };
        let mut labels = clustering::cluster(&embeddings, cut);

        // 4. Reconstruction (+ tiny-cluster merge when the count was detected).
        let audio_s = audio.len() as f64 / SAMPLE_RATE as f64;
        let (mut output, speech) = reconstruct(&activity, frames, samples_per_frame, &items, &labels, audio_s);
        if options.num_speakers.is_none() {
            if let Some(merged) = merge_tiny_clusters(&embeddings, &labels, &speech) {
                labels = merged;
                output = reconstruct(&activity, frames, samples_per_frame, &items, &labels, audio_s).0;
            }
        }
        progress.report(1.0);
        Ok(output)
    }
}

/// `(start, end)` index ranges where `active` is true.
fn runs(active: impl Iterator<Item = bool>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    let mut n = 0;
    for (i, a) in active.enumerate() {
        n = i + 1;
        match (a, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, n));
    }
    out
}

fn reconstruct(
    activity: &[Vec<[bool; LOCAL_SPEAKERS]>],
    frames: usize,
    samples_per_frame: f64,
    items: &[Item],
    labels: &[usize],
    audio_s: f64,
) -> (DiarizationOutput, Vec<f64>) {
    let clusters = labels.iter().max().map_or(0, |m| m + 1);
    let offset = |w: usize| (w as f64 * STEP as f64 / samples_per_frame).round() as usize;
    let total = offset(activity.len().saturating_sub(1)) + frames + 1;

    let mut coverage = vec![0f32; total];
    let mut speaking = vec![0f32; total];
    for (w, window) in activity.iter().enumerate() {
        let o = offset(w);
        for (f, active) in window.iter().enumerate() {
            coverage[o + f] += 1.0;
            speaking[o + f] += active.iter().filter(|a| **a).count() as f32;
        }
    }
    let mut score = Array2::<f32>::zeros((total, clusters));
    for (item, &k) in items.iter().zip(labels) {
        let o = offset(item.window);
        for (f, active) in activity[item.window].iter().enumerate() {
            if active[item.local] {
                score[[o + f, k]] += 1.0;
            }
        }
    }

    let mut chosen = Array2::<bool>::from_elem((total, clusters), false);
    let mut order: Vec<usize> = (0..clusters).collect();
    for t in 0..total {
        let c = coverage[t].max(1.0);
        let n_active = (speaking[t] / c).round() as usize;
        if n_active == 0 {
            continue;
        }
        order.sort_by(|a, b| score[[t, *b]].total_cmp(&score[[t, *a]]));
        for &k in order.iter().take(n_active.min(clusters)) {
            if score[[t, k]] > 0.0 {
                chosen[[t, k]] = true;
            }
        }
    }

    let frame_s = samples_per_frame / SAMPLE_RATE as f64;
    let mut turns = Vec::new();
    for k in 0..clusters {
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in runs((0..total).map(|t| chosen[[t, k]])) {
            let (start, end) = (a as f64 * frame_s, (b as f64 * frame_s).min(audio_s));
            match merged.last_mut() {
                Some(last) if start - last.1 < MERGE_GAP_S => last.1 = end,
                _ => merged.push((start, end)),
            }
        }
        turns.extend(merged.into_iter().filter(|(a, b)| b - a > MIN_TURN_S).map(|(start, end)| SpeakerTurn { start, end, speaker: k }));
    }
    turns.sort_by(|a, b| a.start.total_cmp(&b.start));

    // Number speakers by first turn; speakers without turns are dropped.
    let mut map = vec![None; clusters];
    let mut next = 0;
    for t in &turns {
        if map[t.speaker].is_none() {
            map[t.speaker] = Some(next);
            next += 1;
        }
    }
    let mut speakers = vec![SpeakerProfile { embedding: Vec::new(), speech_seconds: 0.0 }; next];
    for (k, new) in map.iter().enumerate() {
        if let Some(new) = *new {
            speakers[new].embedding =
                clustering::centroid(items.iter().zip(labels).filter(|(_, l)| **l == k).map(|(i, _)| &i.embedding));
        }
    }
    let mut cluster_speech = vec![0f64; clusters];
    for t in turns.iter_mut() {
        cluster_speech[t.speaker] += t.end - t.start;
        t.speaker = map[t.speaker].unwrap();
        speakers[t.speaker].speech_seconds += t.end - t.start;
    }
    (DiarizationOutput { turns, speakers }, cluster_speech)
}

/// Relabels members of clusters with under [`MIN_SPEAKER_S`] of speech (`speech[k]`, seconds per
/// cluster label) to the closest remaining cluster. `None` when nothing changes or all are tiny.
fn merge_tiny_clusters(embeddings: &[Vec<f32>], labels: &[usize], speech: &[f64]) -> Option<Vec<usize>> {
    let clusters = speech.len();
    let big: Vec<usize> = (0..clusters).filter(|k| speech[*k] >= MIN_SPEAKER_S).collect();
    if big.is_empty() || big.len() == clusters {
        return None;
    }
    let centroids: Vec<Vec<f32>> = (0..clusters)
        .map(|k| clustering::centroid(embeddings.iter().zip(labels).filter(|(_, l)| **l == k).map(|(e, _)| e)))
        .collect();
    let target: Vec<usize> = (0..clusters)
        .map(|k| {
            if speech[k] >= MIN_SPEAKER_S {
                return k;
            }
            *big.iter()
                .min_by(|a, b| {
                    clustering::cosine_distance(&centroids[k], &centroids[**a])
                        .total_cmp(&clustering::cosine_distance(&centroids[k], &centroids[**b]))
                })
                .unwrap()
        })
        .collect();
    Some(clustering::relabel(&labels.iter().map(|l| target[*l]).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_finds_active_ranges() {
        let r = runs([false, true, true, false, true].into_iter());
        assert_eq!(r, vec![(1, 3), (4, 5)]);
        assert!(runs([false, false].into_iter()).is_empty());
        assert_eq!(runs([true].into_iter()), vec![(0, 1)]);
    }

    #[test]
    fn powerset_has_at_most_two_speakers() {
        assert!(POWERSET.iter().all(|p| p.iter().filter(|a| **a).count() <= 2));
        assert_eq!(POWERSET[0], [false; 3]);
    }

    fn item(window: usize, local: usize, e: &[f32]) -> Item {
        Item { window, local, embedding: e.to_vec() }
    }

    #[test]
    fn reconstruct_two_speakers_across_windows() {
        // Two windows of 10 frames, 1 s per frame for readability (STEP maps to an offset of 0.25 window).
        let spf = STEP as f64 / 2.0; // offset(1) = 2 frames, frame = 1.25 s
        let mut w0 = vec![[false; 3]; 10];
        let mut w1 = vec![[false; 3]; 10];
        (0..5).for_each(|f| w0[f][0] = true); // A at frames 0..5
        (6..10).for_each(|f| w0[f][1] = true); // B at frames 6..10
        (4..8).for_each(|f| w1[f][2] = true); // B again (global frames 6..10) as local speaker 2
        let items = [item(0, 0, &[1.0, 0.0]), item(0, 1, &[0.0, 1.0]), item(1, 2, &[0.0, 1.0])];
        let labels = [0, 1, 1];
        let (out, speech) = reconstruct(&[w0, w1], 10, spf, &items, &labels, 1e9);
        assert_eq!(speech.len(), 2);
        assert_eq!(out.speakers.len(), 2);
        let frame_s = spf / SAMPLE_RATE as f64;
        assert_eq!(out.turns[0], SpeakerTurn { start: 0.0, end: 5.0 * frame_s, speaker: 0 });
        assert_eq!(out.turns[1].speaker, 1);
        assert!((out.turns[1].start - 6.0 * frame_s).abs() < 1e-9);
        assert!((out.turns[1].end - 10.0 * frame_s).abs() < 1e-9);
    }

    #[test]
    fn tiny_cluster_is_merged_into_nearest_speaker() {
        let embeddings = vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![0.9, 0.1], vec![0.1, 0.9]];
        let labels = vec![0, 1, 2, 1];
        assert_eq!(merge_tiny_clusters(&embeddings, &labels, &[30.0, 20.0, 0.8]), Some(vec![0, 1, 0, 1]));
        assert_eq!(merge_tiny_clusters(&embeddings, &labels, &[30.0, 20.0, 5.0]), None);
        assert_eq!(merge_tiny_clusters(&embeddings, &labels, &[1.0, 1.0, 1.0]), None);
    }

    /// End-to-end on a synthetic meeting with a known reference (RTTM). Needs the two model files
    /// and a WAV + RTTM: `DIARIZATION_TEST_MODELS=<dir> DIARIZATION_TEST_MEETING=<path without ext>`.
    /// Prints confusion, speakers found and speed; asserts the speaker count and low confusion.
    #[test]
    fn synthetic_meeting_end_to_end() {
        let (Ok(models_dir), Ok(meeting)) = (std::env::var("DIARIZATION_TEST_MODELS"), std::env::var("DIARIZATION_TEST_MEETING")) else {
            eprintln!("skipping: DIARIZATION_TEST_* not set");
            return;
        };
        let models_dir = Path::new(&models_dir);
        let audio = crate::audio::decoder::decode_audio_file(Path::new(&format!("{meeting}.wav"))).unwrap().to_whisper_format();
        let reference = read_rttm(&format!("{meeting}.rttm"));
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        let mut d = OrtDiarizer::from_files(&models_dir.join(models::SEGMENTATION.path), &models_dir.join(models::EMBEDDING.path), threads).unwrap();
        let started = std::time::Instant::now();
        let out = d.diarize(&audio, &DiarizeOptions::default(), &super::super::NoProgress).unwrap();
        let elapsed = started.elapsed().as_secs_f64();
        let ref_speakers = reference.iter().map(|r| r.2.clone()).collect::<std::collections::BTreeSet<_>>().len();
        let confusion = confusion_rate(&reference, &out.turns);
        eprintln!(
            "audio {:.0}s, {:.1}s ({:.1}x realtime), speakers {} (ref {}), confusion {:.2}%",
            audio.len() as f64 / 16000.0,
            elapsed,
            audio.len() as f64 / 16000.0 / elapsed,
            out.speakers.len(),
            ref_speakers,
            confusion * 100.0
        );
        assert_eq!(out.speakers.len(), ref_speakers);
        assert!(confusion < 0.03);
    }

    fn read_rttm(path: &str) -> Vec<(f64, f64, String)> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f.len() > 7).then(|| {
                    let s: f64 = f[3].parse().unwrap();
                    (s, s + f[4].parse::<f64>().unwrap(), f[7].to_string())
                })
            })
            .collect()
    }

    /// Share of reference speech (10 ms frames, single-speaker reference) given to the wrong
    /// speaker under the best one-to-one mapping. Missed speech is not counted.
    fn confusion_rate(reference: &[(f64, f64, String)], turns: &[SpeakerTurn]) -> f64 {
        let names: Vec<String> = reference.iter().map(|r| r.2.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let hyp_n = turns.iter().map(|t| t.speaker + 1).max().unwrap_or(0);
        let mut counts = vec![vec![0usize; hyp_n]; names.len()];
        let mut total = 0;
        for (s, e, name) in reference {
            let r = names.iter().position(|n| n == name).unwrap();
            let mut t = *s;
            while t < *e {
                let hyps: Vec<usize> = turns.iter().filter(|x| x.start <= t && t < x.end).map(|x| x.speaker).collect();
                if !hyps.is_empty() {
                    total += 1;
                    for h in hyps {
                        counts[r][h] += 1;
                    }
                }
                t += 0.01;
            }
        }
        // Best mapping by brute force over permutations (few speakers in tests).
        fn best(counts: &[Vec<usize>], r: usize, used: &mut Vec<bool>) -> usize {
            if r == counts.len() {
                return 0;
            }
            let mut b = best(counts, r + 1, used);
            for h in 0..used.len() {
                if !used[h] {
                    used[h] = true;
                    b = b.max(counts[r][h] + best(counts, r + 1, used));
                    used[h] = false;
                }
            }
            b
        }
        let correct = best(&counts, 0, &mut vec![false; hyp_n]);
        1.0 - correct as f64 / total.max(1) as f64
    }
}
