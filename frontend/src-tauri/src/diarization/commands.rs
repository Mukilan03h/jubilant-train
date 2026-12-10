//! Tauri commands for speaker identification (FR-5, FR-10.3) and speaker naming (FR-7).
//!
//! Model download events: `diarization-models-download-progress {progress}`,
//! `diarization-models-download-complete`, `diarization-models-download-error {error, cancelled}`.

use super::{models, service, store, voices};
use crate::model_fetch::LocalState;
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{command, AppHandle, Emitter, Manager, Runtime};
use tokio_util::sync::CancellationToken;

static MODELS_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static DOWNLOAD: Mutex<Option<CancellationToken>> = Mutex::new(None);

/// Called once at startup (same models root as Whisper, Parakeet and Shruti).
pub fn set_models_directory<R: Runtime>(app: &AppHandle<R>) {
    match app.path().app_data_dir() {
        Ok(dir) => *MODELS_ROOT.lock().unwrap() = Some(dir.join("models")),
        Err(e) => log::error!("Diarization: cannot resolve app data dir: {}", e),
    }
}

fn models_root() -> Result<PathBuf, String> {
    MODELS_ROOT.lock().unwrap().clone().ok_or_else(|| "Models directory is not set".to_string())
}

/// FR-10.3: "Identify speakers after meeting" (default on).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiarizationSettings {
    pub enabled: bool,
}

impl Default for DiarizationSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

fn settings_path(root: &Path) -> PathBuf {
    models::dir(root).join("settings.json")
}

fn load_settings(root: &Path) -> DiarizationSettings {
    std::fs::read(settings_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsStatus {
    pub state: LocalState,
    pub downloading: bool,
    pub size_mb: u64,
}

#[command]
pub async fn diarization_get_models_status() -> Result<ModelsStatus, String> {
    let root = models_root()?;
    Ok(ModelsStatus {
        state: models::state(&root),
        downloading: DOWNLOAD.lock().unwrap().is_some(),
        size_mb: models::total_bytes().div_ceil(1_000_000),
    })
}

#[command]
pub async fn diarization_download_models<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let root = models_root()?;
    let token = CancellationToken::new();
    {
        let mut current = DOWNLOAD.lock().unwrap();
        if current.is_some() {
            return Err("The speaker models are already downloading".into());
        }
        *current = Some(token.clone());
    }
    let emitter = app.clone();
    let result = models::download(&root, &token, move |progress| {
        let _ = emitter.emit("diarization-models-download-progress", serde_json::json!({ "progress": progress }));
    })
    .await;
    *DOWNLOAD.lock().unwrap() = None;
    match result {
        Ok(()) => {
            let _ = app.emit("diarization-models-download-complete", serde_json::json!({}));
            Ok(())
        }
        Err(e) => {
            let cancelled = crate::model_fetch::is_cancelled(&e);
            let message = if cancelled { "Download cancelled".to_string() } else { format!("{:#}", e) };
            let _ = app.emit("diarization-models-download-error", serde_json::json!({ "error": message, "cancelled": cancelled }));
            Err(message)
        }
    }
}

#[command]
pub async fn diarization_cancel_models_download() -> Result<bool, String> {
    Ok(DOWNLOAD.lock().unwrap().as_ref().map(|t| t.cancel()).is_some())
}

#[command]
pub async fn diarization_delete_models() -> Result<(), String> {
    if service::running_meeting().is_some() {
        return Err("Speakers are being identified; cancel that first".into());
    }
    models::delete(&models_root()?).await.map_err(|e| e.to_string())
}

#[command]
pub async fn diarization_get_settings() -> Result<DiarizationSettings, String> {
    Ok(load_settings(&models_root()?))
}

#[command]
pub async fn diarization_save_settings(settings: DiarizationSettings) -> Result<DiarizationSettings, String> {
    let path = settings_path(&models_root()?);
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(settings)
}

/// Outcome of a start request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartResult {
    /// "started", or "skipped" for an automatic start that does not apply.
    pub status: String,
    pub reason: Option<String>,
}

/// Starts identifying speakers for a saved meeting. `automatic` is true when called right after a
/// recording is saved: then it quietly skips if the feature is off or the models are missing.
#[command]
pub async fn diarization_start<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    num_speakers: Option<usize>,
    automatic: Option<bool>,
) -> Result<StartResult, String> {
    let root = models_root()?;
    let automatic = automatic.unwrap_or(false);
    let skip = |reason: &str| Ok(StartResult { status: "skipped".into(), reason: Some(reason.into()) });
    if automatic && !load_settings(&root).enabled {
        return skip("disabled");
    }
    if models::state(&root) != LocalState::Available {
        if automatic {
            return skip("models-missing");
        }
        return Err("Download the speaker identification models in Settings first".into());
    }
    let pool = app.state::<AppState>().db_manager.pool().clone();
    let segments = store::segments(&pool, &meeting_id).await.map_err(|e| e.to_string())?;
    let folder = store::meeting_folder(&pool, &meeting_id).await.map_err(|e| e.to_string())?;
    if folder.as_deref().and_then(|f| service::choose_audio(Path::new(f), &segments)).is_none() {
        if automatic {
            return skip("no-audio");
        }
        return Err("This meeting has no saved audio to identify speakers from".into());
    }
    service::start(app, pool, root, meeting_id, num_speakers.filter(|n| *n > 0))?;
    Ok(StartResult { status: "started".into(), reason: None })
}

