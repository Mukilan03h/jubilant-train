//! Tauri commands for the Shruti engine (FR-1, FR-10.2). Mirrors the `parakeet_*` commands.
//!
//! Events: `shruti-model-download-progress` `{modelId, progress}`,
//! `shruti-model-download-complete` `{modelId}`, `shruti-model-download-error` `{modelId, error, cancelled}`.

use super::engine::{ShrutiEngine, ShrutiModelInfo};
use super::settings::ShrutiSettings;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{command, AppHandle, Emitter, Manager, Runtime};

pub const PROVIDER_ID: &str = "shruti";

pub static SHRUTI_ENGINE: Mutex<Option<Arc<ShrutiEngine>>> = Mutex::new(None);
static MODELS_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Called once at startup, before `shruti_init`.
pub fn set_models_directory<R: Runtime>(app: &AppHandle<R>) {
    match app.path().app_data_dir() {
        Ok(dir) => *MODELS_DIR.lock().unwrap() = Some(dir.join("models")),
        Err(e) => log::error!("Shruti: cannot resolve app data dir: {}", e),
    }
}

pub(crate) fn models_root() -> Option<PathBuf> {
    MODELS_DIR.lock().unwrap().clone()
}

/// Returns the engine, creating it on first use.
pub fn engine() -> Result<Arc<ShrutiEngine>, String> {
    let mut guard = SHRUTI_ENGINE.lock().unwrap();
    if let Some(engine) = guard.as_ref() {
        return Ok(engine.clone());
    }
    let root = models_root().ok_or("Shruti models directory is not set")?;
    let engine = Arc::new(ShrutiEngine::new(&root).map_err(|e| format!("Failed to initialise Shruti: {}", e))?);
    *guard = Some(engine.clone());
    Ok(engine)
}

#[command]
pub async fn shruti_init() -> Result<(), String> {
    engine().map(|_| ())
}

#[command]
pub async fn shruti_get_available_models() -> Result<Vec<ShrutiModelInfo>, String> {
    Ok(engine()?.list_models().await)
}

/// True when at least one Shruti model is fully downloaded (used by the pre-recording check).
#[command]
pub async fn shruti_has_available_models() -> Result<bool, String> {
    Ok(engine()?
        .list_models()
        .await
        .iter()
        .any(|m| matches!(m.state, crate::model_fetch::LocalState::Available)))
}

#[command]
pub async fn shruti_get_current_model() -> Result<Option<String>, String> {
    Ok(engine()?.current_model().await)
}

#[command]
pub async fn shruti_is_model_loaded() -> Result<bool, String> {
    Ok(engine()?.is_loaded().await)
}

#[command]
pub async fn shruti_load_model(model_id: String) -> Result<(), String> {
    engine()?.load(&model_id).await.map_err(|e| e.to_string())
}

#[command]
pub async fn shruti_unload_model() -> Result<bool, String> {
    Ok(engine()?.unload().await)
}

#[command]
pub async fn shruti_download_model<R: Runtime>(app: AppHandle<R>, model_id: String) -> Result<(), String> {
    let engine = engine()?;
    let app_progress = app.clone();
    let id_progress = model_id.clone();
    let result = engine
        .download(&model_id, move |progress| {
            let _ = app_progress.emit(
                "shruti-model-download-progress",
                serde_json::json!({ "modelId": id_progress, "progress": progress }),
            );
        })
        .await;
    match result {
        Ok(()) => {
            let _ = app.emit("shruti-model-download-complete", serde_json::json!({ "modelId": model_id }));
            Ok(())
        }
        Err(e) => {
            let cancelled = crate::model_fetch::is_cancelled(&e);
            let message = if cancelled { "Download cancelled".to_string() } else { format!("{:#}", e) };
            let _ = app.emit(
                "shruti-model-download-error",
                serde_json::json!({ "modelId": model_id, "error": message, "cancelled": cancelled }),
            );
            Err(message)
        }
    }
}

#[command]
pub async fn shruti_cancel_download(model_id: String) -> Result<bool, String> {
    Ok(engine()?.cancel_download(&model_id).await)
}

#[command]
pub async fn shruti_delete_model(model_id: String) -> Result<(), String> {
    engine()?.delete(&model_id).await.map_err(|e| e.to_string())
}

#[command]
pub async fn shruti_get_models_directory() -> Result<String, String> {
    Ok(engine()?.models_dir().display().to_string())
}

#[command]
pub async fn open_shruti_models_folder() -> Result<(), String> {
    let dir = engine()?.models_dir().to_path_buf();
    open::that(&dir).map_err(|e| format!("Cannot open {}: {}", dir.display(), e))
}

