//! Speaker naming and voice memory (FR-7).
//!
//! * Renaming a meeting speaker sets its display name (FR-7.1). With "remember" on, the speaker's
//!   embedding is saved under that name in `speakers`, or folded into an existing voice of the same
//!   name and embedding model (FR-7.2).
//! * After diarization, each new speaker is compared with the saved voices of the same embedding model;
//!   the best match at or above [`MATCH_THRESHOLD`] is stored as a suggestion for the user to confirm
//!   (FR-7.3). One saved voice is suggested for at most one speaker per meeting.
//! * Saved voices can be listed, renamed and deleted (FR-7.4).
//!
//! Embeddings are compared only within one embedding model and are stored L2-normalised.

use chrono::Utc;
use serde::Serialize;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use super::clustering::cosine_distance;
use super::store::{blob_to_embedding, embedding_to_blob};
use crate::audio::channel_split::SPEAKER_YOU;

/// Cosine similarity at or above which a saved voice is suggested (FR-7.3). Measured on FLEURS clips with
/// the CAM++ model: same speaker 0.68–0.91, different speakers <= 0.59.
pub const MATCH_THRESHOLD: f32 = 0.75;

/// Longest accepted speaker name, in characters.
pub const MAX_NAME_CHARS: usize = 80;

pub fn similarity(a: &[f32], b: &[f32]) -> f32 {
    1.0 - cosine_distance(a, b)
}

fn normalised(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

/// Trims and checks a user-entered name. `None` for an empty name.
pub fn clean_name(name: &str) -> Result<Option<String>, String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Ok(None);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("Names can be at most {} characters", MAX_NAME_CHARS));
    }
    Ok(Some(name))
}

/// One-to-one assignment of `queries` to `candidates` by descending similarity, keeping only pairs at or
/// above `threshold`. Returns, per query, `(candidate index, similarity)`.
pub fn assign(queries: &[Vec<f32>], candidates: &[Vec<f32>], threshold: f32) -> Vec<Option<(usize, f32)>> {
    let mut pairs = Vec::new();
    for (q, qe) in queries.iter().enumerate() {
        for (c, ce) in candidates.iter().enumerate() {
            if qe.len() == ce.len() && !qe.is_empty() {
                let s = similarity(qe, ce);
                if s >= threshold {
                    pairs.push((s, q, c));
                }
            }
        }
    }
    // Highest similarity first; ties broken by index so the result is deterministic.
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut out = vec![None; queries.len()];
    let mut taken = vec![false; candidates.len()];
    for (s, q, c) in pairs {
        if out[q].is_none() && !taken[c] {
            out[q] = Some((c, s));
            taken[c] = true;
        }
    }
    out
}

/// Running mean of a saved voice and a new sample, renormalised.
fn merge_embedding(saved: &[f32], count: i64, new: &[f32]) -> Vec<f32> {
    if saved.len() != new.len() {
        return normalised(new.to_vec());
    }
    let w = count.max(1) as f32;
    normalised(saved.iter().zip(new).map(|(s, n)| (s * w + n) / (w + 1.0)).collect())
}

struct SavedVoice {
    id: String,
    embedding: Vec<f32>,
}

async fn saved_voices_for_model(tx: &mut Transaction<'_, Sqlite>, model: &str) -> sqlx::Result<Vec<SavedVoice>> {
    let rows = sqlx::query("SELECT id, embedding FROM speakers WHERE embedding_model = ? ORDER BY created_at, id")
        .bind(model)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows.into_iter().map(|r| SavedVoice { id: r.get("id"), embedding: blob_to_embedding(r.get::<Vec<u8>, _>("embedding").as_slice()) }).collect())
}

/// Recomputes suggestions for the meeting's speakers that have no name yet (FR-7.3).
/// Voices already linked to a named speaker of this meeting are not suggested again.
pub async fn suggest_for_meeting(pool: &SqlitePool, meeting_id: &str) -> sqlx::Result<usize> {
    let mut tx = pool.begin().await?;
    let n = suggest_in(&mut tx, meeting_id).await?;
    tx.commit().await?;
    Ok(n)
}

