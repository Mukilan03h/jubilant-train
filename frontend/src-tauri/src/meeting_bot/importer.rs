//! Brings finished bot recordings into Meetily (FR-11.5, FR-11.6).
//!
//! Every 30 s, while Meetily is not recording and no other import runs, finished recordings are
//! downloaded from the bot service, imported with the user's own transcription engine through the
//! existing import path, and then passed to speaker identification. Everything runs on this
//! machine; the only requests go to the bot service address the user configured.

use super::client::{BotClient, BotJob};
use super::settings;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const POLL_INTERVAL: Duration = Duration::from_secs(30);
pub const MAX_ATTEMPTS: u32 = 3;
/// Recordings shorter than this hold nothing worth transcribing.
const MIN_SECONDS: f64 = 1.0;

/// One import at a time, whether started by the timer or by the user.
static IMPORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImportRecord {
    #[serde(default)]
    pub meeting_id: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub imported_at: Option<String>,
}

pub type Records = BTreeMap<String, ImportRecord>;

pub fn load_records<R: Runtime>(app: &AppHandle<R>) -> Records {
    settings::dir(app)
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join("imported.json")).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_records<R: Runtime>(app: &AppHandle<R>, records: &Records) -> Result<()> {
    settings::write_private(&settings::dir(app)?.join("imported.json"), serde_json::to_string_pretty(records)?.as_bytes())
}

/// The finished recordings the timer should import next, oldest first.
pub fn pending<'a>(jobs: &'a [BotJob], records: &Records) -> Vec<&'a BotJob> {
    let mut out: Vec<&BotJob> = jobs
        .iter()
        .filter(|j| j.status == "finished")
        .filter(|j| j.recording.as_ref().is_some_and(|r| r.seconds >= MIN_SECONDS))
        .filter(|j| records.get(&j.id).is_none_or(|r| r.meeting_id.is_none() && r.attempts < MAX_ATTEMPTS))
        .collect();
    out.sort_by(|a, b| a.ended_at.cmp(&b.ended_at));
    out
}

/// Why nothing may be imported right now, if anything.
async fn busy() -> Option<&'static str> {
    if crate::audio::recording_commands::is_recording().await {
        Some("Meetily is recording")
    } else if crate::audio::import::is_import_in_progress() {
        Some("another import is running")
    } else {
        None
    }
}

/// Local transcription engine the user chose; the import path only runs local engines.
async fn transcription_choice<R: Runtime>(app: &AppHandle<R>) -> (Option<String>, Option<String>) {
    let Some(state) = app.try_state::<crate::state::AppState>() else { return (None, None) };
    let pool = state.db_manager.pool().clone();
    match crate::database::repositories::setting::SettingsRepository::get_transcript_config(&pool).await {
        Ok(Some(cfg)) => {
            let provider = match cfg.provider.as_str() {
                "parakeet" => "parakeet",
                p if p == crate::shruti_engine::commands::PROVIDER_ID => p,
                // Whisper, and the cloud providers that import does not support, use local Whisper.
                _ => "whisper",
            };
            // A cloud provider's model name means nothing locally: let import pick the local default.
            let local = matches!(cfg.provider.as_str(), "parakeet" | "localWhisper" | "whisper")
                || cfg.provider == crate::shruti_engine::commands::PROVIDER_ID;
            let model = local.then(|| cfg.model.clone()).filter(|m| !m.is_empty());
            (model, Some(provider.to_string()))
        }
        _ => (None, None),
    }
}

/// Downloads, imports and starts speaker identification for one finished bot.
/// Returns the new meeting id. Callers hold `IMPORT_LOCK`.
async fn import_one<R: Runtime>(app: &AppHandle<R>, client: &BotClient, job: &BotJob) -> Result<String> {
    if let Some(why) = busy().await {
        bail!("Cannot import now: {}", why);
    }
    let downloads = settings::dir(app)?.join("downloads");
    tokio::fs::create_dir_all(&downloads).await?;
    let wav = downloads.join(format!("{}.wav", job.id));
    client.download_recording(&job.id, &wav).await.context("downloading the recording")?;

    let (model, provider) = transcription_choice(app).await;
    let language = crate::get_language_preference_internal().filter(|l| !l.is_empty());
    let title = if job.title.trim().is_empty() { "Bot recording".to_string() } else { job.title.clone() };
    log::info!("Meeting bot: importing recording {} ({:?})", job.id, provider);
    let result = crate::audio::import::start_import(
        app.clone(),
        wav.to_string_lossy().into_owned(),
        title.clone(),
        language,
        model,
        provider,
    )
    .await;
    // The import copies the audio into the meeting folder; the download is no longer needed.
    remove_quietly(&wav).await;
    let result = result?;

    match crate::diarization::commands::diarization_start(app.clone(), result.meeting_id.clone(), None, Some(true)).await {
        Ok(r) if r.status != "started" => log::info!("Meeting bot: speaker identification skipped: {:?}", r.reason),
        Ok(_) => {}
        Err(e) => log::warn!("Meeting bot: speaker identification did not start: {}", e),
    }
    let _ = app.emit(
        "meeting-bot-imported",
        serde_json::json!({ "jobId": job.id, "meetingId": result.meeting_id, "title": title }),
    );
    Ok(result.meeting_id)
}

