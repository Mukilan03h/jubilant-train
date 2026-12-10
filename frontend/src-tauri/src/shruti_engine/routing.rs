//! One Shruti segment, start to finish (FR-3, FR-8).
//!
//! Shruti detects each segment's language. With auto routing on (FR-3.1), a segment detected as
//! English with at least `route_min_prob` confidence stops after detection and goes to the
//! English engine the user chose (Parakeet or Whisper); anything else, including an unsure
//! detection, stays with Shruti (FR-3.2). Shruti's English output is then post-processed (FR-8).
//!
//! Used by the live provider, import and re-transcription, so all three behave the same.

use super::model::Handoff;
use super::settings::ShrutiSettings;
use super::ShrutiEngine;
use anyhow::{anyhow, Result};
use std::sync::Arc;

/// The engine English segments go to.
#[derive(Clone)]
pub enum EnglishEngine {
    Parakeet(Arc<crate::parakeet_engine::ParakeetEngine>),
    Whisper(Arc<crate::whisper_engine::WhisperEngine>),
}

impl EnglishEngine {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Parakeet(_) => "parakeet",
            Self::Whisper(_) => "whisper",
        }
    }

    async fn transcribe(&self, samples: Vec<f32>) -> Result<String> {
        Ok(match self {
            Self::Parakeet(e) => e.transcribe_audio(samples).await?,
            Self::Whisper(e) => e.transcribe_audio_with_confidence(samples, Some("en".into())).await?.0,
        }
        .trim()
        .to_string())
    }
}

/// Loads the English engine the settings name, or `None` when routing is off.
/// Fails when the chosen model is not downloaded; callers then keep Shruti for everything.
pub async fn english_engine(settings: &ShrutiSettings) -> Result<Option<EnglishEngine>> {
    if !settings.routes() {
        return Ok(None);
    }
    let wanted = |default: &str| if settings.english_model.is_empty() { default.to_string() } else { settings.english_model.clone() };
    match settings.english_engine.as_str() {
        "parakeet" => {
            let engine = crate::parakeet_engine::commands::PARAKEET_ENGINE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| anyhow!("Parakeet is not initialised"))?;
            let model = wanted(crate::config::DEFAULT_PARAKEET_MODEL);
            if engine.get_current_model().await.as_deref() != Some(model.as_str()) {
                let _ = engine.discover_models().await;
                engine.load_model(&model).await.map_err(|e| anyhow!("Parakeet model '{}' is not available: {}", model, e))?;
            }
            Ok(Some(EnglishEngine::Parakeet(engine)))
        }
        "whisper" => {
            let engine = crate::whisper_engine::commands::WHISPER_ENGINE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| anyhow!("Whisper is not initialised"))?;
            let model = wanted(crate::config::DEFAULT_WHISPER_MODEL);
            if engine.get_current_model().await.as_deref() != Some(model.as_str()) {
                let _ = engine.discover_models().await;
                engine.load_model(&model).await.map_err(|e| anyhow!("Whisper model '{}' is not available: {}", model, e))?;
            }
            Ok(Some(EnglishEngine::Whisper(engine)))
        }
        _ => Ok(None),
    }
}

/// A transcribed segment with its provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentText {
    /// Text to show and save (post-processed for Shruti English).
    pub text: String,
    /// The engine's own text when `text` differs from it (FR-8.3).
    pub raw_text: Option<String>,
    pub language: Option<String>,
    /// "shruti", "parakeet" or "whisper".
    pub engine: String,
}

/// Transcribes one segment. `english` is `None` when routing is off.
pub async fn transcribe_segment(
    engine: &ShrutiEngine,
    english: Option<&EnglishEngine>,
    samples: Vec<f32>,
    language_hint: Option<&str>,
) -> Result<SegmentText> {
    let model_language = engine
        .current_model()
        .await
        .and_then(|id| super::catalog::ModelId::parse(&id).map(|m| m.language));
    let settings = ShrutiSettings::load(engine.models_dir());
    let mut options = crate::audio::transcription::ShrutiProvider::options_for(engine, language_hint, model_language.as_deref());
    let route = english.filter(|_| options.language.is_none());
    if route.is_some() {
        options.handoff = Some(Handoff { language: "en".into(), min_prob: settings.route_min_prob });
    }
    // Only cloned when the segment might be handed off.
    let kept = route.map(|_| samples.clone());
    let out = engine.transcribe(samples, options.clone()).await?;

    if out.handed_off {
        if let (Some(en), Some(samples)) = (route, kept) {
            match en.transcribe(samples.clone()).await {
                Ok(text) => {
                    return Ok(SegmentText { text, raw_text: None, language: Some("en".into()), engine: en.id().into() });
                }
                Err(e) => {
                    // FR-3.2: when the English engine cannot help, Shruti still transcribes.
                    log::warn!("English engine failed on a routed segment; using Shruti: {}", e);
                    options.handoff = None;
                    let out = engine.transcribe(samples, options).await?;
                    return Ok(shruti_text(out.text, out.language).await);
                }
            }
        }
    }
    Ok(shruti_text(out.text, out.language).await)
}

async fn shruti_text(text: String, language: Option<String>) -> SegmentText {
    let processed = crate::postprocess::process_segment(text.trim().to_string(), "shruti", language.clone()).await;
    SegmentText { text: processed.text, raw_text: processed.raw_text, language, engine: "shruti".into() }
}