async fn suggest_in(tx: &mut Transaction<'_, Sqlite>, meeting_id: &str) -> sqlx::Result<usize> {
    sqlx::query("UPDATE meeting_speakers SET suggested_speaker_id = NULL, suggestion_score = NULL WHERE meeting_id = ?")
        .bind(meeting_id)
        .execute(&mut **tx)
        .await?;
    let rows = sqlx::query(
        "SELECT speaker_id, embedding, embedding_model, display_name, saved_speaker_id FROM meeting_speakers
         WHERE meeting_id = ? AND embedding IS NOT NULL AND embedding_model IS NOT NULL ORDER BY speaker_id",
    )
    .bind(meeting_id)
    .fetch_all(&mut **tx)
    .await?;
    let linked: Vec<String> = rows.iter().filter_map(|r| r.get::<Option<String>, _>("saved_speaker_id")).collect();
    let mut models: Vec<String> = rows.iter().map(|r| r.get::<String, _>("embedding_model")).collect();
    models.sort();
    models.dedup();

    let now = Utc::now().to_rfc3339();
    let mut suggested = 0;
    for model in models {
        let open: Vec<(String, Vec<f32>)> = rows
            .iter()
            .filter(|r| r.get::<String, _>("embedding_model") == model && r.get::<Option<String>, _>("display_name").is_none())
            .map(|r| (r.get("speaker_id"), blob_to_embedding(r.get::<Vec<u8>, _>("embedding").as_slice())))
            .collect();
        let voices: Vec<SavedVoice> = saved_voices_for_model(tx, &model).await?.into_iter().filter(|v| !linked.contains(&v.id)).collect();
        if open.is_empty() || voices.is_empty() {
            continue;
        }
        let queries: Vec<Vec<f32>> = open.iter().map(|o| o.1.clone()).collect();
        let candidates: Vec<Vec<f32>> = voices.iter().map(|v| v.embedding.clone()).collect();
        for ((speaker_id, _), m) in open.iter().zip(assign(&queries, &candidates, MATCH_THRESHOLD)) {
            if let Some((c, score)) = m {
                sqlx::query(
                    "UPDATE meeting_speakers SET suggested_speaker_id = ?, suggestion_score = ?, updated_at = ? WHERE meeting_id = ? AND speaker_id = ?",
                )
                .bind(&voices[c].id)
                .bind(score as f64)
                .bind(&now)
                .bind(meeting_id)
                .bind(speaker_id)
                .execute(&mut **tx)
                .await?;
                suggested += 1;
            }
        }
    }
    Ok(suggested)
}

