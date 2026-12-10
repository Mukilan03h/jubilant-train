//! Post-meeting diarization job (FR-5.1, FR-5.5, FR-6): one at a time, cancellable, with progress
//! events. The transcript stays usable throughout; labels are written in one transaction at the end.
//!
//! Events: `diarization-progress {meetingId, percent}`, `diarization-complete {meetingId, speakers,
//! labelled}`, `diarization-error {meetingId, error, cancelled}`.

use super::alignment::align;
use super::ort_diarizer::OrtDiarizer;
use super::store::{self, NewSpeaker, SegmentRow};
use super::{Cancelled, DiarizeOptions, Diarizer, Progress};
use crate::audio::channel_split::{CHANNEL_SYSTEM, SYSTEM_TRACK_FILE};
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Runtime};
use tokio_util::sync::CancellationToken;

static CURRENT: Mutex<Option<(String, CancellationToken)>> = Mutex::new(None);

/// Which segments the audio covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scope {
    /// `system_audio.wav`: label the system-channel segments; mic segments stay "You".
    System,
    /// The mixed recording (channel split off or one device): label every segment.
    All,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub meeting_id: String,
    pub speakers: usize,
    pub labelled: usize,
}

pub fn running_meeting() -> Option<String> {
    CURRENT.lock().unwrap().as_ref().map(|(id, _)| id.clone())
}

pub fn cancel(meeting_id: &str) -> bool {
    match CURRENT.lock().unwrap().as_ref() {
        Some((id, token)) if id == meeting_id => {
            token.cancel();
            true
        }
        _ => false,
    }
}

/// Picks the audio to diarize for a meeting folder and its segments.
pub fn choose_audio(folder: &Path, segments: &[SegmentRow]) -> Option<(PathBuf, Scope)> {
    let system_track = folder.join(SYSTEM_TRACK_FILE);
    if system_track.is_file() && segments.iter().any(|s| s.channel.as_deref() == Some(CHANNEL_SYSTEM)) {
        return Some((system_track, Scope::System));
    }
    if segments.iter().any(|s| s.channel.is_some()) {
        // Split recording without a system track (audio saving was off): nothing to diarize.
        return None;
    }
    mixed_audio_file(folder).map(|p| (p, Scope::All))
}

