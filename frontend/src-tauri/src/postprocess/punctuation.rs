//! English punctuation and casing restoration (FR-8.1).
//!
//! Model: Edge-Punct-Casing CNN-BiLSTM (Apache-2.0), int8 ONNX as packaged by k2-fsa/sherpa-onnx
//! (`sherpa-onnx-online-punct-en-2024-08-06`). For every word it predicts a case
//! (lower, UPPER, Capital, mixed) and the punctuation after it (none , . ?).
//! Port of sherpa-onnx `online-punctuation-cnn-bilstm-impl.h`; the tokenizer is a SentencePiece
//! unigram Viterbi over `bpe.vocab` (piece, log-probability per line).

use anyhow::{anyhow, bail, Context, Result};
use ndarray::Array2;
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use std::collections::HashMap;
use std::path::Path;

/// Sequence length the model was exported with.
const MAX_SEQ_LEN: usize = 200;
const BOS: i32 = 1;
const EOS: i32 = 2;
const UNK: i32 = 0;
/// Longest piece considered by the tokenizer, in characters.
const MAX_PIECE_CHARS: usize = 24;
const UNKNOWN_PENALTY: f32 = -10.0;
const WORD_START: char = '\u{2581}';

/// SentencePiece unigram tokenizer from a `bpe.vocab` file.
pub struct Unigram {
    pieces: HashMap<String, (i32, f32)>,
}

impl Unigram {
    pub fn parse(vocab: &str) -> Result<Self> {
        let mut pieces = HashMap::new();
        for (i, line) in vocab.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let (piece, score) = line.split_once('\t').ok_or_else(|| anyhow!("bpe.vocab line {} has no score", i + 1))?;
            let score: f32 = score.trim().parse().with_context(|| format!("bpe.vocab line {}", i + 1))?;
            pieces.insert(piece.to_string(), (i as i32, score));
        }
        if pieces.get("<s>").map(|p| p.0) != Some(BOS) || pieces.get("</s>").map(|p| p.0) != Some(EOS) {
            bail!("bpe.vocab does not have <s>=1 and </s>=2");
        }
        Ok(Self { pieces })
    }

    /// Best segmentation of one word (Viterbi over piece log-probabilities).
    pub fn encode_word(&self, word: &str) -> Vec<i32> {
        let chars: Vec<char> = std::iter::once(WORD_START).chain(word.chars()).collect();
        let n = chars.len();
        // best[e] = (score, start, piece id) of the best path covering chars[..e]
        let mut best: Vec<Option<(f32, usize, i32)>> = vec![None; n + 1];
        best[0] = Some((0.0, 0, UNK));
        let mut piece = String::new();
        for e in 1..=n {
            for b in e.saturating_sub(MAX_PIECE_CHARS)..e {
                let Some((base, _, _)) = best[b] else { continue };
                piece.clear();
                piece.extend(&chars[b..e]);
                if let Some(&(id, score)) = self.pieces.get(piece.as_str()) {
                    let s = base + score;
                    if best[e].is_none_or(|(cur, _, _)| s > cur) {
                        best[e] = Some((s, b, id));
                    }
                }
            }
            if best[e].is_none() {
                // A character with no piece: emit <unk> for it and carry on.
                if let Some((base, _, _)) = best[e - 1] {
                    best[e] = Some((base + UNKNOWN_PENALTY, e - 1, UNK));
                }
            }
        }
        let mut ids = Vec::new();
        let mut e = n;
        while e > 0 {
            let (_, b, id) = best[e].expect("every position is reachable");
            ids.push(id);
            e = b;
        }
        ids.reverse();
        ids
    }
}

/// Model inputs for a list of words: rows of `MAX_SEQ_LEN` tokens, the first-piece mask and the
/// number of labelled positions per row (including <s> and </s>), as sherpa-onnx builds them.
pub fn encode(tok: &Unigram, words: &[String]) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let (mut tokens_all, mut valid_all, mut lens) = (Vec::new(), Vec::new(), Vec::new());
    let mut tokens = vec![BOS];
    let mut valid = vec![1];
    let mut flush = |tokens: &mut Vec<i32>, valid: &mut Vec<i32>| {
        tokens.push(EOS);
        valid.push(1);
        lens.push(valid.iter().filter(|v| **v == 1).count() as i32);
        tokens.resize(MAX_SEQ_LEN, 0);
        valid.resize(MAX_SEQ_LEN, 0);
        tokens_all.extend_from_slice(tokens);
        valid_all.extend_from_slice(valid);
        *tokens = vec![BOS];
        *valid = vec![1];
    };
    for word in words {
        let mut ids = tok.encode_word(word);
        // A single word longer than a row is truncated; it still gets one label.
        ids.truncate(MAX_SEQ_LEN - 2);
        if tokens.len() + ids.len() > MAX_SEQ_LEN - 1 {
            flush(&mut tokens, &mut valid);
        }
        valid.push(1);
        valid.extend(std::iter::repeat_n(0, ids.len() - 1));
        tokens.extend(ids);
    }
    flush(&mut tokens, &mut valid);
    (tokens_all, valid_all, lens)
}

/// Applies per-word case and punctuation labels.
pub fn decorate(words: &[String], cases: &[usize], puncts: &[usize]) -> String {
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match cases.get(i) {
            Some(1) => out.push_str(&w.to_uppercase()),
            Some(2) => {
                let mut c = w.chars();
                if let Some(first) = c.next() {
                    out.extend(first.to_uppercase());
                    out.push_str(c.as_str());
                }
            }
            _ => out.push_str(w),
        }
        // Keep punctuation the engine already wrote.
        let has = w.ends_with(|c: char| matches!(c, ',' | '.' | '?' | '!' | ';' | ':'));
        if !has {
            match puncts.get(i) {
                Some(1) => out.push(','),
                Some(2) => out.push('.'),
                Some(3) => out.push('?'),
                _ => {}
            }
        }
    }
    out
}

