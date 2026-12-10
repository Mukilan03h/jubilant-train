use crate::api::{TranscriptSearchResult, TranscriptSegment};
use chrono::Utc;
use sqlx::{Connection, Error as SqlxError, SqlitePool};
use log::{error, info};
use uuid::Uuid;

pub struct TranscriptsRepository;

/// Inserts one transcript row. The single place that writes `transcripts`, used by live save,
/// re-transcription and import so new columns are written everywhere.
pub(crate) async fn insert_segment<'e, E>(
    executor: E,
    id: &str,
    meeting_id: &str,
    segment: &TranscriptSegment,
) -> Result<(), SqlxError>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(
        "INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration,
                                  channel, speaker_id, engine, language, raw_text)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(meeting_id)
    .bind(&segment.text)
    .bind(&segment.timestamp)
    .bind(segment.audio_start_time)
    .bind(segment.audio_end_time)
    .bind(segment.duration)
    .bind(&segment.channel)
    .bind(&segment.speaker_id)
    .bind(&segment.engine)
    .bind(&segment.language)
    .bind(&segment.raw_text)
    .execute(executor)
    .await?;
    Ok(())
}

impl TranscriptsRepository {
    /// Saves a new meeting and its associated transcript segments.
    /// This function uses a transaction to ensure that either both the meeting
    /// and all its transcripts are saved, or none of them are.
    pub async fn save_transcript(
        pool: &SqlitePool,
        meeting_title: &str,
        transcripts: &[TranscriptSegment],
        folder_path: Option<String>,
    ) -> Result<String, SqlxError> {
        let meeting_id = format!("meeting-{}", Uuid::new_v4());

        let mut conn = pool.acquire().await?;
        let mut transaction = conn.begin().await?;

        let now = Utc::now();

        // 1. Create the new meeting
        let result = sqlx::query(
            "INSERT INTO meetings (id, title, created_at, updated_at, folder_path) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&meeting_id)
        .bind(meeting_title)
        .bind(now)
        .bind(now)
        .bind(&folder_path)
        .execute(&mut *transaction)
        .await;

        if let Err(e) = result {
            error!("Failed to create meeting with id: {}", meeting_id);
            transaction.rollback().await?;
            return Err(e);
        }

        info!("Successfully created meeting with id: {}", meeting_id);

        // Fork (FR-4.3): final echo pass over the whole meeting. Only segments carrying a channel
        // take part, so upstream (mixed) transcripts are saved exactly as before.
        let filtered;
        let transcripts = if transcripts.iter().any(|t| t.channel.is_some()) {
            let mut kept = transcripts.to_vec();
            let removed = crate::diarization::echo_guard::filter_echoes(&mut kept, echo_view);
            if removed > 0 {
                info!("Echo guard removed {} microphone segments before saving", removed);
            }
            filtered = kept;
            &filtered[..]
        } else {
            transcripts
        };

        // 2. Save each transcript segment with audio timing fields
        for segment in transcripts {
            let transcript_id = format!("transcript-{}", Uuid::new_v4());
            let result = insert_segment(&mut *transaction, &transcript_id, &meeting_id, segment).await;

            if let Err(e) = result {
                error!("Failed to save transcript segment for meeting {}", meeting_id);
                transaction.rollback().await?;
                return Err(e);
            }
        }

        info!(
            "Successfully saved {} transcript segments for meeting {}",
            transcripts.len(),
            meeting_id
        );

        // Commit the transaction
        transaction.commit().await?;

        Ok(meeting_id)
    }

    /// Searches for a query string within the transcripts.
    /// It returns a list of matching transcripts with context.
    pub async fn search_transcripts(
        pool: &SqlitePool,
        query: &str,
    ) -> Result<Vec<TranscriptSearchResult>, SqlxError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }

        let search_query = format!("%{}%", query.to_lowercase());