/// Copies names from the meeting's previous diarization onto the new speakers whose voice matches
/// (re-identification after re-transcription must not lose names the user gave). `previous` is
/// `(embedding, embedding_model, display_name, saved_speaker_id)` of the old named speakers.
pub(crate) async fn carry_names(
    tx: &mut Transaction<'_, Sqlite>,
    meeting_id: &str,
    embedding_model: &str,
    previous: &[(Vec<f32>, String, String, Option<String>)],
    new_ids: &[(String, Vec<f32>)],
) -> sqlx::Result<()> {
    let old: Vec<&(Vec<f32>, String, String, Option<String>)> = previous.iter().filter(|p| p.1 == embedding_model).collect();
    if old.is_empty() || new_ids.is_empty() {
        return Ok(());
    }
    let queries: Vec<Vec<f32>> = new_ids.iter().map(|n| n.1.clone()).collect();
    let candidates: Vec<Vec<f32>> = old.iter().map(|o| o.0.clone()).collect();
    for ((speaker_id, _), m) in new_ids.iter().zip(assign(&queries, &candidates, MATCH_THRESHOLD)) {
        if let Some((c, _)) = m {
            sqlx::query("UPDATE meeting_speakers SET display_name = ?, saved_speaker_id = ? WHERE meeting_id = ? AND speaker_id = ?")
                .bind(&old[c].2)
                .bind(&old[c].3)
                .bind(meeting_id)
                .bind(speaker_id)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

/// Renames a meeting speaker (FR-7.1). An empty name restores the default label and unlinks the voice.
/// With `remember`, a diarized speaker's voice is saved under the name (FR-7.2); "You" has no voice sample.
/// Returns the saved voice id, if any.
pub async fn rename_speaker(pool: &SqlitePool, meeting_id: &str, speaker_id: &str, name: &str, remember: bool) -> Result<Option<String>, String> {
    let name = clean_name(name)?;
    let mut tx = pool.begin().await.map_err(db)?;
    let row = sqlx::query("SELECT embedding, embedding_model FROM meeting_speakers WHERE meeting_id = ? AND speaker_id = ?")
        .bind(meeting_id)
        .bind(speaker_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or_else(|| "That speaker is no longer in this meeting".to_string())?;
    let now = Utc::now().to_rfc3339();

    let Some(name) = name else {
        sqlx::query("UPDATE meeting_speakers SET display_name = NULL, saved_speaker_id = NULL, updated_at = ? WHERE meeting_id = ? AND speaker_id = ?")
            .bind(&now)
            .bind(meeting_id)
            .bind(speaker_id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        suggest_in(&mut tx, meeting_id).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(None);
    };

    let embedding: Option<Vec<u8>> = row.get("embedding");
    let model: Option<String> = row.get("embedding_model");
    let saved_id = match (remember && speaker_id != SPEAKER_YOU, embedding, model) {
        (true, Some(blob), Some(model)) => Some(remember_voice(&mut tx, &name, &model, &blob_to_embedding(&blob), &now).await.map_err(db)?),
        _ => None,
    };
    sqlx::query(
        "UPDATE meeting_speakers SET display_name = ?, saved_speaker_id = ?, suggested_speaker_id = NULL, suggestion_score = NULL, updated_at = ?
         WHERE meeting_id = ? AND speaker_id = ?",
    )
    .bind(&name)
    .bind(&saved_id)
    .bind(&now)
    .bind(meeting_id)
    .bind(speaker_id)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    // A voice just linked here must not stay suggested for another speaker of the meeting.
    suggest_in(&mut tx, meeting_id).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(saved_id)
}

/// Saves `embedding` under `name`, or folds it into the saved voice with that name (case-insensitive) and model.
async fn remember_voice(tx: &mut Transaction<'_, Sqlite>, name: &str, model: &str, embedding: &[f32], now: &str) -> sqlx::Result<String> {
    let existing = sqlx::query("SELECT id, embedding, sample_count FROM speakers WHERE embedding_model = ? AND name = ? COLLATE NOCASE ORDER BY created_at LIMIT 1")
        .bind(model)
        .bind(name)
        .fetch_optional(&mut **tx)
        .await?;
    if let Some(r) = existing {
        let id: String = r.get("id");
        let merged = merge_embedding(&blob_to_embedding(r.get::<Vec<u8>, _>("embedding").as_slice()), r.get("sample_count"), embedding);
        sqlx::query("UPDATE speakers SET name = ?, embedding = ?, sample_count = sample_count + 1, updated_at = ? WHERE id = ?")
            .bind(name)
            .bind(embedding_to_blob(&merged))
            .bind(now)
            .bind(&id)
            .execute(&mut **tx)
            .await?;
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO speakers (id, name, embedding, embedding_model, sample_count, created_at, updated_at) VALUES (?, ?, ?, ?, 1, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(embedding_to_blob(&normalised(embedding.to_vec())))
        .bind(model)
        .bind(now)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    Ok(id)
}

/// Accepts the suggested name for a speaker: names it and adds this meeting's sample to the saved voice.
pub async fn confirm_suggestion(pool: &SqlitePool, meeting_id: &str, speaker_id: &str) -> Result<String, String> {
    let name: Option<String> = sqlx::query_scalar(
        "SELECT s.name FROM meeting_speakers ms JOIN speakers s ON s.id = ms.suggested_speaker_id WHERE ms.meeting_id = ? AND ms.speaker_id = ?",
    )
    .bind(meeting_id)
    .bind(speaker_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let name = name.ok_or_else(|| "There is no suggestion for this speaker any more".to_string())?;
    rename_speaker(pool, meeting_id, speaker_id, &name, true).await?;
    Ok(name)
}

/// Rejects a suggestion. It comes back only if diarization runs again.
pub async fn dismiss_suggestion(pool: &SqlitePool, meeting_id: &str, speaker_id: &str) -> Result<(), String> {
    sqlx::query("UPDATE meeting_speakers SET suggested_speaker_id = NULL, suggestion_score = NULL, updated_at = ? WHERE meeting_id = ? AND speaker_id = ?")
        .bind(Utc::now().to_rfc3339())
        .bind(meeting_id)
        .bind(speaker_id)
        .execute(pool)
        .await
        .map_err(db)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedVoiceInfo {
    pub id: String,
    pub name: String,
    pub embedding_model: String,
    pub sample_count: i64,
    pub meeting_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Saved voices for the settings page (FR-7.4). Embeddings are not returned.
pub async fn list_voices(pool: &SqlitePool) -> sqlx::Result<Vec<SavedVoiceInfo>> {
    let rows = sqlx::query(
        "SELECT s.id, s.name, s.embedding_model, s.sample_count, s.created_at, s.updated_at,
                (SELECT COUNT(DISTINCT meeting_id) FROM meeting_speakers ms WHERE ms.saved_speaker_id = s.id) AS meeting_count
         FROM speakers s ORDER BY s.name COLLATE NOCASE, s.created_at",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| SavedVoiceInfo {
            id: r.get("id"),
            name: r.get("name"),
            embedding_model: r.get("embedding_model"),
            sample_count: r.get("sample_count"),
            meeting_count: r.get("meeting_count"),
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
        })
        .collect())
}

/// Renames a saved voice. Meetings keep the names already shown in them.
pub async fn rename_voice(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    let name = clean_name(name)?.ok_or_else(|| "Enter a name".to_string())?;
    let r = sqlx::query("UPDATE speakers SET name = ?, updated_at = ? WHERE id = ?")
        .bind(&name)
        .bind(Utc::now().to_rfc3339())
        .bind(id)
        .execute(pool)
        .await
        .map_err(db)?;
    if r.rows_affected() == 0 {
        return Err("That saved voice no longer exists".into());
    }
    Ok(())
}

/// Deletes a saved voice and every link to it. Names already shown in meetings stay.
pub async fn delete_voice(pool: &SqlitePool, id: &str) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE meeting_speakers SET saved_speaker_id = NULL WHERE saved_speaker_id = ?").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE meeting_speakers SET suggested_speaker_id = NULL, suggestion_score = NULL WHERE suggested_speaker_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM speakers WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await
}

fn db(e: sqlx::Error) -> String {
    log::error!("speaker database error: {}", e);
    "Could not update speakers. Please try again.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diarization::store::tests::{add_segment, pool_with_meeting};
    use crate::diarization::store::{meeting_speakers, save_result, NewSpeaker};

    fn unit(angle_deg: f32) -> Vec<f32> {
        let a = angle_deg.to_radians();
        vec![a.cos(), a.sin(), 0.0]
    }

    #[test]
    fn threshold_boundary() {
        // cos(41.4°) ≈ 0.750, cos(42°) ≈ 0.743.
        let saved = vec![unit(0.0)];
        assert!(assign(&[unit(41.0)], &saved, MATCH_THRESHOLD)[0].is_some());
        assert!(assign(&[unit(42.0)], &saved, MATCH_THRESHOLD)[0].is_none());
        assert!(assign(&[unit(0.0)], &[vec![1.0, 0.0]], MATCH_THRESHOLD)[0].is_none(), "dimension mismatch never matches");
    }

    #[test]
    fn assignment_is_one_to_one_by_best_score() {
        let saved = vec![unit(0.0), unit(90.0)];
        // Both are close to voice 0, the second is closer; the first must not take it.
        let out = assign(&[unit(20.0), unit(5.0), unit(85.0)], &saved, MATCH_THRESHOLD);
        assert_eq!(out[1].map(|m| m.0), Some(0));
        assert_eq!(out[0], None);
        assert_eq!(out[2].map(|m| m.0), Some(1));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Priya   R ").unwrap().as_deref(), Some("Priya R"));
        assert_eq!(clean_name("   ").unwrap(), None);
        assert!(clean_name(&"x".repeat(81)).is_err());
        assert_eq!(clean_name("பிரியா").unwrap().as_deref(), Some("பிரியா"));
    }

    #[test]
    fn merged_embedding_moves_toward_new_sample() {
        let m = merge_embedding(&unit(0.0), 1, &unit(90.0));
        assert!((similarity(&m, &unit(45.0)) - 1.0).abs() < 1e-5);
        let m = merge_embedding(&unit(0.0), 3, &unit(90.0));
        assert!(similarity(&m, &unit(0.0)) > similarity(&m, &unit(90.0)));
    }

    async fn diarize(pool: &SqlitePool, meeting: &str, voices: &[Vec<f32>]) {
        for (i, _) in voices.iter().enumerate() {
            add_segment(pool, meeting, &format!("{meeting}-{i}"), i as f64, i as f64 + 1.0, Some("system")).await;
        }
        let speakers: Vec<_> = voices.iter().map(|v| NewSpeaker { embedding: v.clone(), speech_seconds: 10.0 }).collect();
        let labels: Vec<_> = (0..voices.len()).map(|i| (format!("{meeting}-{i}"), Some(i))).collect();
        save_result(pool, meeting, "model-a", &speakers, &labels).await.unwrap();
        suggest_for_meeting(pool, meeting).await.unwrap();
    }

    async fn add_meeting(pool: &SqlitePool, id: &str) {
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES (?, 't', 'x', 'x')").bind(id).execute(pool).await.unwrap();
    }

    /// Phase 4 acceptance: a colleague renamed in meeting 1 is suggested in meeting 2.
    #[tokio::test]
    async fn renamed_speaker_is_suggested_in_a_later_meeting() {
        let pool = pool_with_meeting("m1").await;
        diarize(&pool, "m1", &[unit(0.0), unit(90.0)]).await;
        let id = rename_speaker(&pool, "m1", "S2", " Priya ", true).await.unwrap().expect("voice saved");
        let list = meeting_speakers(&pool, "m1").await.unwrap();
        assert_eq!(list[1].label, "Priya");
        assert_eq!(list[1].saved_speaker_id.as_deref(), Some(id.as_str()));

        add_meeting(&pool, "m2").await;
        // Same person slightly different (cos 20° = 0.94), plus a stranger.
        diarize(&pool, "m2", &[unit(-60.0), unit(70.0)]).await;
        let list = meeting_speakers(&pool, "m2").await.unwrap();
        assert_eq!(list[0].suggested_name, None);
        assert_eq!(list[1].suggested_name.as_deref(), Some("Priya"));
        assert!((list[1].suggestion_score.unwrap() - 0.9397).abs() < 1e-3);
        assert_eq!(list[1].label, "Speaker 2", "a suggestion is not applied until confirmed");

        assert_eq!(confirm_suggestion(&pool, "m2", "S2").await.unwrap(), "Priya");
        let list = meeting_speakers(&pool, "m2").await.unwrap();
        assert_eq!(list[1].label, "Priya");
        assert_eq!(list[1].suggested_name, None);
        let voices = list_voices(&pool).await.unwrap();
        assert_eq!(voices.len(), 1);
        assert_eq!((voices[0].sample_count, voices[0].meeting_count), (2, 2));

        // A different embedding model is never compared.
        add_meeting(&pool, "m3").await;
        add_segment(&pool, "m3", "x", 0.0, 1.0, Some("system")).await;
        save_result(&pool, "m3", "model-b", &[NewSpeaker { embedding: unit(70.0), speech_seconds: 5.0 }], &[("x".into(), Some(0))]).await.unwrap();
        assert_eq!(suggest_for_meeting(&pool, "m3").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn rename_without_remember_and_reset() {
        let pool = pool_with_meeting("m").await;
        diarize(&pool, "m", &[unit(0.0)]).await;
        assert_eq!(rename_speaker(&pool, "m", "S1", "Guest", false).await.unwrap(), None);
        assert!(list_voices(&pool).await.unwrap().is_empty());
        assert_eq!(meeting_speakers(&pool, "m").await.unwrap()[0].label, "Guest");
        rename_speaker(&pool, "m", "S1", "  ", false).await.unwrap();
        assert_eq!(meeting_speakers(&pool, "m").await.unwrap()[0].label, "Speaker 1");
        assert!(rename_speaker(&pool, "m", "S9", "x", true).await.is_err());
    }

    #[tokio::test]
    async fn same_name_folds_into_one_voice_and_delete_unlinks() {
        let pool = pool_with_meeting("m1").await;
        diarize(&pool, "m1", &[unit(0.0)]).await;
        let a = rename_speaker(&pool, "m1", "S1", "Arun", true).await.unwrap().unwrap();
        add_meeting(&pool, "m2").await;
        diarize(&pool, "m2", &[unit(60.0)]).await; // below threshold: no suggestion
        assert_eq!(meeting_speakers(&pool, "m2").await.unwrap()[0].suggested_name, None);
        let b = rename_speaker(&pool, "m2", "S1", "arun", true).await.unwrap().unwrap();
        assert_eq!(a, b);
        assert_eq!(list_voices(&pool).await.unwrap()[0].name, "arun");

        rename_voice(&pool, &a, "Arun K").await.unwrap();
        delete_voice(&pool, &a).await.unwrap();
        assert!(list_voices(&pool).await.unwrap().is_empty());
        let s = &meeting_speakers(&pool, "m1").await.unwrap()[0];
        assert_eq!((s.label.as_str(), s.saved_speaker_id.as_deref()), ("Arun", None));
    }

    #[tokio::test]
    async fn rediarization_keeps_names_of_matching_voices() {
        let pool = pool_with_meeting("m").await;
        diarize(&pool, "m", &[unit(0.0), unit(90.0)]).await;
        rename_speaker(&pool, "m", "S2", "Meena", false).await.unwrap();
        // Re-run finds the speakers in the other order.
        let speakers = [NewSpeaker { embedding: unit(88.0), speech_seconds: 5.0 }, NewSpeaker { embedding: unit(3.0), speech_seconds: 5.0 }];
        save_result(&pool, "m", "model-a", &speakers, &[("m-0".into(), Some(1)), ("m-1".into(), Some(0))]).await.unwrap();
        let labels: Vec<_> = meeting_speakers(&pool, "m").await.unwrap().into_iter().map(|s| s.label).collect();
        assert_eq!(labels, vec!["Meena", "Speaker 2"]);
    }

    #[tokio::test]
    async fn you_can_be_renamed_but_has_no_voice() {
        let pool = pool_with_meeting("m").await;
        add_segment(&pool, "m", "a", 0.0, 1.0, Some("mic")).await;
        save_result(&pool, "m", "model-a", &[], &[]).await.unwrap();
        assert_eq!(rename_speaker(&pool, "m", "you", "Karthik", true).await.unwrap(), None);
        assert_eq!(meeting_speakers(&pool, "m").await.unwrap()[0].label, "Karthik");
    }
}