async fn remove_quietly(path: &Path) {
    let _ = tokio::fs::remove_file(path).await;
}

fn record_outcome<R: Runtime>(app: &AppHandle<R>, job_id: &str, outcome: &Result<String>) {
    let mut records = load_records(app);
    let entry = records.entry(job_id.to_string()).or_default();
    match outcome {
        Ok(meeting_id) => {
            entry.meeting_id = Some(meeting_id.clone());
            entry.last_error = None;
            entry.imported_at = Some(chrono::Utc::now().to_rfc3339());
        }
        Err(e) => {
            entry.attempts += 1;
            entry.last_error = Some(format!("{:#}", e));
        }
    }
    if let Err(e) = save_records(app, &records) {
        log::warn!("Meeting bot: could not save import records: {}", e);
    }
}

pub fn client_for<R: Runtime>(app: &AppHandle<R>) -> Result<(BotClient, settings::StoredSettings)> {
    let stored = settings::load(app)?;
    let (token, _) = settings::token(app, &stored);
    let token = token.ok_or_else(|| anyhow!("Add the bot service's access token in Meeting Bot settings"))?;
    Ok((BotClient::new(&stored.base_url, &token)?, stored))
}

/// Imports one bot recording now, when the user asks. Works with automatic import turned off,
/// and retries a recording whose automatic attempts ran out.
pub async fn import_now<R: Runtime>(app: &AppHandle<R>, job_id: &str) -> Result<String> {
    let _lock = IMPORT_LOCK.try_lock().map_err(|_| anyhow!("Another bot recording is being imported"))?;
    let (client, _) = client_for(app)?;
    if let Some(done) = load_records(app).get(job_id).and_then(|r| r.meeting_id.clone()) {
        return Ok(done);
    }
    let job = client.list().await?.into_iter().find(|j| j.id == job_id).ok_or_else(|| anyhow!("That bot no longer exists"))?;
    if job.status != "finished" || job.recording.is_none() {
        bail!("This bot has no finished recording yet");
    }
    let outcome = import_one(app, &client, &job).await;
    record_outcome(app, job_id, &outcome);
    outcome
}

/// One pass of the timer: imports at most one recording.
async fn tick<R: Runtime>(app: &AppHandle<R>) {
    let Ok(stored) = settings::load(app) else { return };
    if !stored.auto_import || busy().await.is_some() || app.try_state::<crate::state::AppState>().is_none() {
        return;
    }
    let Ok((client, _)) = client_for(app) else { return };
    let Ok(_lock) = IMPORT_LOCK.try_lock() else { return };
    let jobs = match client.list().await {
        Ok(jobs) => jobs,
        Err(e) => {
            log::debug!("Meeting bot: service not reachable: {}", e);
            return;
        }
    };
    let records = load_records(app);
    if let Some(job) = pending(&jobs, &records).first() {
        let outcome = import_one(app, &client, job).await;
        if let Err(e) = &outcome {
            log::warn!("Meeting bot: import of {} failed: {:#}", job.id, e);
        }
        record_outcome(app, &job.id, &outcome);
    }
}

/// Starts the timer. It does nothing until the user has set up a bot service.
pub fn spawn<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        // Leave start-up to the rest of the app.
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            tick(&app).await;
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_bot::client::BotRecording;

    fn job(id: &str, status: &str, seconds: Option<f64>, ended: &str) -> BotJob {
        BotJob {
            id: id.into(),
            title: "t".into(),
            url: "https://meet.google.com/abc-defg-hij".into(),
            platform: "google-meet".into(),
            bot_name: "b".into(),
            start_at: "2026-12-10T10:00:00Z".into(),
            status: status.into(),
            created_at: "2026-12-10T09:00:00Z".into(),
            joined_at: None,
            ended_at: Some(ended.into()),
            end_reason: None,
            error: None,
            recording: seconds.map(|s| BotRecording { seconds: s, bytes: 0, tracks: 1 }),
            screenshot: None,
        }
    }

    #[test]
    fn pending_picks_finished_unimported_recordings_oldest_first() {
        let jobs = vec![
            job("late", "finished", Some(60.0), "2026-12-10T12:00:00Z"),
            job("early", "finished", Some(60.0), "2026-12-10T11:00:00Z"),
            job("live", "recording", Some(60.0), "2026-12-10T10:00:00Z"),
            job("empty", "finished", Some(0.2), "2026-12-10T10:00:00Z"),
            job("none", "failed", None, "2026-12-10T10:00:00Z"),
            job("done", "finished", Some(60.0), "2026-12-10T10:00:00Z"),
            job("given-up", "finished", Some(60.0), "2026-12-10T10:00:00Z"),
            job("retry", "finished", Some(60.0), "2026-12-10T13:00:00Z"),
        ];
        let mut records = Records::new();
        records.insert("done".into(), ImportRecord { meeting_id: Some("m".into()), ..Default::default() });
        records.insert("given-up".into(), ImportRecord { attempts: MAX_ATTEMPTS, ..Default::default() });
        records.insert("retry".into(), ImportRecord { attempts: 1, ..Default::default() });
        let ids: Vec<&str> = pending(&jobs, &records).iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["early", "late", "retry"]);
    }
}