        let rows = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT m.id, m.title, t.transcript, t.timestamp
             FROM meetings m
             JOIN transcripts t ON m.id = t.meeting_id
             WHERE LOWER(t.transcript) LIKE ?",
        )
        .bind(&search_query)
        .fetch_all(pool)
        .await?;

        let results = rows
            .into_iter()
            .map(|(id, title, transcript, timestamp)| {
                let match_context = Self::get_match_context(&transcript, query);
                TranscriptSearchResult {
                    id,
                    title,
                    match_context,
                    timestamp,
                }
            })
            .collect();

        Ok(results)
    }

    /// Helper function to extract a snippet of text around the first match of a query.
    fn get_match_context(transcript: &str, query: &str) -> String {
        let transcript_lower = transcript.to_lowercase();
        let query_lower = query.to_lowercase();

        match transcript_lower.find(&query_lower) {
            Some(match_index) => {
                let start_index = match_index.saturating_sub(100);
                let end_index = (match_index + query.len() + 100).min(transcript.len());

                let mut context = String::new();
                if start_index > 0 {
                    context.push_str("...");
                }
                context.push_str(&transcript[start_index..end_index]);
                if end_index < transcript.len() {
                    context.push_str("...");
                }
                context
            }
            None => transcript.chars().take(200).collect(), // Fallback to the start of the transcript
        }
    }
}

/// `(is_mic, span)` of a saved segment for the echo guard; `None` without channel or timing.
fn echo_view(segment: &TranscriptSegment) -> Option<(bool, crate::diarization::echo_guard::Span<'_>)> {
    let is_mic = match segment.channel.as_deref()? {
        crate::audio::channel_split::CHANNEL_MIC => true,
        crate::audio::channel_split::CHANNEL_SYSTEM => false,
        _ => return None,
    };
    Some((
        is_mic,
        crate::diarization::echo_guard::Span {
            start: segment.audio_start_time?,
            end: segment.audio_end_time?,
            text: &segment.text,
        },
    ))
}

#[cfg(test)]
mod fork_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        // One connection: every connection to sqlite::memory: is a separate database.
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn seg(text: &str, start: f64, end: f64, channel: Option<&str>) -> TranscriptSegment {
        TranscriptSegment {
            id: String::new(),
            text: text.into(),
            timestamp: "00:00".into(),
            audio_start_time: Some(start),
            audio_end_time: Some(end),
            duration: Some(end - start),
            channel: channel.map(Into::into),
            speaker_id: (channel == Some("mic")).then(|| "you".into()),
            engine: Some("shruti".into()),
            language: Some("ta".into()),
            ..Default::default()
        }
    }

    async fn saved(pool: &SqlitePool, meeting_id: &str) -> Vec<(String, Option<String>, Option<String>, Option<String>)> {
        sqlx::query_as("SELECT transcript, channel, speaker_id, engine FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time")
            .bind(meeting_id)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn mixed_transcripts_are_saved_unchanged() {
        let pool = pool().await;
        // Identical overlapping text without channels must not be touched.
        let segments = vec![seg("same words said here", 0.0, 2.0, None), seg("same words said here", 0.1, 2.1, None)];
        let id = TranscriptsRepository::save_transcript(&pool, "m", &segments, None).await.unwrap();
        assert_eq!(saved(&pool, &id).await.len(), 2);
    }

    #[tokio::test]
    async fn channel_transcripts_drop_mic_echo_and_keep_new_columns() {
        let pool = pool().await;
        let segments = vec![
            seg("shall we review the budget now", 0.0, 3.0, Some("system")),
            seg("shall we review the budget now", 0.2, 3.1, Some("mic")),
            seg("yes let's start with marketing", 4.0, 6.0, Some("mic")),
        ];
        let id = TranscriptsRepository::save_transcript(&pool, "m", &segments, None).await.unwrap();
        let rows = saved(&pool, &id).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], ("shall we review the budget now".into(), Some("system".into()), None, Some("shruti".into())));
        assert_eq!(rows[1].1.as_deref(), Some("mic"));
        assert_eq!(rows[1].2.as_deref(), Some("you"));
    }
}
