# Implementation plan

Files each phase touches. New modules carry the work; existing files get thin hooks so upstream
Meetily merges stay small. FR IDs refer to `docs/PRD.md`. Paths under `frontend/src-tauri/`
unless they start with `frontend/src/`.

## Phase 1: Shruti engine (FR-1, FR-2, FR-10.1–10.2)

New:
* `src/shruti_engine/catalog.rs` + `shruti_models.json` (embedded default, overridable by
  `<models>/shruti/catalog.json`): languages, variants (`4bit` → `onnx/`, `int8` → `onnx-int8/`),
  pinned Hugging Face revision, file sizes and SHA-256 (FR-1.4, FR-1.6).
* `src/model_fetch/mod.rs` (shared with diarization): resumable, cancellable download with SHA-256 check;
  `shruti_engine/engine.rs` stores models in `<models>/shruti/<lang>/<variant>/` and emits
  `shruti-model-download-progress|complete|error`.
  Reused by diarization models.
* `src/shruti_engine/model.rs`: `ShrutiModel` — three `ort` sessions, `encode`, `step`,
  `transcribe(samples, ShrutiOptions) -> ShrutiOutput {text, language, tokens}`; greedy and 5-beam
  search, 30 s windows, loop cut option, detokeniser. Line-by-line port of `shruti_onnx` 0.2.0.
* `src/shruti_engine/engine.rs`: `ShrutiEngine` (load/unload/current model/discover/delete),
  `default_variant()` (int8 under 8 GB RAM, FR-1.5).
* `src/shruti_engine/commands.rs`: `shruti_*` Tauri commands mirroring `parakeet_*`.
* `src/audio/transcription/shruti_provider.rs`: `ShrutiProvider: TranscriptionProvider`.
* `frontend/src/components/ShrutiModelManager.tsx`, `frontend/src/lib/shruti.ts`.

Hooks:
* `src/audio/transcription/{mod.rs,engine.rs}`: `"shruti"` arm in validation and init.
* `src/audio/transcription/provider.rs`: `TranscriptResult.language`.
* `src/audio/transcription/worker.rs`: put `engine`, `language` on `TranscriptUpdate`.
* `src/audio/retranscription.rs`, `src/audio/import.rs`, `src/audio/common.rs`: Shruti branch.
* `src/lib.rs`: module, command registration, models directory.
* `frontend/src/components/TranscriptSettings.tsx`: engine option and manager.
* `migrations/20261210000000_speaker_diarization.sql` (all additive columns/tables up front).
* `src/database/models.rs`, `src/database/repositories/transcript.rs`, `src/api/api.rs`: persist
  `channel`, `engine`, `language`, `raw_text`.

Check: Rust output identical to the Python `shruti-onnx` reference on FLEURS Tamil clips
(`src/shruti_engine/tests` with `SHRUTI_TEST_MODEL_DIR`), plus the eval script WER comparison.

## Phase 2: Channel split (FR-4)

New:
* `src/audio/channel_split.rs`: `ChannelVad` (one `ContinuousVadProcessor` per role),
  `SystemTrackWriter` (48 kHz → 16 kHz decimator + crash-safe streaming WAV writer).
* `src/diarization/echo_guard.rs`: pure `is_echo(mic, system)` + `filter_echoes` (FR-4.3).

Hooks:
* `src/audio/pipeline.rs` `emit_mixed_window` / `flush_remaining_audio`: when split is enabled,
  feed `(mic, system)` to `ChannelVad` and tag chunks; the mixed window still goes to the saver.
* `src/audio/recording_saver.rs`: open/finalise `system_audio.wav` in the meeting folder.
* `src/audio/recording_preferences.rs`: `separate_channels` (default on); off = upstream behaviour.
* `src/audio/transcription/worker.rs`: `channel` + `speaker: "You"` for mic segments; echo guard
  over a short window of recent system segments.
* `frontend/src/types/index.ts`, `TranscriptContext.tsx`: carry the new fields to `api_save_transcript`.

## Phase 3: Diarization and alignment (FR-5, FR-6, FR-10.3–10.5)

New `src/diarization/`:
* `mod.rs` — `Diarizer` trait: `diarize(&[f32], &DiarizeOptions, &Progress) -> DiarizationOutput
  { turns: Vec<SpeakerTurn{start_ms,end_ms,speaker_id}>, speakers: Vec<SpeakerProfile{embedding}> }`.
* `fbank.rs` — Kaldi-compatible 80-bin log-mel filterbank (verified against `kaldi-native-fbank`).
* `ort_diarizer.rs` — pyannote segmentation-3.0 + CAM++ embeddings + agglomerative clustering.
  (speakrs was measured and not shipped; see ARCHITECTURE_NOTES §7.)
* `clustering.rs` — average-linkage cosine clustering, speaker-count hint, tiny-cluster merge (FR-5.4).
* `alignment.rs` — pure `align(segments, turns) -> labelled segments` + paragraph merge (FR-6).
* `models.rs` — diarization model catalog on the shared downloader.
* `service.rs` — post-meeting job: load `system_audio.wav`, run, align, write DB, progress
  `diarization-progress`, cancel, failure leaves the transcript untouched (NFR reliability).
* `commands.rs` — `diarization_start|cancel|status`, model download commands.

Frontend: speaker chips with colours and filter in `VirtualizedTranscriptView.tsx`/`TranscriptView.tsx`;
"Identify speakers after meeting" toggle and speaker-count hint; export with names and timestamps.

## Phase 4: Speaker naming, memory, summaries (FR-7, FR-9)

* `src/diarization/voices.rs`: one-to-one cosine matching at 0.75 within one embedding model (pure,
  tested), rename / confirm / dismiss, saved-voice list, rename and delete; names carry over when a
  meeting is diarized again.
* Commands `speaker_rename`, `speaker_confirm_suggestion`, `speaker_dismiss_suggestion`,
  `saved_voices_list`, `saved_voice_rename`, `saved_voice_delete`.
* `frontend/src/hooks/meeting-details/useSummaryGeneration.ts`: `[MM:SS] Name: text` lines when the meeting
  has speakers; `src/summary/processor.rs`: owner instruction for action items, only for labelled
  transcripts (`api_process_transcript` gains optional `speakerLabelled`); "Regenerate summary" offered
  after a rename.
* Settings: saved voices under "Identify Speakers After Meeting".

## Meeting bot (FR-11)

* `bot/`: local bot service for Google Meet and Teams (FR-11.1-11.4, 11.7, 11.8), see docs/MEETING_BOT.md.
* `src/meeting_bot/` and the Meeting Bot page: schedule, list, stop bots; import finished recordings and
  identify speakers (FR-11.5, FR-11.6).

## Phase 5: Polish (FR-3, FR-8)

* `src/postprocess/`: English punctuation/casing model hook and spoken-number → digit conversion,
  stored in `transcripts.transcript` while `raw_text` keeps Shruti's output.
* Auto routing (FR-3), off by default.

## Evaluation

`scripts/eval.py` scores what the app produced: it reads meetings from the app's SQLite database and
compares them with reference transcripts and RTTM files listed in a manifest. It reports WER/CER, DER
(0.25 s collar, optimal mapping), speaker-attributed word accuracy and the diarization real-time factor,
and writes a Markdown table plus JSON. `--self-test` checks the metrics. Peak RAM is not recorded by the
app and must be measured with an OS tool. The real-meeting test set from the PRD does not exist yet.
