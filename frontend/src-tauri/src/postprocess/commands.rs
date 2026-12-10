//! Commands for the transcript post-processing settings (FR-8).

use super::{models, PostprocessSettings};
use crate::model_fetch::LocalState;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{command, AppHandle, Emitter, Manager, Runtime};
use tokio_util::sync::CancellationToken;

static DOWNLOAD: Mutex<Option<CancellationToken>> = Mutex::new(None);

/// Called once at startup (same models root as Whisper, Parakeet and Shruti).
pub fn set_models_directory<R: Runtime>(app: &AppHandle<R>) {
    match app.path().app_data_dir() {
        Ok(dir) => super::set_models_root(dir.join("models")),
        Err(e) => log::error!("Post-processing: cannot resolve app data dir: {}", e),
    }
}

fn root() -> Result<PathBuf, String> {
    super::models_root().ok_or_else(|| "Models directory is not set".to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostprocessStatus {
    pub model: LocalState,
    pub downloading: bool,
    pub size_mb: u64,
    pub settings: PostprocessSettings,
}

#[command]
pub async fn postprocess_get_status() -> Result<PostprocessStatus, String> {
    let root = root()?;
    Ok(PostprocessStatus {
        model: models::state(&root),
        downloading: DOWNLOAD.lock().unwrap().is_some(),
        size_mb: models::download_mb(),
        settings: super::load_settings(&root),
    })
}

#[command]
pub async fn postprocess_save_settings(settings: PostprocessSettings) -> Result<PostprocessSettings, String> {
    super::save_settings(&root()?, &settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

/// Downloads the punctuation model. Only ever called from an explicit user action.
#[command]
pub async fn postprocess_download_model<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let root = root()?;
    let token = CancellationToken::new();
    {
        let mut current = DOWNLOAD.lock().unwrap();
        if current.is_some() {
            return Err("The punctuation model is already downloading".into());
        }
        *current = Some(token.clone());
    }
    let emitter = app.clone();
    let result = models::download(&root, &token, move |progress| {
        let _ = emitter.emit("postprocess-model-download-progress", serde_json::json!({ "progress": progress }));
    })
    .await;
    *DOWNLOAD.lock().unwrap() = None;
    super::unload();
    match result {
        Ok(()) => {
            let _ = app.emit("postprocess-model-download-complete", serde_json::json!({}));
            Ok(())
        }
        Err(e) => {
            let cancelled = crate::model_fetch::is_cancelled(&e);
            let message = if cancelled { "Download cancelled".to_string() } else { format!("{:#}", e) };
            let _ = app.emit("postprocess-model-download-error", serde_json::json!({ "error": message, "cancelled": cancelled }));
            Err(message)
        }
    }
}

#[command]
pub async fn postprocess_cancel_download() -> Result<bool, String> {
    Ok(DOWNLOAD.lock().unwrap().as_ref().map(|t| t.cancel()).is_some())
}

#[command]
pub async fn postprocess_delete_model() -> Result<(), String> {
    super::unload();
    models::delete(&root()?).await.map_err(|e| e.to_string())
}

/// Shows what post-processing does to a sentence, for the settings preview.
#[command]
pub async fn postprocess_preview(text: String) -> Result<String, String> {
    let text: String = text.chars().take(2000).collect();
    Ok(super::process_segment(text.clone(), "shruti", Some("en".into())).await.text)
}
