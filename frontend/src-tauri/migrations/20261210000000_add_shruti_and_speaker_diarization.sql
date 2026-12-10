-- Shruti engine and speaker diarization (docs/PRD.md FR-2.2, FR-4, FR-5, FR-7, FR-8.3).
-- Additive only: no existing column is renamed, retyped or dropped.

-- Per-segment provenance and speaker.
ALTER TABLE transcripts ADD COLUMN channel TEXT;     -- 'mic' | 'system' | NULL (mixed audio, upstream behaviour)
ALTER TABLE transcripts ADD COLUMN speaker_id TEXT;  -- meeting-local id: 'you', 'S1', 'S2', ... (names in meeting_speakers)
ALTER TABLE transcripts ADD COLUMN engine TEXT;      -- 'whisper' | 'parakeet' | 'shruti'
ALTER TABLE transcripts ADD COLUMN language TEXT;    -- language the engine decoded in, e.g. 'ta', 'en'
ALTER TABLE transcripts ADD COLUMN raw_text TEXT;    -- engine output before post-processing; NULL = same as transcript
ALTER TABLE transcripts ADD COLUMN words_json TEXT;  -- word timestamps, when an engine provides them

CREATE INDEX IF NOT EXISTS idx_transcripts_meeting_speaker ON transcripts(meeting_id, speaker_id);

-- Saved voices, matched across meetings (FR-7.2, FR-7.3).
CREATE TABLE IF NOT EXISTS speakers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    embedding BLOB NOT NULL,          -- little-endian f32, L2-normalised
    embedding_model TEXT NOT NULL,    -- embeddings from different models are never compared
    sample_count INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Speakers of one meeting and the names shown for them (FR-7.1).
CREATE TABLE IF NOT EXISTS meeting_speakers (
    meeting_id TEXT NOT NULL,
    speaker_id TEXT NOT NULL,
    default_label TEXT NOT NULL,      -- 'You', 'Speaker 1', ...
    display_name TEXT,                -- set by rename or confirmed suggestion; NULL shows default_label
    embedding BLOB,
    embedding_model TEXT,
    speech_seconds REAL,
    saved_speaker_id TEXT,            -- speakers.id once named or confirmed
    suggested_speaker_id TEXT,        -- best saved voice above the threshold, awaiting confirmation
    suggestion_score REAL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (meeting_id, speaker_id),
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE,
    FOREIGN KEY (saved_speaker_id) REFERENCES speakers(id) ON DELETE SET NULL,
    FOREIGN KEY (suggested_speaker_id) REFERENCES speakers(id) ON DELETE SET NULL
);

-- Post-meeting diarization status per meeting (FR-5.5).
CREATE TABLE IF NOT EXISTS diarization_runs (
    meeting_id TEXT PRIMARY KEY,
    status TEXT NOT NULL,             -- 'running' | 'completed' | 'failed' | 'cancelled'
    diarizer TEXT,
    num_speakers_hint INTEGER,
    speakers_found INTEGER,
    error TEXT,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);
