//! Speaker separation for this fork (FR-4 to FR-7). Kept apart from upstream modules so upstream
//! merges stay simple.
//!
//! Pipeline (post-meeting, offline): `system_audio.wav` → [`Diarizer`] → speaker turns + one
//! embedding per speaker → [`alignment::align`] labels the system-channel transcript segments.

pub mod alignment;
pub mod clustering;
pub mod commands;
pub mod echo_guard;
pub mod fbank;
pub mod models;
pub mod ort_diarizer;
pub mod service;
pub mod store;
pub mod voices;

use anyhow::Result;

/// One stretch of speech by one speaker, in seconds from the start of the audio (FR-5.3).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct SpeakerTurn {
    pub start: f64,
    pub end: f64,
    /// Index into [`DiarizationOutput::speakers`], numbered by first appearance.
    pub speaker: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeakerProfile {
    /// L2-normalised voice embedding (centroid of the speaker's segments).
    pub embedding: Vec<f32>,
    /// Seconds of speech attributed to the speaker.
    pub speech_seconds: f64,
}

#[derive(Debug, Clone, Default)]
pub struct DiarizationOutput {
    pub turns: Vec<SpeakerTurn>,
    pub speakers: Vec<SpeakerProfile>,
}

#[derive(Debug, Clone, Default)]
pub struct DiarizeOptions {
    /// FR-5.4 speaker-count hint; `None` detects the number of speakers.
    pub num_speakers: Option<usize>,
}

/// Progress and cancellation hooks for a long-running diarization.
pub trait Progress: Sync {
    /// `fraction` in 0..=1.
    fn report(&self, fraction: f32);
    fn is_cancelled(&self) -> bool;
}

/// No-op progress, for tests and tools.
pub struct NoProgress;

impl Progress for NoProgress {
    fn report(&self, _fraction: f32) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[derive(Debug, thiserror::Error)]
#[error("diarization cancelled")]
pub struct Cancelled;

/// A speaker-diarization backend (FR-5.2). Input: 16 kHz mono samples in [-1, 1].
pub trait Diarizer: Send {
    fn name(&self) -> &'static str;
    /// Identifies the embedding space, so saved voices are only compared within one model (FR-7).
    fn embedding_model(&self) -> &'static str;
    fn diarize(&mut self, audio: &[f32], options: &DiarizeOptions, progress: &dyn Progress) -> Result<DiarizationOutput>;
}