fn mixed_audio_file(folder: &Path) -> Option<PathBuf> {
    // metadata.json names the file the recorder wrote; audio.mp4 is the default.
    let named = std::fs::read_to_string(folder.join("metadata.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("audio_file").and_then(|f| f.as_str()).map(|f| folder.join(f)));
    named.into_iter().chain([folder.join("audio.mp4")]).find(|p| p.is_file())
}

/// `(transcript id, (start, end))` of the segments in scope.
pub fn segments_in_scope(segments: &[SegmentRow], scope: Scope) -> Vec<(String, (f64, f64))> {
    segments
        .iter()
        .filter(|s| match scope {
            Scope::System => s.channel.as_deref() == Some(CHANNEL_SYSTEM),
            Scope::All => s.channel.is_none(),
        })
        .filter_map(|s| Some((s.id.clone(), (s.start?, s.end?))))
        .collect()
}

struct EventProgress<R: Runtime> {
    app: AppHandle<R>,
    meeting_id: String,
    token: CancellationToken,
    last: AtomicU8,
}

impl<R: Runtime> Progress for EventProgress<R> {
    fn report(&self, fraction: f32) {
        // 5 % for decoding happens before the diarizer starts.
        let percent = (5.0 + fraction.clamp(0.0, 1.0) * 94.0) as u8;
        if self.last.swap(percent, Ordering::Relaxed) != percent {
            let _ = self.app.emit("diarization-progress", serde_json::json!({ "meetingId": self.meeting_id, "percent": percent }));
        }
    }
    fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

/// Starts a job in the background. Errors only if one is already running.
pub fn start<R: Runtime>(app: AppHandle<R>, pool: SqlitePool, models_root: PathBuf, meeting_id: String, hint: Option<usize>) -> Result<(), String> {
    let token = CancellationToken::new();
    {
        let mut current = CURRENT.lock().unwrap();
        if let Some((id, _)) = current.as_ref() {
            return Err(if *id == meeting_id {
                "Speakers are already being identified for this meeting".into()
            } else {
                "Speakers are being identified for another meeting; try again when it finishes".into()
            });
        }
        *current = Some((meeting_id.clone(), token.clone()));
    }
    tauri::async_runtime::spawn(async move {
        let progress: Arc<dyn Progress + Send + Sync> =
            Arc::new(EventProgress { app: app.clone(), meeting_id: meeting_id.clone(), token, last: AtomicU8::new(0) });
        let result = run(&pool, &models_root, &meeting_id, hint, progress).await;
        let (status, error) = match &result {
            Ok(_) => ("completed", None),
            Err(e) if e.downcast_ref::<Cancelled>().is_some() => ("cancelled", None),
            Err(e) => ("failed", Some(format!("{:#}", e))),
        };
        if let Err(e) = store::finish_run(&pool, &meeting_id, status, result.as_ref().ok().map(|s| s.speakers), error.as_deref()).await {
            log::warn!("diarization: could not record run status: {}", e);
        }
        *CURRENT.lock().unwrap() = None;
        match result {
            Ok(summary) => {
                log::info!("diarization: {} speakers, {} segments labelled", summary.speakers, summary.labelled);
                let _ = app.emit("diarization-complete", &summary);
            }
            Err(e) => {
                let cancelled = e.downcast_ref::<Cancelled>().is_some();
                if !cancelled {
                    log::warn!("diarization failed: {:#}", e);
                }
                let message = if cancelled { "Cancelled".to_string() } else { user_message(&e) };
                let _ = app.emit("diarization-error", serde_json::json!({ "meetingId": meeting_id, "error": message, "cancelled": cancelled }));
            }
        }
    });
    Ok(())
}

fn user_message(e: &anyhow::Error) -> String {
    format!("Could not identify speakers: {}", e)
}

async fn run(pool: &SqlitePool, models_root: &Path, meeting_id: &str, hint: Option<usize>, progress: Arc<dyn Progress + Send + Sync>) -> Result<Summary> {
    let folder = store::meeting_folder(pool, meeting_id).await?.ok_or_else(|| anyhow!("this meeting has no recording folder"))?;
    let segments = store::segments(pool, meeting_id).await?;
    let (audio_path, scope) = choose_audio(Path::new(&folder), &segments)
        .ok_or_else(|| anyhow!("no saved audio for this meeting (turn on \"Save Audio Recordings\" to identify speakers)"))?;
    let scoped = segments_in_scope(&segments, scope);

    let diarizer_name = "pyannote-seg3+campplus";
    store::start_run(pool, meeting_id, diarizer_name, hint).await?;
    progress.report(0.0);

    let models_root = models_root.to_path_buf();
    let worker_progress = progress.clone();
    // All cores (60 min in ~2 min on 4 vCPU); one is left free if a new recording is running.
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let threads = if crate::audio::recording_commands::is_recording().await { cores.saturating_sub(1) } else { cores }.clamp(1, 8);
    // ORT and decoding are CPU-bound: keep them off the async runtime.
    let (output, embedding_model) = tokio::task::spawn_blocking(move || -> Result<_> {
        let progress = worker_progress.as_ref();
        let audio = crate::audio::decoder::decode_audio_file(&audio_path)
            .with_context(|| format!("reading {}", audio_path.display()))?
            .to_whisper_format();
        if progress.is_cancelled() {
            return Err(Cancelled.into());
        }
        let mut diarizer = OrtDiarizer::load(&models_root, threads)?;
        let output = diarizer.diarize(&audio, &DiarizeOptions { num_speakers: hint }, progress)?;
        Ok((output, diarizer.embedding_model()))
    })
    .await
    .map_err(|e| anyhow!("diarization task failed: {}", e))??;

    if progress.is_cancelled() {
        return Err(Cancelled.into());
    }
    let alignments = align(&scoped.iter().map(|(_, span)| *span).collect::<Vec<_>>(), &output.turns);
    let labels: Vec<(String, Option<usize>)> = scoped.iter().zip(&alignments).map(|((id, _), a)| (id.clone(), a.speaker)).collect();
    // Only speakers that ended up labelling a segment are kept, renumbered in order of appearance.
    let (speakers, labels) = keep_used_speakers(&output.speakers, labels);
    store::save_result(pool, meeting_id, embedding_model, &speakers, &labels).await?;
    // Suggestions are a convenience: a failure here must not fail the run.
    if let Err(e) = super::voices::suggest_for_meeting(pool, meeting_id).await {
        log::warn!("speaker suggestions failed: {}", e);
    }
    progress.report(1.0);
    Ok(Summary { meeting_id: meeting_id.to_string(), speakers: speakers.len(), labelled: labels.iter().filter(|l| l.1.is_some()).count() })
}

/// Drops speakers with no labelled segment (e.g. someone heard only under another voice) and
/// renumbers the rest by first labelled segment.
fn keep_used_speakers(profiles: &[super::SpeakerProfile], labels: Vec<(String, Option<usize>)>) -> (Vec<NewSpeaker>, Vec<(String, Option<usize>)>) {
    let mut map: Vec<Option<usize>> = vec![None; profiles.len()];
    let mut order = Vec::new();
    for (_, l) in &labels {
        if let Some(k) = l {
            if map[*k].is_none() {
                map[*k] = Some(order.len());
                order.push(*k);
            }
        }
    }
    let speakers = order
        .iter()
        .map(|k| NewSpeaker { embedding: profiles[*k].embedding.clone(), speech_seconds: profiles[*k].speech_seconds })
        .collect();
    let labels = labels.into_iter().map(|(id, l)| (id, l.and_then(|k| map[k]))).collect();
    (speakers, labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diarization::SpeakerProfile;

    fn seg(id: &str, start: f64, end: f64, channel: Option<&str>) -> SegmentRow {
        SegmentRow { id: id.into(), start: Some(start), end: Some(end), channel: channel.map(Into::into) }
    }

    #[test]
    fn chooses_system_track_for_split_meetings() {
        let dir = tempfile::tempdir().unwrap();
        let segs = [seg("a", 0.0, 1.0, Some("system")), seg("b", 1.0, 2.0, Some("mic"))];
        assert_eq!(choose_audio(dir.path(), &segs), None);
        std::fs::write(dir.path().join(SYSTEM_TRACK_FILE), b"x").unwrap();
        std::fs::write(dir.path().join("audio.mp4"), b"x").unwrap();
        assert_eq!(choose_audio(dir.path(), &segs), Some((dir.path().join(SYSTEM_TRACK_FILE), Scope::System)));
        assert_eq!(segments_in_scope(&segs, Scope::System).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), vec!["a"]);
    }

    #[test]
    fn chooses_mixed_recording_for_upstream_meetings() {
        let dir = tempfile::tempdir().unwrap();
        let segs = [seg("a", 0.0, 1.0, None)];
        assert_eq!(choose_audio(dir.path(), &segs), None);
        std::fs::write(dir.path().join("audio.mp4"), b"x").unwrap();
        assert_eq!(choose_audio(dir.path(), &segs), Some((dir.path().join("audio.mp4"), Scope::All)));
        std::fs::write(dir.path().join("recording.wav"), b"x").unwrap();
        std::fs::write(dir.path().join("metadata.json"), r#"{"audio_file":"recording.wav"}"#).unwrap();
        assert_eq!(choose_audio(dir.path(), &segs).unwrap().0, dir.path().join("recording.wav"));
    }

    #[test]
    fn unused_speakers_are_dropped_and_renumbered() {
        let p = |x: f32| SpeakerProfile { embedding: vec![x], speech_seconds: x as f64 };
        let profiles = [p(0.0), p(1.0), p(2.0)];
        let labels = vec![("a".into(), Some(2)), ("b".into(), None), ("c".into(), Some(0)), ("d".into(), Some(2))];
        let (speakers, labels) = keep_used_speakers(&profiles, labels);
        assert_eq!(speakers.iter().map(|s| s.embedding[0]).collect::<Vec<_>>(), vec![2.0, 0.0]);
        assert_eq!(labels.iter().map(|l| l.1).collect::<Vec<_>>(), vec![Some(0), None, Some(1), Some(0)]);
    }
}
