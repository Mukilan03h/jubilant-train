//! Shruti inference on ONNX Runtime (FR-1.2).
//!
//! A line-by-line port of the reference decoder in `shruti_onnx` 0.2.0 (Udgam Labs, Apache-2.0):
//! three graphs (`frontend` audio → features, `encoder` features → cross-attention memory,
//! `decoder` one step with its state carried between calls), language detection from the
//! language-tag logits, greedy or 5-beam search with length-normalised scores, and SentencePiece
//! detokenisation. Matching the reference keeps our transcripts comparable with Udgam Labs'
//! published accuracy and lets `tests` check the port against reference output.

use ndarray::{Array1, Array2, ArrayD, Axis, IxDyn};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::tensor::TensorElementType;
use ort::value::{Tensor, ValueType};
use serde::Deserialize;
use std::path::Path;

pub const SAMPLE_RATE: usize = 16_000;
/// Cactus Whistle's base language tags; a Shruti model adds its own language to these.
const BASE_TAGS: [&str; 7] = ["en", "de", "fr", "es", "it", "nl", "pl"];
/// Audio at or below this peak is treated as digital silence (the engine returns nothing).
const SILENCE_PEAK: f32 = 1e-4;

#[derive(thiserror::Error, Debug)]
pub enum ShrutiError {
    #[error("ONNX Runtime error: {0}")]
    Ort(#[from] ort::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid shruti.json: {0}")]
    Metadata(String),
    #[error("tensor shape error: {0}")]
    Shape(#[from] ndarray::ShapeError),
    #[error("model graph mismatch: {0}")]
    Graph(String),
    #[error("language '{0}' is not supported by this model (use '{1}', 'en' or auto-detect)")]
    Language(String, String),
    #[error("ONNX Runtime unavailable: {0}")]
    RuntimeUnavailable(String),
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShrutiConfig {
    /// First id that is not a text piece: language tags start here.
    pub text: usize,
    pub languages: Vec<String>,
    pub hop: usize,
    pub max_tokens: usize,
    pub eos: i64,
    pub bos: i64,
}

#[derive(Deserialize)]
struct ShrutiMeta {
    config: ShrutiConfig,
    vocab: Vec<String>,
}

/// How to repeat loops are handled; see the model card ("Where it falls short").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopPolicy {
    /// Keep the model output as is (the reference default).
    #[default]
    Off,
    /// Keep the first copy of a pattern repeated 3+ times and drop what follows.
    Cut,
}

#[derive(Debug, Clone)]
pub struct DecodeOptions {
    /// `None` detects between the model's own language and English.
    pub language: Option<String>,
    /// 5 matches the engine; 1 is greedy and faster.
    pub beams: usize,
    pub window_s: f64,
    pub length_norm: bool,
    pub tok_per_s: f64,
    pub loops: LoopPolicy,
    /// Engine routing (FR-3.2): when the detected language is `language` with probability at least
    /// `min_prob`, stop after detection and return no text so another engine can transcribe.
    pub handoff: Option<Handoff>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    pub language: String,
    pub min_prob: f32,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self { language: None, beams: 5, window_s: 30.0, length_norm: true, tok_per_s: 12.0, loops: LoopPolicy::Off, handoff: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShrutiOutput {
    pub text: String,
    /// Language the decoder ran in (detected or forced); `None` for silent input.
    pub language: Option<String>,
    pub tokens: Vec<i64>,
    /// Probability of `language` against the other language tag; `None` when the language was forced.
    pub language_prob: Option<f32>,
    /// True when decoding stopped after detection because of `DecodeOptions::handoff`.
    pub handed_off: bool,
}

/// Probability of tag `a` against tag `b` from their logits (two-way softmax).
pub fn pair_probability(a: f32, b: f32) -> f32 {
    1.0 / (1.0 + (b - a).exp())
}

/// One decoder state tensor. `pos` is shared by the batch; every other state has the batch first.
#[derive(Clone)]
enum StateValue {
    F32(ArrayD<f32>),
    I64(ArrayD<i64>),
}

impl StateValue {
    fn select_rows(&self, rows: &[usize]) -> Self {
        match self {
            StateValue::F32(a) => StateValue::F32(a.select(Axis(0), rows)),
            StateValue::I64(a) => StateValue::I64(a.select(Axis(0), rows)),
        }
    }
}

struct StateSpec {
    name: String,
    elem: TensorElementType,
    /// Declared shape with symbolic dims as 0 (empty past), batch dim replaced at init.
    dims: Vec<usize>,
}

pub struct ShrutiModel {
    frontend: Session,
    encoder: Session,
    decoder: Session,
    cfg: ShrutiConfig,
    vocab: Vec<String>,
    state_specs: Vec<StateSpec>,
    /// (model's own language, "en")
    languages: (String, String),
}

impl ShrutiModel {
    /// Loads `frontend.onnx`, `encoder.onnx`, `decoder.onnx` and `shruti.json` from `dir`.
    pub fn load(dir: &Path, threads: usize) -> Result<Self, ShrutiError> {
        crate::ensure_onnx_runtime_available()
            .map_err(|e| ShrutiError::RuntimeUnavailable(e.to_string()))?;
        let meta: ShrutiMeta = serde_json::from_slice(&std::fs::read(dir.join("shruti.json"))?)
            .map_err(|e| ShrutiError::Metadata(e.to_string()))?;
        Self::validate_meta(&meta)?;

        let session = |file: &str| -> Result<Session, ShrutiError> {
            Ok(Session::builder()?
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .with_intra_threads(threads.max(1))?
                .with_inter_threads(1)?
                .commit_from_file(dir.join(file))?)
        };
        let frontend = session("frontend.onnx")?;
        let encoder = session("encoder.onnx")?;
        let decoder = session("decoder.onnx")?;

        if decoder.inputs.len() < 3 || decoder.inputs[0].name != "tokens" || decoder.inputs[1].name != "cross" {
            return Err(ShrutiError::Graph("decoder inputs must start with tokens, cross".into()));
        }
        let mut state_specs = Vec::new();
        for input in decoder.inputs.iter().skip(2) {
            let ValueType::Tensor { ty, shape, .. } = &input.input_type else {
                return Err(ShrutiError::Graph(format!("decoder input {} is not a tensor", input.name)));
            };
            if !matches!(ty, TensorElementType::Float32 | TensorElementType::Int64) {
                return Err(ShrutiError::Graph(format!("decoder input {} has type {:?}", input.name, ty)));
            }
            let dims = shape.iter().map(|&d| if d < 0 { 0 } else { d as usize }).collect();
            state_specs.push(StateSpec { name: input.name.clone(), elem: *ty, dims });
        }
        for spec in &state_specs {
            let out = format!("new_{}", spec.name);
            if !decoder.outputs.iter().any(|o| o.name == out) {
                return Err(ShrutiError::Graph(format!("decoder has no output {}", out)));
            }
        }

        let own = meta
            .config
            .languages
            .iter()
            .find(|l| !BASE_TAGS.contains(&l.as_str()))
            .cloned()
            .ok_or_else(|| ShrutiError::Metadata("no model language besides the base tags".into()))?;

        Ok(Self {
            frontend,
            encoder,
            decoder,
            languages: (own, "en".to_string()),
            cfg: meta.config,
            vocab: meta.vocab,
            state_specs,
        })
    }

    fn validate_meta(meta: &ShrutiMeta) -> Result<(), ShrutiError> {
        let c = &meta.config;
        if meta.vocab.len() < c.text || c.hop == 0 || c.max_tokens < 3 {
            return Err(ShrutiError::Metadata("inconsistent config".into()));
        }
        if !c.languages.iter().any(|l| l == "en") {
            return Err(ShrutiError::Metadata("model has no English tag".into()));
        }
        Ok(())
    }

    /// The model's own language code (e.g. "ta").
    pub fn language(&self) -> &str {
        &self.languages.0
    }

    fn tag(&self, language: &str) -> i64 {
        let i = self.cfg.languages.iter().position(|l| l == language).expect("validated language");
        (self.cfg.text + i) as i64
    }

    fn normalise_language(&self, language: &str) -> Result<String, ShrutiError> {
        let l = language.trim().to_lowercase();
        let l = if l == "english" { "en".to_string() } else { l };
        if l == self.languages.0 || l == self.languages.1 {
            Ok(l)
        } else {
            Err(ShrutiError::Language(language.to_string(), self.languages.0.clone()))
        }
    }

    /// Transcribes 16 kHz mono samples in [-1, 1]. Audio longer than `window_s` is cut into equal
    /// windows (as the reference package does) and the texts are joined with spaces.
    pub fn transcribe(&mut self, audio: &[f32], opts: &DecodeOptions) -> Result<ShrutiOutput, ShrutiError> {
        let forced = match &opts.language {
            Some(l) if !l.trim().is_empty() && l.trim() != "auto" => Some(self.normalise_language(l)?),
            _ => None,
        };
        let peak = audio.iter().fold(0f32, |m, x| m.max(x.abs()));
        if audio.is_empty() || peak < SILENCE_PEAK {
            return Ok(ShrutiOutput { text: String::new(), language: forced, tokens: vec![], language_prob: None, handed_off: false });
        }

        let window = (opts.window_s * SAMPLE_RATE as f64) as usize;
        let n = ((audio.len() as f64 / window as f64).ceil() as usize).max(1);
        let mut texts = Vec::new();
        let mut tokens = Vec::new();
        let mut language = None;
        let mut language_prob = None;
        // Only the first window may hand the segment off; later windows always decode.
        let later = DecodeOptions { handoff: None, ..opts.clone() };
        for (i, part) in array_split(audio, n).into_iter().enumerate() {
            let out = self.transcribe_window(part, forced.clone(), if i == 0 { opts } else { &later })?;
            if out.handed_off {
                return Ok(out);
            }
            if language.is_none() {
                language = out.language.clone();
                language_prob = out.language_prob;
            }
            if !out.text.is_empty() {
                texts.push(out.text);
            }
            tokens.extend(out.tokens);
        }
        Ok(ShrutiOutput { text: texts.join(" "), language, tokens, language_prob, handed_off: false })
    }

    fn encode(&mut self, wav: &[f32]) -> Result<ArrayD<f32>, ShrutiError> {
        let audio = Array2::from_shape_vec((1, wav.len()), wav.to_vec())?;
        let out = self.frontend.run(ort::inputs!["audio" => Tensor::from_array(audio)?])?;
        let feats = out["features"].try_extract_array::<f32>()?.to_owned();
        let frames = Array1::from_vec(vec![(wav.len() / self.cfg.hop) as i64]);
        let out = self
            .encoder
            .run(ort::inputs!["features" => Tensor::from_array(feats)?, "frames" => Tensor::from_array(frames)?])?;
        Ok(out["cross"].try_extract_array::<f32>()?.to_owned())
    }

    fn init_state(&self, batch: usize) -> Vec<StateValue> {
        self.state_specs
            .iter()
            .map(|spec| {
                if spec.name == "pos" {
                    return StateValue::I64(ArrayD::zeros(IxDyn(&[1])));
                }
                let mut dims = spec.dims.clone();
                if let Some(first) = dims.first_mut() {
                    *first = batch;
                }
                match spec.elem {
                    TensorElementType::Int64 => StateValue::I64(ArrayD::zeros(IxDyn(&dims))),
                    _ => StateValue::F32(ArrayD::zeros(IxDyn(&dims))),
                }
            })
            .collect()
    }

    /// One decoder call. Returns logits `[batch, vocab]` with ids from `text` up masked to -inf,
    /// and the new state.
    fn step(
        &mut self,
        tokens: Array2<i64>,
        cross: &ArrayD<f32>,
        state: &[StateValue],
    ) -> Result<(Array2<f32>, Vec<StateValue>), ShrutiError> {
        self.step_with_mask(tokens, cross, state, true)
    }

    fn step_with_mask(
        &mut self,
        tokens: Array2<i64>,
        cross: &ArrayD<f32>,
        state: &[StateValue],
        mask_non_text: bool,
    ) -> Result<(Array2<f32>, Vec<StateValue>), ShrutiError> {
        let mut inputs: Vec<(String, ort::session::SessionInputValue<'_>)> = Vec::with_capacity(2 + state.len());
        inputs.push(("tokens".into(), Tensor::from_array(tokens)?.into()));
        inputs.push(("cross".into(), ort::value::TensorRef::from_array_view(cross.view())?.into()));
        for (spec, value) in self.state_specs.iter().zip(state) {
            let v: ort::session::SessionInputValue<'_> = match value {
                StateValue::F32(a) => ort::value::TensorRef::from_array_view(a.view())?.into(),
                StateValue::I64(a) => ort::value::TensorRef::from_array_view(a.view())?.into(),
            };
            inputs.push((spec.name.clone(), v));
        }
        let outputs = self.decoder.run(inputs)?;
        let logits = outputs["logits"].try_extract_array::<f32>()?;
        let shape = logits.shape().to_vec();
        if shape.len() != 3 {
            return Err(ShrutiError::Graph(format!("logits shape {:?}", shape)));
        }
        let mut logits = logits.index_axis(Axis(1), shape[1] - 1).to_owned().into_dimensionality::<ndarray::Ix2>()?;
        if mask_non_text {
            let text = self.cfg.text.min(shape[2]);
            logits.slice_mut(ndarray::s![.., text..]).fill(f32::NEG_INFINITY);
        }

        let mut new_state = Vec::with_capacity(state.len());
        for spec in &self.state_specs {
            let value = &outputs[format!("new_{}", spec.name).as_str()];
            new_state.push(match spec.elem {
                TensorElementType::Int64 => StateValue::I64(value.try_extract_array::<i64>()?.to_owned()),
                _ => StateValue::F32(value.try_extract_array::<f32>()?.to_owned()),
            });
        }
        Ok((logits, new_state))
    }

    fn transcribe_window(
        &mut self,
        wav: &[f32],
        forced: Option<String>,
        opts: &DecodeOptions,
    ) -> Result<ShrutiOutput, ShrutiError> {
        let cross = self.encode(wav)?;
        let cap = ((self.cfg.max_tokens - 2) as f64).min(wav.len() as f64 / SAMPLE_RATE as f64 * opts.tok_per_s + 8.0) as usize;
        let state = self.init_state(1);
        let bos = self.cfg.bos;

        let (mut lg, mut st, language, language_prob) = match forced {
            None => {
                // Detection compares the language-tag logits, so this first step is not masked.
                let (lg, st) = self.step_with_mask(Array2::from_elem((1, 1), bos), &cross, &state, false)?;
                let (own, en) = (self.languages.0.clone(), self.languages.1.clone());
                let (l_own, l_en) = (lg[[0, self.tag(&own) as usize]], lg[[0, self.tag(&en) as usize]]);
                // Python's max() keeps the first of equal values: the model's own language.
                let (language, prob) = if l_en > l_own { (en, pair_probability(l_en, l_own)) } else { (own, pair_probability(l_own, l_en)) };
                if let Some(h) = &opts.handoff {
                    if h.language == language && prob >= h.min_prob {
                        return Ok(ShrutiOutput {
                            text: String::new(),
                            language: Some(language),
                            tokens: vec![],
                            language_prob: Some(prob),
                            handed_off: true,
                        });
                    }
                }
                let tag = self.tag(&language);
                let (lg, st) = self.step(Array2::from_elem((1, 1), tag), &cross, &st)?;
                (lg, st, language, Some(prob))
            }
            Some(language) => {
                let tag = self.tag(&language);
                let tokens = Array2::from_shape_vec((1, 2), vec![bos, tag])?;
                let (lg, st) = self.step(tokens, &cross, &state)?;
                (lg, st, language, None)
            }
        };

        let tidy = |ids: Vec<i64>| if opts.loops == LoopPolicy::Cut { cut_loops(&ids, 8, 3) } else { ids };
        let eos = self.cfg.eos;

        if opts.beams <= 1 {
            let mut ids = Vec::new();
            for _ in 0..cap {
                let k = argmax(lg.row(0).iter().copied()) as i64;
                if k == eos {
                    break;
                }
                ids.push(k);
                let (l, s) = self.step(Array2::from_elem((1, 1), k), &cross, &st)?;
                lg = l;
                st = s;
            }
            let ids = tidy(ids);
            return Ok(ShrutiOutput { text: self.detok(&ids), language: Some(language), tokens: ids, language_prob, handed_off: false });
        }

        let beams = opts.beams;
        let norm = |score: f64, len: usize| if opts.length_norm { score / (len as f64 + 1.0) } else { score };

        let lp = log_softmax(lg.row(0).iter().copied());
        let first = top_k(&lp.iter().map(|&x| x as f64).collect::<Vec<_>>(), beams);
        let mut seqs: Vec<Vec<i64>> = first.iter().map(|&k| vec![k as i64]).collect();
        let mut scores: Vec<f64> = first.iter().map(|&k| lp[k] as f64).collect();
        let mut finished: Vec<(f64, Vec<i64>)> = Vec::new();
        let mut live = Vec::new();
        for (i, s) in seqs.iter().enumerate() {
            if *s.last().unwrap() == eos {
                finished.push((scores[i], s[..s.len() - 1].to_vec()));
            } else {
                live.push(i);
            }
        }
        seqs = live.iter().map(|&i| seqs[i].clone()).collect();
        scores = live.iter().map(|&i| scores[i]).collect();
        let rows = vec![0usize; seqs.len()];
        st = st
            .iter()
            .zip(&self.state_specs)
            .map(|(v, spec)| if spec.name == "pos" { v.clone() } else { v.select_rows(&rows) })
            .collect();

        for _ in 0..cap.saturating_sub(1) {
            if seqs.is_empty() {
                break;
            }
            let tokens = Array2::from_shape_vec((seqs.len(), 1), seqs.iter().map(|s| *s.last().unwrap()).collect())?;
            let (lg, new_st) = self.step(tokens, &cross, &st)?;
            st = new_st;
            let vocab = lg.shape()[1];
            let mut cand: Vec<f64> = Vec::with_capacity(seqs.len() * vocab);
            for (b, row) in lg.outer_iter().enumerate() {
                let lp = log_softmax(row.iter().copied());
                cand.extend(lp.iter().map(|&x| scores[b] + x as f64));
            }
            let mut new_seqs = Vec::new();
            let mut new_scores = Vec::new();
            let mut src = Vec::new();
            for flat in top_k(&cand, 2 * beams) {
                let (b, k) = (flat / vocab, (flat % vocab) as i64);
                if k == eos {
                    finished.push((cand[flat], seqs[b].clone()));
                } else {
                    let mut s = seqs[b].clone();
                    s.push(k);
                    new_seqs.push(s);
                    new_scores.push(cand[flat]);
                    src.push(b);
                }
                if new_seqs.len() == beams {
                    break;
                }
            }
            let best_done = finished.iter().map(|(sc, s)| norm(*sc, s.len())).fold(f64::NEG_INFINITY, f64::max);
            let best_live = new_scores
                .iter()
                .zip(&new_seqs)
                .map(|(sc, s)| norm(*sc, s.len()))
                .fold(f64::NEG_INFINITY, f64::max);
            if finished.len() >= beams && (new_scores.is_empty() || best_live < best_done) {
                break;
            }
            seqs = new_seqs;
            scores = new_scores;
            st = st
                .iter()
                .zip(&self.state_specs)
                .map(|(v, spec)| if spec.name == "pos" { v.clone() } else { v.select_rows(&src) })
                .collect();
        }
        if finished.is_empty() {
            finished = scores.into_iter().zip(seqs).collect();
        }
        // max() with a key keeps the first maximal element.
        let mut best: Option<&(f64, Vec<i64>)> = None;
        for f in &finished {
            if best.map(|b| norm(f.0, f.1.len()) > norm(b.0, b.1.len())).unwrap_or(true) {
                best = Some(f);
            }
        }
        let ids = tidy(best.map(|b| b.1.clone()).unwrap_or_default());
        Ok(ShrutiOutput { text: self.detok(&ids), language: Some(language), tokens: ids, language_prob, handed_off: false })
    }

    /// SentencePiece pieces to text: a leading ▁ is a space, `<0xNN>` pieces are raw UTF-8 bytes,
    /// other `<...>` pieces are dropped. Invalid UTF-8 is skipped, as Python's `errors="ignore"`.
    pub fn detok(&self, ids: &[i64]) -> String {
        detok_pieces(ids.iter().filter_map(|&i| self.vocab.get(i as usize).map(String::as_str)))
    }
}

pub(crate) fn detok_pieces<'a>(pieces: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    let mut raw: Vec<u8> = Vec::new();
    for p in pieces {
        if p.len() == 6 && p.starts_with("<0x") && p.ends_with('>') {
            if let Ok(b) = u8::from_str_radix(&p[3..5], 16) {
                raw.push(b);
                continue;
            }
        }
        if !raw.is_empty() {
            out.push_str(&utf8_ignore(&raw));
            raw.clear();
        }
        if !(p.starts_with('<') && p.ends_with('>')) {
            out.push_str(p);
        }
    }
    if !raw.is_empty() {
        out.push_str(&utf8_ignore(&raw));
    }
    out.replace('\u{2581}', " ").trim().to_string()
}

fn utf8_ignore(mut bytes: &[u8]) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (valid, rest) = bytes.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                match e.error_len() {
                    Some(n) => bytes = &rest[n..],
                    None => return out, // truncated sequence at the end
                }
            }
        }
    }
}