fn argmax(row: &[f32]) -> usize {
    row.iter().enumerate().fold((0, f32::MIN), |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) }).0
}

pub struct PunctuationModel {
    session: Session,
    tokenizer: Unigram,
}

impl PunctuationModel {
    pub fn load(model: &Path, vocab: &Path) -> Result<Self> {
        let tokenizer = Unigram::parse(&std::fs::read_to_string(vocab).with_context(|| format!("reading {}", vocab.display()))?)?;
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(1)?
            .with_inter_threads(1)?
            .commit_from_file(model)
            .with_context(|| format!("loading {}", model.display()))?;
        Ok(Self { session, tokenizer })
    }

    /// Restores punctuation and casing. Words are lower-cased first, as the model was trained.
    pub fn restore(&mut self, text: &str) -> Result<String> {
        let words: Vec<String> = text.split_whitespace().map(|w| w.to_lowercase()).collect();
        if words.is_empty() {
            return Ok(String::new());
        }
        let (tokens, valid, lens) = encode(&self.tokenizer, &words);
        let rows = lens.len();
        let outputs = self.session.run(ort::inputs![
            "token_ids" => Tensor::from_array(Array2::from_shape_vec((rows, MAX_SEQ_LEN), tokens)?)?,
            "valid_ids" => Tensor::from_array(Array2::from_shape_vec((rows, MAX_SEQ_LEN), valid)?)?,
            "label_lens" => Tensor::from_array(ndarray::Array1::from_vec(lens))?,
        ])?;
        let case = outputs["active_case_logits"].try_extract_array::<f32>()?;
        let punct = outputs["active_punct_logits"].try_extract_array::<f32>()?;
        let (cases, puncts): (Vec<usize>, Vec<usize>) = case
            .rows()
            .into_iter()
            .zip(punct.rows())
            .map(|(c, p)| (argmax(c.as_slice().unwrap_or(&c.to_vec())), argmax(p.as_slice().unwrap_or(&p.to_vec()))))
            .unzip();
        if cases.len() != words.len() {
            bail!("punctuation model returned {} labels for {} words", cases.len(), words.len());
        }
        Ok(decorate(&words, &cases, &puncts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toy() -> Unigram {
        Unigram::parse("<unk>\t0\n<s>\t0\n</s>\t0\n\u{2581}the\t-1\n\u{2581}t\t-3\nhe\t-3\n\u{2581}cat\t-2\ns\t-2\n\u{2581}\t-4\nc\t-5\na\t-5\nt\t-5\n").unwrap()
    }

    #[test]
    fn unigram_prefers_likely_pieces() {
        let t = toy();
        assert_eq!(t.encode_word("the"), vec![3]);
        assert_eq!(t.encode_word("cats"), vec![6, 7]);
        // Unknown character becomes <unk> without losing the rest.
        assert_eq!(t.encode_word("cat\u{0BA4}"), vec![6, UNK]);
    }

    #[test]
    fn encoding_marks_first_pieces_and_splits_long_input() {
        let t = toy();
        let words: Vec<String> = ["the", "cats"].iter().map(|s| s.to_string()).collect();
        let (tokens, valid, lens) = encode(&t, &words);
        assert_eq!(&tokens[..5], &[BOS, 3, 6, 7, EOS]);
        assert_eq!(&valid[..5], &[1, 1, 1, 0, 1]);
        assert_eq!(lens, vec![4]);
        let many: Vec<String> = std::iter::repeat_n("cats".to_string(), 150).collect();
        let (tokens, _, lens) = encode(&t, &many);
        assert_eq!(tokens.len(), 2 * MAX_SEQ_LEN);
        // Labels per row minus <s> and </s> add up to the word count.
        assert_eq!(lens.iter().map(|l| l - 2).sum::<i32>(), 150);
    }

    #[test]
    fn decorate_applies_labels_and_keeps_existing_punctuation() {
        let words: Vec<String> = ["hello", "how", "are", "you", "i", "use", "nasa", "data."].iter().map(|s| s.to_string()).collect();
        let out = decorate(&words, &[2, 0, 0, 0, 1, 0, 1, 0], &[1, 0, 0, 3, 0, 0, 0, 2]);
        assert_eq!(out, "Hello, how are you? I use NASA data.");
    }

    /// Needs the downloaded model: PUNCT_TEST_MODEL_DIR=<dir with model.int8.onnx and bpe.vocab>
    #[test]
    #[ignore]
    fn restores_english_with_the_real_model() {
        let dir = std::path::PathBuf::from(std::env::var("PUNCT_TEST_MODEL_DIR").expect("set PUNCT_TEST_MODEL_DIR"));
        let mut m = PunctuationModel::load(&dir.join("model.int8.onnx"), &dir.join("bpe.vocab")).unwrap();
        let out = m
            .restore("hello how are you doing today i think we should ship the release on friday what do you think")
            .unwrap();
        // Same output as the Python reference run; this streaming model leaves the last word bare.
        assert_eq!(out, "Hello, how are you doing today? I think we should ship the release on Friday. What do you think");
        // Long input spans several rows and keeps every word.
        let long = std::iter::repeat_n("we met the team in london and agreed on the plan", 40).collect::<Vec<_>>().join(" ");
        let restored = m.restore(&long).unwrap();
        assert_eq!(restored.split_whitespace().count(), long.split_whitespace().count());
        assert!(restored.contains("London"));
    }
}