#[command]
pub async fn shruti_get_settings() -> Result<ShrutiSettings, String> {
    Ok(ShrutiSettings::load(engine()?.models_dir()))
}

#[command]
pub async fn shruti_save_settings(settings: ShrutiSettings) -> Result<ShrutiSettings, String> {
    let engine = engine()?;
    let settings = settings.sanitised();
    settings.save(engine.models_dir()).map_err(|e| e.to_string())?;
    Ok(settings)
}

/// Loads the configured Shruti model (or the recommended Tamil one) before recording starts.
/// Returns the loaded model id.
pub async fn shruti_validate_model_ready_with_config<R: Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let engine = engine()?;
    let configured = match crate::api::api::api_get_transcript_config(app.clone(), app.state(), None).await {
        Ok(Some(config)) if config.provider == PROVIDER_ID && !config.model.is_empty() => Some(config.model),
        _ => None,
    };
    let wanted = configured.unwrap_or_else(|| engine.default_model_id("ta"));

    ensure_loaded(&engine, wanted).await
}

/// Loads `wanted`, or another downloaded variant of the same language if `wanted` is missing.
async fn ensure_loaded(engine: &ShrutiEngine, wanted: String) -> Result<String, String> {
    if engine.current_model().await.as_deref() == Some(wanted.as_str()) {
        return Ok(wanted);
    }
    if !engine.is_downloaded(&wanted).await {
        // Fall back to any downloaded variant of the same language rather than failing the meeting.
        let language = super::catalog::ModelId::parse(&wanted).map(|m| m.language).unwrap_or_default();
        let fallback = engine
            .list_models()
            .await
            .into_iter()
            .find(|m| m.language == language && m.state == crate::model_fetch::LocalState::Available)
            .map(|m| m.id);
        match fallback {
            Some(id) => {
                log::warn!("Shruti model {} is not downloaded; using {}", wanted, id);
                engine.load(&id).await.map_err(|e| e.to_string())?;
                return Ok(id);
            }
            None => {
                return Err(format!(
                    "Shruti model '{}' is not downloaded. Download it in Settings → Transcription.",
                    wanted
                ))
            }
        }
    }
    engine.load(&wanted).await.map_err(|e| e.to_string())?;
    Ok(wanted)
}

/// Engine for re-transcription and import. `model` is the id chosen in the dialog, if any.
pub async fn batch_engine<R: Runtime>(app: &AppHandle<R>, model: Option<&str>) -> Result<Arc<ShrutiEngine>, String> {
    let engine = engine()?;
    match model.filter(|m| super::catalog::ModelId::parse(m).is_some()) {
        Some(id) => {
            ensure_loaded(&engine, id.to_string()).await?;
        }
        None => {
            shruti_validate_model_ready_with_config(app).await?;
        }
    }
    Ok(engine)
}

/// The English engine for auto routing (FR-3) in a batch job, or `None` when routing is off or
/// its model is unavailable (then Shruti transcribes everything, as without routing).
pub async fn batch_english_engine(engine: &ShrutiEngine) -> Option<super::routing::EnglishEngine> {
    let settings = super::settings::ShrutiSettings::load(engine.models_dir());
    match super::routing::english_engine(&settings).await {
        Ok(e) => e,
        Err(e) => {
            log::warn!("Auto routing is on but the English engine is unavailable; using Shruti only: {:#}", e);
            None
        }
    }
}

/// Transcribes one batch segment (with routing and post-processing).
pub async fn batch_transcribe(
    engine: &ShrutiEngine,
    english: Option<&super::routing::EnglishEngine>,
    samples: Vec<f32>,
    language_hint: Option<&str>,
) -> anyhow::Result<super::routing::SegmentText> {
    super::routing::transcribe_segment(engine, english, samples, language_hint).await
}

/// Frees Shruti, and the English engine used for routing, after a batch job unless a recording
/// is using them.
pub async fn unload_after_batch() {
    let routed_to = {
        let _guard = crate::audio::common::acquire_engine_lifecycle_lock().await;
        if crate::audio::recording_commands::is_recording().await {
            return;
        }
        let Ok(engine) = engine() else { return };
        engine.unload().await;
        let settings = super::settings::ShrutiSettings::load(engine.models_dir());
        settings.routes().then(|| settings.english_engine.clone())
    };
    if let Some(english) = routed_to {
        crate::audio::common::unload_engine_after_batch(english == "parakeet").await;
    }
}