/// numpy.array_split: `n` parts, the first `len % n` one sample longer.
fn array_split(x: &[f32], n: usize) -> Vec<&[f32]> {
    let (q, r) = (x.len() / n, x.len() % n);
    let mut parts = Vec::with_capacity(n);
    let mut start = 0;
    for i in 0..n {
        let len = q + usize::from(i < r);
        parts.push(&x[start..start + len]);
        start += len;
    }
    parts
}

/// Log-softmax in f32, as numpy computes it on the decoder's float32 logits.
fn log_softmax(x: impl Iterator<Item = f32> + Clone) -> Vec<f32> {
    let max = x.clone().fold(f32::NEG_INFINITY, f32::max);
    let shifted: Vec<f32> = x.map(|v| v - max).collect();
    let sum: f32 = shifted.iter().map(|v| v.exp()).sum();
    let log_sum = sum.ln();
    shifted.into_iter().map(|v| v - log_sum).collect()
}

fn argmax(x: impl Iterator<Item = f32>) -> usize {
    let mut best = (0usize, f32::NEG_INFINITY);
    for (i, v) in x.enumerate() {
        if v > best.1 {
            best = (i, v);
        }
    }
    best.0
}

/// Indices of the `k` largest values, largest first (ties: lower index first).
fn top_k(values: &[f64], k: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..values.len()).filter(|&i| values[i] > f64::NEG_INFINITY).collect();
    let k = k.min(idx.len());
    if k == 0 {
        return vec![];
    }
    let cmp = |a: &usize, b: &usize| values[*b].total_cmp(&values[*a]).then(a.cmp(b));
    if k < idx.len() {
        idx.select_nth_unstable_by(k - 1, cmp);
        idx.truncate(k);
    }
    idx.sort_by(cmp);
    idx
}

