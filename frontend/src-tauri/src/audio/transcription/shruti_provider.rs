// audio/transcription/shruti_provider.rs
//
// Shruti transcription provider (FR-1.1): adapts ShrutiEngine to the TranscriptionProvider trait
// so the live worker, re-transcription and import share one code path.

use super::provider::{TranscriptionError, TranscriptionProvider, TranscriptResult};
use crate::shruti_engine::settings::ShrutiSettings;
use crate::shruti_engine::{DecodeOptions, ShrutiEngine};
use async_trait::async_trait;
use std::sync::Arc;

/// Segments shorter than this are not worth a decoder pass (matches Parakeet's minimum).
const MIN_SAMPLES: usize = 1600;

pub struct ShrutiProvider {
    engine: Arc<ShrutiEngine>,
}

impl ShrutiProvider {
    pub fn new(engine: Arc<ShrutiEngine>) -> Self {
        Self { engine }
    }

    /// Decode options from the saved Shruti settings. A per-call language hint ("en" or the
    /// model's own language) overrides the setting; any other hint (e.g. a Whisper language)
    /// is ignored so a stale global language preference cannot break Shruti.
    pub fn options_for(engine: &ShrutiEngine, language_hint: Option<&str>, model_language: Option<&str>) -> DecodeOptions {
        let mut options = ShrutiSettings::load(engine.models_dir()).decode_options();
        if let Some(hint) = language_hint.map(|h| h.trim().to_lowercase()) {
            if hint == "en" || Some(hint.as_str()) == model_language {
                options.language = Some(hint);
            }
        }
        options
    }
}

#[async_trait]
impl TranscriptionProvider for ShrutiProvider {
    async fn transcribe(
        &self,
        audio: Vec<f32>,
        language: Option<String>,
    ) -> std::result::Result<TranscriptResult, TranscriptionError> {
        if audio.len() < MIN_SAMPLES {
            return Err(TranscriptionError::AudioTooShort { samples: audio.len(), minimum: MIN_SAMPLES });
        }
        let model_language = self
            .engine
            .current_model()
            .await
            .and_then(|id| crate::shruti_engine::catalog::ModelId::parse(&id).map(|m| m.language));
        let model_language = model_language.ok_or(TranscriptionError::ModelNotLoaded)?;
        let options = Self::options_for(&self.engine, language.as_deref(), Some(&model_language));
        match self.engine.transcribe(audio, options).await {
            Ok(out) => Ok(TranscriptResult {
                text: out.text.trim().to_string(),
                confidence: None, // the decoder exposes no calibrated confidence
                is_partial: false,
                language: out.language,
            }),
            Err(e) => Err(TranscriptionError::EngineFailed(e.to_string())),
        }
    }

    async fn is_model_loaded(&self) -> bool {
        self.engine.is_loaded().await
    }

    async fn get_current_model(&self) -> Option<String> {
        self.engine.current_model().await
    }

    fn provider_name(&self) -> &'static str {
        "Shruti"
    }
}
