//! Tauri commands for the Meeting Bot screen.

use super::client::{BotClient, BotJob, Health, NewBotJob};
use super::{importer, settings};
use serde::Serialize;
use tauri::{AppHandle, Runtime};

fn err(e: anyhow::Error) -> String {
    format!("{:#}", e)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    #[serde(flatten)]
    pub job: BotJob,
    /// The Meetily meeting made from this bot's recording.
    pub meeting_id: Option<String>,
    pub import_attempts: u32,
    pub import_error: Option<String>,
}

#[tauri::command]
pub async fn meeting_bot_get_settings<R: Runtime>(app: AppHandle<R>) -> Result<settings::SettingsView, String> {
    let stored = settings::load(&app).map_err(err)?;
    Ok(settings::view(&app, &stored))
}

/// `token`: omit to keep the saved token, "" to clear it.
#[tauri::command]
pub async fn meeting_bot_save_settings<R: Runtime>(
    app: AppHandle<R>,
    base_url: String,
    token: Option<String>,
    auto_import: bool,
) -> Result<settings::SettingsView, String> {
    let current = settings::load(&app).unwrap_or_default();
    let next = settings::apply(&current, &base_url, token.as_deref(), auto_import).map_err(err)?;
    settings::save(&app, &next).map_err(err)?;
    Ok(settings::view(&app, &next))
}

#[tauri::command]
pub async fn meeting_bot_test_connection<R: Runtime>(app: AppHandle<R>) -> Result<Health, String> {
    let (client, _) = importer::client_for(&app).map_err(err)?;
    client.health().await.map_err(err)
}

#[tauri::command]
pub async fn meeting_bot_list_jobs<R: Runtime>(app: AppHandle<R>) -> Result<Vec<JobView>, String> {
    let (client, _) = importer::client_for(&app).map_err(err)?;
    let records = importer::load_records(&app);
    let jobs = client.list().await.map_err(err)?;
    Ok(jobs
        .into_iter()
        .map(|job| {
            let record = records.get(&job.id).cloned().unwrap_or_default();
            JobView { job, meeting_id: record.meeting_id, import_attempts: record.attempts, import_error: record.last_error }
        })
        .collect())
}

#[tauri::command]
pub async fn meeting_bot_create_job<R: Runtime>(
    app: AppHandle<R>,
    url: String,
    title: Option<String>,
    start_at: Option<String>,
    bot_name: Option<String>,
) -> Result<BotJob, String> {
    let (client, _) = importer::client_for(&app).map_err(err)?;
    let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let job = NewBotJob { url: url.trim().to_string(), title: clean(title), start_at: clean(start_at), bot_name: clean(bot_name), max_minutes: None };
    client.create(&job).await.map_err(err)
}

#[tauri::command]
pub async fn meeting_bot_stop_job<R: Runtime>(app: AppHandle<R>, id: String) -> Result<BotJob, String> {
    let (client, _) = importer::client_for(&app).map_err(err)?;
    client.stop(&id).await.map_err(err)
}

#[tauri::command]
pub async fn meeting_bot_delete_job<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    let (client, _): (BotClient, _) = importer::client_for(&app).map_err(err)?;
    client.delete(&id).await.map_err(err)
}

/// Imports a finished recording now and returns the new meeting's id.
#[tauri::command]
pub async fn meeting_bot_import_job<R: Runtime>(app: AppHandle<R>, id: String) -> Result<String, String> {
    importer::import_now(&app, &id).await.map_err(err)
}