/// Cut a token loop (a pattern of up to `max_period` tokens repeated `repeats`+ times back to back):
/// keep its first copy.
pub(crate) fn cut_loops(ids: &[i64], max_period: usize, repeats: usize) -> Vec<i64> {
    let n = ids.len();
    for start in 0..n {
        for k in 1..=max_period {
            if start + k * repeats > n {
                break;
            }
            let pat = &ids[start..start + k];
            if (1..repeats).all(|r| &ids[start + r * k..start + (r + 1) * k] == pat) {
                return ids[..start + k].to_vec();
            }
        }
    }
    ids.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detok_handles_spaces_bytes_and_specials() {
        let pieces = ["▁வணக்கம்", "▁hello", "<s>", "<0xE0>", "<0xAE>", "<0x85>", "▁x"];
        assert_eq!(detok_pieces(pieces.iter().copied()), "வணக்கம் helloஅ x");
        // Invalid bytes are ignored, not replaced.
        assert_eq!(detok_pieces(["▁a", "<0xFF>", "▁b"].iter().copied()), "a b");
        // A truncated multi-byte sequence at the end is dropped.
        assert_eq!(detok_pieces(["▁a", "<0xE0>", "<0xAE>"].iter().copied()), "a");
    }

    #[test]
    fn array_split_matches_numpy() {
        let x: Vec<f32> = (0..10).map(|i| i as f32).collect();
        let parts = array_split(&x, 3);
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![4, 3, 3]);
        assert_eq!(parts[1][0], 4.0);
        assert_eq!(array_split(&x, 1)[0].len(), 10);
    }

    #[test]
    fn cut_loops_keeps_first_copy() {
        assert_eq!(cut_loops(&[1, 2, 3, 3, 3, 4], 8, 3), vec![1, 2, 3]);
        assert_eq!(cut_loops(&[1, 2, 5, 6, 5, 6, 5, 6, 9], 8, 3), vec![1, 2, 5, 6]);
        assert_eq!(cut_loops(&[1, 2, 1, 2], 8, 3), vec![1, 2, 1, 2]);
    }

    #[test]
    fn top_k_orders_and_skips_neg_inf() {
        let v = [0.1, f64::NEG_INFINITY, 0.5, 0.5, -1.0];
        assert_eq!(top_k(&v, 3), vec![2, 3, 0]);
        assert_eq!(top_k(&v, 10).len(), 4);
    }

    #[test]
    fn log_softmax_sums_to_one() {
        let lp = log_softmax([1.0f32, 2.0, f32::NEG_INFINITY].into_iter());
        let s: f32 = lp.iter().map(|v| v.exp()).sum();
        assert!((s - 1.0).abs() < 1e-6);
        assert_eq!(lp[2], f32::NEG_INFINITY);
    }

    /// End-to-end check against the Python reference. Needs model files and reference output:
    /// `SHRUTI_TEST_MODEL_DIR=<dir with ta/onnx> SHRUTI_TEST_REF=<ref.json> SHRUTI_TEST_CLIPS=<dir>`
    /// (see `scripts/shruti_reference.py`). Skipped when the variables are unset.
    #[test]
    fn matches_python_reference() {
        let (Ok(model_dir), Ok(reference), Ok(clips)) = (
            std::env::var("SHRUTI_TEST_MODEL_DIR"),
            std::env::var("SHRUTI_TEST_REF"),
            std::env::var("SHRUTI_TEST_CLIPS"),
        ) else {
            eprintln!("skipping: SHRUTI_TEST_* not set");
            return;
        };
        let reference: serde_json::Value = serde_json::from_slice(&std::fs::read(reference).unwrap()).unwrap();
        let mut model = ShrutiModel::load(Path::new(&model_dir), 4).unwrap();
        let mut mismatches = Vec::new();
        for (clip, expected) in reference.as_object().unwrap() {
            let audio = read_wav_16k_mono(&Path::new(&clips).join(clip));
            let checks = [
                ("beam", DecodeOptions::default()),
                ("greedy", DecodeOptions { beams: 1, ..Default::default() }),
                ("forced_en", DecodeOptions { language: Some("en".into()), ..Default::default() }),
            ];
            for (key, opts) in checks {
                let t = std::time::Instant::now();
                let out = model.transcribe(&audio, &opts).unwrap();
                eprintln!("{clip} {key} {:.2}s {:?}: {}", t.elapsed().as_secs_f64(), out.language, out.text);
                if out.text != expected[key].as_str().unwrap() {
                    mismatches.push(format!("{clip} {key}\n  rust: {}\n  py:   {}", out.text, expected[key]));
                }
                if key == "beam" {
                    assert_eq!(out.language.as_deref(), expected["lang"].as_str());
                }
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    fn read_wav_16k_mono(path: &Path) -> Vec<f32> {
        let decoded = crate::audio::decoder::decode_audio_file(path).unwrap();
        decoded.to_whisper_format()
    }
}
