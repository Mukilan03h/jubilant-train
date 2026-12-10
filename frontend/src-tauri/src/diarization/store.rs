//! Database access for diarization results (FR-5, FR-6, FR-7.1). Tables come from the additive
//! migration `20261210000000_add_shruti_and_speaker_diarization.sql`.

use crate::audio::channel_split::{CHANNEL_MIC, CHANNEL_SYSTEM, SPEAKER_YOU};
use chrono::Utc;
use serde::Serialize;
use sqlx::{Row, SqlitePool};

/// Meeting-local id of diarized speaker `index` (0-based): "S1", "S2", ...
pub fn speaker_id(index: usize) -> String {
    format!("S{}", index + 1)
}

pub fn default_label(index: usize) -> String {
    format!("Speaker {}", index + 1)
}

pub fn embedding_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn blob_to_embedding(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// A transcript segment as diarization sees it.
#[derive(Debug, Clone)]
pub struct SegmentRow {
    pub id: String,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub channel: Option<String>,
}

pub async fn meeting_folder(pool: &SqlitePool, meeting_id: &str) -> sqlx::Result<Option<String>> {
    let row = sqlx::query("SELECT folder_path FROM meetings WHERE id = ?").bind(meeting_id).fetch_optional(pool).await?;
    Ok(row.and_then(|r| r.get::<Option<String>, _>("folder_path")))
}

pub async fn segments(pool: &SqlitePool, meeting_id: &str) -> sqlx::Result<Vec<SegmentRow>> {
    let rows = sqlx::query(
        "SELECT id, audio_start_time, audio_end_time, channel FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| SegmentRow { id: r.get("id"), start: r.get("audio_start_time"), end: r.get("audio_end_time"), channel: r.get("channel") })
        .collect())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunStatus {
    pub meeting_id: String,
    pub status: String,
    pub diarizer: Option<String>,
    pub num_speakers_hint: Option<i64>,
    pub speakers_found: Option<i64>,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

pub async fn start_run(pool: &SqlitePool, meeting_id: &str, diarizer: &str, hint: Option<usize>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO diarization_runs (meeting_id, status, diarizer, num_speakers_hint, speakers_found, error, started_at, finished_at)
         VALUES (?, 'running', ?, ?, NULL, NULL, ?, NULL)
         ON CONFLICT(meeting_id) DO UPDATE SET status = 'running', diarizer = excluded.diarizer,
           num_speakers_hint = excluded.num_speakers_hint, speakers_found = NULL, error = NULL,
           started_at = excluded.started_at, finished_at = NULL",
    )
    .bind(meeting_id)
    .bind(diarizer)
    .bind(hint.map(|h| h as i64))
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn finish_run(pool: &SqlitePool, meeting_id: &str, status: &str, speakers: Option<usize>, error: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE diarization_runs SET status = ?, speakers_found = ?, error = ?, finished_at = ? WHERE meeting_id = ?")
        .bind(status)
        .bind(speakers.map(|s| s as i64))
        .bind(error)
        .bind(Utc::now().to_rfc3339())
        .bind(meeting_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn run_status(pool: &SqlitePool, meeting_id: &str) -> sqlx::Result<Option<RunStatus>> {
    let row = sqlx::query("SELECT * FROM diarization_runs WHERE meeting_id = ?").bind(meeting_id).fetch_optional(pool).await?;
    Ok(row.map(|r| RunStatus {
        meeting_id: r.get("meeting_id"),
        status: r.get("status"),
        diarizer: r.get("diarizer"),
        num_speakers_hint: r.get("num_speakers_hint"),
        speakers_found: r.get("speakers_found"),
        error: r.get("error"),
        started_at: r.get("started_at"),
        finished_at: r.get("finished_at"),
    }))
}

/// Runs left as 'running' by a crash or a closed app are marked failed at startup.
pub async fn fail_interrupted_runs(pool: &SqlitePool) -> sqlx::Result<u64> {
    let r = sqlx::query("UPDATE diarization_runs SET status = 'failed', error = 'Interrupted', finished_at = ? WHERE status = 'running'")
        .bind(Utc::now().to_rfc3339())
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

/// One diarized speaker to store.
pub struct NewSpeaker {
    pub embedding: Vec<f32>,
    pub speech_seconds: f64,
}

/// Replaces the meeting's diarized speakers and segment labels in one transaction.
///
/// * `speakers[i]` becomes `S{i+1}` / "Speaker {i+1}".
/// * `labels`: `(transcript id, Some(index) | None)` for every segment in the diarized scope;
///   `None` clears a previous label.
/// * A "You" row is kept for meetings with microphone segments (FR-4.2), and its name survives.
pub async fn save_result(
    pool: &SqlitePool,
    meeting_id: &str,
    embedding_model: &str,
    speakers: &[NewSpeaker],
    labels: &[(String, Option<usize>)],
) -> sqlx::Result<()> {
    let now = Utc::now().to_rfc3339();
    let mut tx = pool.begin().await?;
    // Names given to the previous run's speakers carry over to matching voices (FR-7.1).
    let previous: Vec<(Vec<f32>, String, String, Option<String>)> = sqlx::query(
        "SELECT embedding, embedding_model, display_name, saved_speaker_id FROM meeting_speakers
         WHERE meeting_id = ? AND speaker_id <> ? AND display_name IS NOT NULL AND embedding IS NOT NULL AND embedding_model IS NOT NULL",
    )
    .bind(meeting_id)
    .bind(SPEAKER_YOU)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| (blob_to_embedding(r.get::<Vec<u8>, _>("embedding").as_slice()), r.get("embedding_model"), r.get("display_name"), r.get("saved_speaker_id")))
    .collect();
    sqlx::query("DELETE FROM meeting_speakers WHERE meeting_id = ? AND speaker_id <> ?")
        .bind(meeting_id)
        .bind(SPEAKER_YOU)
        .execute(&mut *tx)
        .await?;
    for (i, s) in speakers.iter().enumerate() {
        sqlx::query(
            "INSERT INTO meeting_speakers (meeting_id, speaker_id, default_label, display_name, embedding, embedding_model,
               speech_seconds, created_at, updated_at) VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?)",
        )
        .bind(meeting_id)
        .bind(speaker_id(i))
        .bind(default_label(i))
        .bind(embedding_to_blob(&s.embedding))
        .bind(embedding_model)
        .bind(s.speech_seconds)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    let new_ids: Vec<(String, Vec<f32>)> = speakers.iter().enumerate().map(|(i, s)| (speaker_id(i), s.embedding.clone())).collect();
    super::voices::carry_names(&mut tx, meeting_id, embedding_model, &previous, &new_ids).await?;
    let has_mic: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM transcripts WHERE meeting_id = ? AND channel = ?)")
        .bind(meeting_id)
        .bind(CHANNEL_MIC)
        .fetch_one(&mut *tx)
        .await?;
    if has_mic {
        sqlx::query(
            "INSERT OR IGNORE INTO meeting_speakers (meeting_id, speaker_id, default_label, created_at, updated_at) VALUES (?, ?, 'You', ?, ?)",
        )
        .bind(meeting_id)
        .bind(SPEAKER_YOU)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    for (id, label) in labels {
        sqlx::query("UPDATE transcripts SET speaker_id = ? WHERE id = ? AND meeting_id = ? AND (channel IS NULL OR channel = ?)")
            .bind(label.map(speaker_id))
            .bind(id)
            .bind(meeting_id)
            .bind(CHANNEL_SYSTEM)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSpeaker {
    pub speaker_id: String,
    pub label: String,
    pub default_label: String,
    pub display_name: Option<String>,
    pub speech_seconds: Option<f64>,
    pub saved_speaker_id: Option<String>,
    pub suggested_speaker_id: Option<String>,
    pub suggested_name: Option<String>,
    pub suggestion_score: Option<f64>,
}

pub async fn meeting_speakers(pool: &SqlitePool, meeting_id: &str) -> sqlx::Result<Vec<MeetingSpeaker>> {
    let rows = sqlx::query(
        "SELECT ms.speaker_id, ms.default_label, ms.display_name, ms.speech_seconds, ms.saved_speaker_id,
                ms.suggested_speaker_id, ms.suggestion_score, s.name AS suggested_name
         FROM meeting_speakers ms LEFT JOIN speakers s ON s.id = ms.suggested_speaker_id
         WHERE ms.meeting_id = ?
         ORDER BY CASE WHEN ms.speaker_id = ? THEN 0 ELSE 1 END, CAST(SUBSTR(ms.speaker_id, 2) AS INTEGER)",
    )
    .bind(meeting_id)
    .bind(SPEAKER_YOU)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let default_label: String = r.get("default_label");
            let display_name: Option<String> = r.get("display_name");
            MeetingSpeaker {
                speaker_id: r.get("speaker_id"),
                label: display_name.clone().unwrap_or_else(|| default_label.clone()),
                default_label,
                display_name,
                speech_seconds: r.get("speech_seconds"),
                saved_speaker_id: r.get("saved_speaker_id"),
                suggested_speaker_id: r.get("suggested_speaker_id"),
                suggested_name: r.get("suggested_name"),
                suggestion_score: r.get("suggestion_score"),
            }
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    pub(crate) async fn pool_with_meeting(meeting_id: &str) -> SqlitePool {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at, folder_path) VALUES (?, 't', 'x', 'x', '/tmp/m')")
            .bind(meeting_id)
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    pub(crate) async fn add_segment(pool: &SqlitePool, meeting_id: &str, id: &str, start: f64, end: f64, channel: Option<&str>) {
        let speaker = (channel == Some(CHANNEL_MIC)).then_some(SPEAKER_YOU);
        sqlx::query(
            "INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, channel, speaker_id)
             VALUES (?, ?, 'text', 'x', ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(meeting_id)
        .bind(start)
        .bind(end)
        .bind(channel)
        .bind(speaker)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn speaker_of(pool: &SqlitePool, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT speaker_id FROM transcripts WHERE id = ?").bind(id).fetch_one(pool).await.unwrap()
    }

    #[test]
    fn embedding_blob_round_trips() {
        let v = vec![0.5f32, -1.25, 3.0e-7];
        assert_eq!(blob_to_embedding(&embedding_to_blob(&v)), v);
    }

    #[tokio::test]
    async fn save_result_labels_system_segments_and_keeps_you() {
        let pool = pool_with_meeting("m").await;
        add_segment(&pool, "m", "a", 0.0, 2.0, Some("system")).await;
        add_segment(&pool, "m", "b", 2.0, 4.0, Some("mic")).await;
        add_segment(&pool, "m", "c", 4.0, 6.0, Some("system")).await;
        let speakers = [NewSpeaker { embedding: vec![1.0, 0.0], speech_seconds: 2.0 }, NewSpeaker { embedding: vec![0.0, 1.0], speech_seconds: 2.0 }];
        // A label aimed at the mic segment must be ignored.
        let labels = vec![("a".into(), Some(0)), ("b".into(), Some(1)), ("c".into(), Some(1))];
        save_result(&pool, "m", "model", &speakers, &labels).await.unwrap();
        assert_eq!(speaker_of(&pool, "a").await.as_deref(), Some("S1"));
        assert_eq!(speaker_of(&pool, "b").await.as_deref(), Some("you"));
        assert_eq!(speaker_of(&pool, "c").await.as_deref(), Some("S2"));

        let list = meeting_speakers(&pool, "m").await.unwrap();
        let ids: Vec<_> = list.iter().map(|s| s.speaker_id.as_str()).collect();
        assert_eq!(ids, vec!["you", "S1", "S2"]);
        assert_eq!(list[0].label, "You");
        assert_eq!(list[1].label, "Speaker 1");

        // Re-running replaces diarized speakers but not "you".
        sqlx::query("UPDATE meeting_speakers SET display_name = 'Me' WHERE speaker_id = 'you'").execute(&pool).await.unwrap();
        save_result(&pool, "m", "model", &speakers[..1], &[("a".into(), Some(0)), ("c".into(), None)]).await.unwrap();
        let list = meeting_speakers(&pool, "m").await.unwrap();
        assert_eq!(list.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), vec!["Me", "Speaker 1"]);
        assert_eq!(speaker_of(&pool, "c").await, None);
    }

    #[tokio::test]
    async fn speakers_sort_numerically() {
        let pool = pool_with_meeting("m").await;
        let speakers: Vec<_> = (0..11).map(|_| NewSpeaker { embedding: vec![1.0], speech_seconds: 1.0 }).collect();
        save_result(&pool, "m", "model", &speakers, &[]).await.unwrap();
        let ids: Vec<_> = meeting_speakers(&pool, "m").await.unwrap().into_iter().map(|s| s.speaker_id).collect();
        assert_eq!(ids.first().unwrap(), "S1");
        assert_eq!(ids.last().unwrap(), "S11");
    }

    #[tokio::test]
    async fn run_status_lifecycle() {
        let pool = pool_with_meeting("m").await;
        start_run(&pool, "m", "d", Some(3)).await.unwrap();
        assert_eq!(run_status(&pool, "m").await.unwrap().unwrap().status, "running");
        assert_eq!(fail_interrupted_runs(&pool).await.unwrap(), 1);
        start_run(&pool, "m", "d", None).await.unwrap();
        finish_run(&pool, "m", "completed", Some(2), None).await.unwrap();
        let s = run_status(&pool, "m").await.unwrap().unwrap();
        assert_eq!((s.status.as_str(), s.speakers_found, s.num_speakers_hint), ("completed", Some(2), None));
    }
}