#[command]
pub async fn diarization_cancel(meeting_id: String) -> Result<bool, String> {
    Ok(service::cancel(&meeting_id))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingDiarization {
    pub run: Option<store::RunStatus>,
    pub running: bool,
    pub speakers: Vec<store::MeetingSpeaker>,
}

#[command]
pub async fn diarization_get_meeting<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<MeetingDiarization, String> {
    let pool = app.state::<AppState>().db_manager.pool().clone();
    let running = service::running_meeting().as_deref() == Some(meeting_id.as_str());
    let mut run = store::run_status(&pool, &meeting_id).await.map_err(|e| e.to_string())?;
    if let Some(r) = run.as_mut() {
        // A run left 'running' by a closed app is reported as interrupted.
        if r.status == "running" && !running {
            store::finish_run(&pool, &meeting_id, "failed", None, Some("Interrupted")).await.map_err(|e| e.to_string())?;
            r.status = "failed".into();
            r.error = Some("Interrupted".into());
        }
    }
    let speakers = store::meeting_speakers(&pool, &meeting_id).await.map_err(|e| e.to_string())?;
    Ok(MeetingDiarization { run, running, speakers })
}

/// Saves an exported transcript (FR-10.5) where the user chooses. Returns the path, or `None`
/// if the dialog was cancelled. The text is formatted by the frontend (`lib/speakers.ts`).
#[command]
pub async fn export_transcript_file<R: Runtime>(app: AppHandle<R>, default_name: String, contents: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let extension = Path::new(&default_name).extension().and_then(|e| e.to_str()).unwrap_or("txt").to_ascii_lowercase();
    if !matches!(extension.as_str(), "md" | "txt") {
        return Err("Only .md and .txt exports are supported".into());
    }
    let filter_name = if extension == "md" { "Markdown" } else { "Text" };
    let dialog_app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        dialog_app.dialog().file().set_file_name(&default_name).add_filter(filter_name, &[extension.as_str()]).blocking_save_file()
    })
    .await
    .map_err(|e| format!("Save dialog failed: {}", e))?;
    let Some(path) = picked else { return Ok(None) };
    let path = path.into_path().map_err(|e| format!("Unsupported location: {}", e))?;
    tokio::fs::write(&path, contents).await.map_err(|e| format!("Could not save {}: {}", path.display(), e))?;
    Ok(Some(path.display().to_string()))
}

fn pool<R: Runtime>(app: &AppHandle<R>) -> sqlx::SqlitePool {
    app.state::<AppState>().db_manager.pool().clone()
}

/// Renames a speaker in one meeting (FR-7.1); with `remember`, saves the voice under the name (FR-7.2).
/// An empty name restores the default label. Returns the meeting's speakers.
#[command]
pub async fn speaker_rename<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    speaker_id: String,
    name: String,
    remember: bool,
) -> Result<Vec<store::MeetingSpeaker>, String> {
    let pool = pool(&app);
    voices::rename_speaker(&pool, &meeting_id, &speaker_id, &name, remember).await?;
    store::meeting_speakers(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

/// Accepts the suggested saved voice for a speaker (FR-7.3).
#[command]
pub async fn speaker_confirm_suggestion<R: Runtime>(app: AppHandle<R>, meeting_id: String, speaker_id: String) -> Result<Vec<store::MeetingSpeaker>, String> {
    let pool = pool(&app);
    voices::confirm_suggestion(&pool, &meeting_id, &speaker_id).await?;
    store::meeting_speakers(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

#[command]
pub async fn speaker_dismiss_suggestion<R: Runtime>(app: AppHandle<R>, meeting_id: String, speaker_id: String) -> Result<Vec<store::MeetingSpeaker>, String> {
    let pool = pool(&app);
    voices::dismiss_suggestion(&pool, &meeting_id, &speaker_id).await?;
    store::meeting_speakers(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

/// Saved voices for Settings (FR-7.4).
#[command]
pub async fn saved_voices_list<R: Runtime>(app: AppHandle<R>) -> Result<Vec<voices::SavedVoiceInfo>, String> {
    voices::list_voices(&pool(&app)).await.map_err(|e| e.to_string())
}

#[command]
pub async fn saved_voice_rename<R: Runtime>(app: AppHandle<R>, id: String, name: String) -> Result<(), String> {
    voices::rename_voice(&pool(&app), &id, &name).await
}

#[command]
pub async fn saved_voice_delete<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    voices::delete_voice(&pool(&app), &id).await.map_err(|e| e.to_string())
}
