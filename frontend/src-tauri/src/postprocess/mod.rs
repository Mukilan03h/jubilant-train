//! Post-processing of transcript text (FR-8).
//!
//! Applies to Shruti segments decoded in English only: Whisper and Parakeet already write
//! punctuation and digits and their output is left exactly as it was, and Tamil script is never
//! changed. The engine's own text is kept in `transcripts.raw_text` (FR-8.3); the processed text is
//! what `transcripts.transcript` shows.
//!
//! * FR-8.1 punctuation and casing: a small ONNX model, downloaded on request (`models.rs`).
//! * FR-8.2 spoken numbers to digits: rules (`numbers.rs`), off by default.
//!
//! Runs on this machine only; nothing here touches the network.

pub mod commands;
pub mod models;
pub mod numbers;
pub mod punctuation;

use punctuation::PunctuationModel;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static MODELS_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Loaded on first use; `Err` remembers a failed load so it is not retried for every segment.
static MODEL: Mutex<Option<Result<PunctuationModel, String>>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PostprocessSettings {
    /// FR-8.1, used when the model is downloaded.
    pub punctuation: bool,
    /// FR-8.2, optional.
    pub numbers: bool,
}

impl Default for PostprocessSettings {
    fn default() -> Self {
        Self { punctuation: true, numbers: false }
    }
}

fn settings_path(root: &Path) -> PathBuf {
    root.join("postprocess.json")
}

pub fn load_settings(root: &Path) -> PostprocessSettings {
    std::fs::read(settings_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_settings(root: &Path, s: &PostprocessSettings) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let tmp = root.join(".postprocess.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s).unwrap_or_default())?;
    std::fs::rename(tmp, settings_path(root))
}

pub fn set_models_root(root: PathBuf) {
    *MODELS_ROOT.lock().unwrap() = Some(root);
}

pub fn models_root() -> Option<PathBuf> {
    MODELS_ROOT.lock().unwrap().clone()
}

/// Forget the loaded model (after delete or re-download).
pub fn unload() {
    *MODEL.lock().unwrap() = None;
}

/// Mostly Latin letters: English text, not Tamil script.
fn is_latin_text(text: &str) -> bool {
    let (mut latin, mut other) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        if c.is_ascii_alphabetic() {
            latin += 1;
        } else {
            other += 1;
        }
    }
    latin > 0 && other * 10 <= latin
}

/// Whether FR-8 applies to a segment.
pub fn applies(engine: &str, language: Option<&str>, text: &str) -> bool {
    engine == "shruti" && language == Some("en") && is_latin_text(text)
}

/// The text to show, and the raw engine text when they differ.
#[derive(Debug, Clone, PartialEq)]
pub struct Processed {
    pub text: String,
    pub raw_text: Option<String>,
}

impl Processed {
    fn unchanged(text: String) -> Self {
        Self { text, raw_text: None }
    }
}

/// Applies FR-8 with the given settings and model. Pure apart from the model call.
pub fn process_with(text: &str, settings: &PostprocessSettings, model: Option<&mut PunctuationModel>) -> Processed {
    let raw = text.trim();
    let mut out = raw.to_string();
    if settings.punctuation {
        if let Some(m) = model {
            match m.restore(&out) {
                Ok(t) if !t.is_empty() => out = t,
                Ok(_) => {}
                Err(e) => log::warn!("Punctuation restoration failed; keeping the engine text: {}", e),
            }
        }
    }
    if settings.numbers {
        out = numbers::spoken_numbers_to_digits(&out);
    }
    if out == raw {
        Processed::unchanged(raw.to_string())
    } else {
        Processed { text: out, raw_text: Some(raw.to_string()) }
    }
}

/// Blocking: runs the model. Use [`process_segment`] from async code.
pub fn process_segment_blocking(text: &str, engine: &str, language: Option<&str>) -> Processed {
    if !applies(engine, language, text) {
        return Processed::unchanged(text.to_string());
    }
    let Some(root) = models_root() else { return Processed::unchanged(text.to_string()) };
    let settings = load_settings(&root);
    if !settings.punctuation && !settings.numbers {
        return Processed::unchanged(text.to_string());
    }
    let mut guard = MODEL.lock().unwrap_or_else(|e| e.into_inner());
    let model = if settings.punctuation && models::state(&root) == crate::model_fetch::LocalState::Available {
        let slot = guard.get_or_insert_with(|| {
            PunctuationModel::load(&models::model_path(&root), &models::vocab_path(&root)).map_err(|e| {
                log::warn!("Punctuation model could not be loaded: {:#}", e);
                format!("{:#}", e)
            })
        });
        slot.as_mut().ok()
    } else {
        None
    };
    process_with(text, &settings, model)
}

/// Applies FR-8 to one segment off the async runtime.
pub async fn process_segment(text: String, engine: &str, language: Option<String>) -> Processed {
    if !applies(engine, language.as_deref(), &text) {
        return Processed::unchanged(text);
    }
    let engine = engine.to_string();
    let fallback = text.clone();
    tokio::task::spawn_blocking(move || process_segment_blocking(&text, &engine, language.as_deref()))
        .await
        .unwrap_or_else(|_| Processed::unchanged(fallback))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shruti_english_latin_text_is_processed() {
        assert!(applies("shruti", Some("en"), "we will meet at five"));
        assert!(!applies("whisper", Some("en"), "we will meet at five"));
        assert!(!applies("parakeet", None, "we will meet at five"));
        assert!(!applies("shruti", Some("ta"), "we will meet at five"));
        assert!(!applies("shruti", Some("en"), "நாளை meeting இருக்கு"));
        assert!(!applies("shruti", Some("en"), ""));
    }

    #[test]
    fn numbers_only_keeps_raw_text_when_changed() {
        let s = PostprocessSettings { punctuation: true, numbers: true };
        let p = process_with("we sold twenty five units", &s, None);
        assert_eq!(p, Processed { text: "we sold 25 units".into(), raw_text: Some("we sold twenty five units".into()) });
        let p = process_with("nothing to change", &s, None);
        assert_eq!(p, Processed { text: "nothing to change".into(), raw_text: None });
        let off = PostprocessSettings { punctuation: false, numbers: false };
        assert_eq!(process_with("twenty five", &off, None).raw_text, None);
    }

    #[test]
    fn settings_default_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_settings(dir.path()), PostprocessSettings { punctuation: true, numbers: false });
        let s = PostprocessSettings { punctuation: false, numbers: true };
        save_settings(dir.path(), &s).unwrap();
        assert_eq!(load_settings(dir.path()), s);
    }
}
