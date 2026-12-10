# Architecture notes (Phase 0)

Findings from reading upstream Meetily (`Zackriya-Solutions/meeting-minutes`, `main` at
`2166bc6`, app version 0.5.0) and from inspecting the Shruti and diarization models.
Paths are relative to `frontend/src-tauri/` unless they start with `frontend/src/`.

## 1. Audio capture to transcription

| Step | Where | What happens |
| --- | --- | --- |
| Capture | `src/audio/capture/*`, `src/audio/stream.rs` | One cpal/Core Audio/PulseAudio stream per role (`DeviceType::Microphone`, `DeviceType::System`). |
| Per-device processing | `src/audio/pipeline.rs` `AudioCapture::process_audio_data_with_timestamp` | Downmix to mono, resample to 48 kHz, mic only: RNNoise, high-pass, EBU R128 normalisation. Sends an `AudioChunk { data, sample_rate, timestamp, chunk_id, device_type }`. |
| Alignment ring | `pipeline.rs` `AudioMixerRingBuffer` | Buffers both roles and emits aligned 50 ms windows `(mic, system)`; Linux uses sample positions (`add_samples_at`/`extract_aligned`). |
| **Mixing** | `pipeline.rs` `AudioPipeline::emit_mixed_window` | `ProfessionalAudioMixer::mix_window` sums mic + system with soft clipping. |
| VAD | `pipeline.rs` → `src/audio/vad.rs` `ContinuousVadProcessor` | **One** Silero VAD over the **mixed** signal (500 ms redemption live, 2000 ms batch). Emits 16 kHz `SpeechSegment`s. |
| To the engine | `pipeline.rs` | Each speech segment becomes an `AudioChunk` tagged `DeviceType::Microphone` regardless of who spoke, sent on `transcription_sender`. |
| Recording | `pipeline.rs` → `src/audio/recording_saver.rs` → `src/audio/incremental_saver.rs` | The same mixed window goes to the recording saver, which writes 30 s checkpoints and merges them into `audio.mp4` in the meeting folder. |

**Answer to the Phase 0 question:** mic and system audio are separate streams up to the 50 ms
window in `emit_mixed_window`, and are **mixed before VAD and transcription**. Phase 2 must
split there: run one VAD per role on the aligned windows, tag each chunk with its role, and
keep sending the mixed window to the recording saver so `audio.mp4` is unchanged.
No system-only audio file exists today; diarization needs one, so Phase 2 also writes
`system_audio.wav` next to `audio.mp4`.

## 2. Transcription engine interface

* `src/audio/transcription/provider.rs`: `TranscriptionProvider` trait
  (`transcribe(audio_16k, language) -> TranscriptResult`, `is_model_loaded`, `get_current_model`,
  `provider_name`). Whisper and Parakeet have adapters (`whisper_provider.rs`, `parakeet_provider.rs`).
* `src/audio/transcription/engine.rs`: `TranscriptionEngine` enum with `Whisper`, `Parakeet`
  (direct, legacy) and `Provider(Arc<dyn TranscriptionProvider>)`, documented as "preferred for
  new code". `validate_transcription_model_ready` and `get_or_init_transcription_engine` route on
  the saved provider string (`"localWhisper"`, `"parakeet"`).
* `src/audio/transcription/worker.rs`: `start_transcription_task` pulls chunks, calls the engine and
  emits `transcript-update` with `TranscriptUpdate` (text, timestamps, `source: "Audio"`).
  There is no channel, engine or language on the update.
* Batch paths do not use the trait: `src/audio/retranscription.rs` and `src/audio/import.rs`
  branch on `use_parakeet` and call the engines directly; `src/audio/common.rs`
  `unload_engine_after_batch` frees them.

**Decision:** Shruti is a `TranscriptionProvider` (FR-1.1), routed through
`TranscriptionEngine::Provider`. The batch paths get one extra branch each that calls the same
provider, so there is a single Shruti code path.

## 3. Model management

* Whisper: `src/whisper_engine/` (ggml files). Parakeet: `src/parakeet_engine/parakeet_engine.rs`
  holds a static spec list, downloads with HTTP Range resume, exact-size checks, cancellation via
  `CancellationToken`, and emits `parakeet-model-download-progress` / `-complete` / `-error`.
* Models live in `<app data>/models/<engine>/`, set once at startup by
  `set_models_directory(app)` in each engine's `commands.rs`.
* ONNX Runtime: `ort = 2.0.0-rc.10`, ORT 1.22. On Windows it is loaded dynamically from a DLL that
  `build/onnxruntime.rs` bundles; `crate::ensure_onnx_runtime_available()` must be called before a
  session is built. Parakeet's `model.rs` shows the session-builder pattern to reuse (FR-1.2).
* Silero VAD comes from `silero_rs` and already runs on ORT.

**Decision:** Shruti gets its own `src/shruti_engine/` with a JSON catalog (FR-1.4) instead of
Parakeet's hard-coded `ModelSpec` list, and verifies every file against the SHA-256 published in
Shruti-ONNX `MANIFEST.json` (FR-1.6). Diarization models use the same downloader.

## 4. Database

SQLite through `sqlx`, migrations in `migrations/`, applied by `src/database/manager.rs`.

* `transcripts(id, meeting_id, transcript, timestamp, summary, action_items, key_points,
  audio_start_time, audio_end_time, duration, speaker)`. `speaker` was added upstream
  (`20251110000001_add_speaker_field.sql`) but nothing writes it.
* Live transcripts are not written by Rust: the frontend buffers `transcript-update` events
  (`frontend/src/contexts/TranscriptContext.tsx`, IndexedDB for recovery) and saves them all on stop
  through `api_save_transcript` → `TranscriptsRepository::save_transcript`
  (`src/database/repositories/transcript.rs`). Re-transcription and import insert directly.
* Transcript reads: `api_get_meeting_transcripts` (paginated) feeds the meeting page and the
  summary payload (`frontend/src/hooks/meeting-details/useSummaryGeneration.ts`
  `buildSummaryTranscriptPayload`).

**Schema changes needed** (additive only, new migration files, no column renamed or dropped):
`transcripts.channel`, `speaker_id`, `engine`, `language`, `raw_text`, `words_json`;
`meeting_speakers` (per-meeting speaker label, display name, embedding, saved-voice link);
`speakers` (saved voices, FR-7.2); `diarization_runs` (status per meeting).
`start_ms`/`end_ms` of FR-2.2 map onto the existing `audio_start_time`/`audio_end_time` seconds
columns rather than duplicating them.

## 5. Transcript UI and summaries

* Engine choice: `frontend/src/components/TranscriptSettings.tsx` (provider select) plus
  `WhisperModelManager.tsx` / `ParakeetModelManager.tsx` (download, select, delete) and
  `frontend/src/hooks/useTranscriptionModels.ts`. Selection is stored with `api_save_transcript_config`.
* Transcript display: `frontend/src/components/VirtualizedTranscriptView.tsx` and `TranscriptView.tsx`.
* Summary: the frontend builds `"[MM:SS] text"` lines and calls `api_process_transcript`; prompts are
  in `src/summary/processor.rs` and the templates in `templates/*.json`.

## 6. Shruti ONNX (from `udgamlabs/Shruti-ONNX`)

* One folder per language: `ta/onnx/` (4-bit, 32 MB download, ~1 GB RAM once ORT expands the
  weights), `ta/onnx-int8/` (53 MB, ~120 MB RAM), `ta/sherpa-onnx/` (Moonshine layout).
  `MANIFEST.json` lists size and SHA-256 of every file. Licence Apache-2.0 with a `NOTICE` file.
* Three graphs (inspected with ORT 1.22):
  * `frontend.onnx`: `audio [1, samples] f32` → `features [1, frames, 80]`.
  * `encoder.onnx`: `features`, `frames [1] i64` (= samples / hop 160) → `cross [1, enc_frames, 7168]`.
  * `decoder.onnx`: `tokens [batch, new] i64`, `cross`, `pos [1] i64`, then state tensors
    `hist [batch,2] i64`, `tap0..7 [batch,2,608]`, `k0..7 [batch,2,past,48]`, `v0..7 [batch,2,past,64]`,
    `ev0..1 [batch,9,512]`; outputs `logits [batch,1,9614]` and `new_<state>` for each state.
* `shruti.json`: `config` (`text`=9606 first non-text id, `languages` tag order, `bos`=2, `eos`=1,
  `hop`=160, `max_tokens`=320) and `vocab` (SentencePiece pieces, `<0xNN>` byte pieces).
* Decoding (reference `shruti_onnx` 0.2.0, ~200 lines of Python): language tag chosen by comparing
  the logits of the two language tags after `<s>`, or forced; 5-beam search with length-normalised
  scores; logits from `text` upward masked; audio longer than 30 s split into equal windows.
* **Open questions answered:** no word timestamps (decoder emits text tokens only), so FR-6.2 keeps
  the majority speaker; language detection is built in (enables FR-3.2); no keyword/hotword input
  (FR-1.7 keywords are stored and passed to the summary prompt instead).
* sherpa-onnx can load `sherpa-onnx/` as a Moonshine model, but that build always auto-detects the
  language (cannot force English) and `sherpa-rs` would bring a second copy of ONNX Runtime next to
  `ort`. The direct `ort` port reuses the runtime Meetily already ships, so FR-1.3 is not taken.
* Model card caveat: on Linux x86 without VNNI, `onnx-int8/` was less accurate than `onnx/`.

## 7. Diarization measurements

Synthetic meetings built from FLEURS Tamil clips with known speakers (4-vCPU Xeon 2.1 GHz, no GPU):

| Diarizer | 10-min, 3 speakers: confusion | speakers found | time for 10 min |
| --- | --- | --- | --- |
| speakrs 0.8.1, `cpu` feature | 0.35 % | 3 / 3 | 337 s (1.8× realtime) |
| ORT pipeline: pyannote segmentation-3.0 + 3D-Speaker CAM++, 2.5 s step | 0.23 % | 3 / 3 | 20 s (Python prototype) |

(Missed speech was ~25 % for both because the reference turns include the silences inside each
clip; 18 % of reference frames are near-silent. Confusion is the comparable number.)

speakrs cannot meet the "60 minutes in under 3 minutes on CPU" requirement on this class of
machine. **Decision:** the default `Diarizer` is an ORT implementation of the
segmentation → embedding → clustering pipeline (the sherpa-onnx recipe) on the `ort` runtime;
speakrs (Apache-2.0) is **not** shipped: it adds a second inference stack and is too slow on CPU.
The `Diarizer` trait leaves room to add it later for machines with CoreML/CUDA. Nothing needs Python.

Model licences: pyannote segmentation-3.0 (MIT, CNRS); 3D-Speaker CAM++ VoxCeleb (Apache-2.0).
The speakrs models (pyannote community-1) are CC-BY-4.0 and would need credit if speakrs is ever added.

Embedding similarity on FLEURS clips: same speaker 0.68–0.91 cosine, different speakers ≤ 0.59,
which supports the 0.75 starting threshold of FR-7.3.

## Channel split as built (Phase 2)

* `separate_channels` (recording preference, default on) takes effect only when both a microphone and a
  system device are recorded. Mic-only or system-only recordings use the upstream mixed path, so an
  in-room meeting on one laptop mic is not mislabelled "You" and can still be diarized.
* The ring buffer, mixer and `audio.mp4` are unchanged. `ChannelVad` runs one Silero VAD per role on the
  same aligned windows, so both channels share the recording timeline.
* Ordering: a mic segment is held until the system VAD has run 700 ms past its end and no open system
  speech could overlap it (bounded at 15 s). With the single transcription worker this means a system
  segment is transcribed before any mic copy of it, and the live echo guard only has to check mic against
  recent system text. Verified with real Silero VAD on FLEURS speech plus -20 dB bleed
  (`channel_split::tests::real_speech_is_split_by_role_on_one_timeline`).
* Echo guard (FR-4.3): overlap within 1 s, then character similarity >= 0.75 or >= 80% of the mic's words
  in the system text; short acknowledgements need an exact match. Applied live in the worker and again over
  the whole meeting in `save_transcript` (only for segments that carry a channel).
* `system_audio.wav`: system channel only, 16 kHz mono PCM16, 48→16 kHz windowed-sinc decimator (aligned to
  the input timeline), header rewritten every second so a crash leaves a valid file. Written only when audio
  saving is on. Input for Phase 3 diarization.
* Re-transcription and import read the mixed file, so they stay on the upstream path (no channels).

## Diarization as built (Phase 3)

* Module `src/diarization/`: `fbank` (Kaldi-compatible 80-bin fbank, checked against kaldi-native-fbank),
  `ort_diarizer` (segmentation 10 s windows / 2.5 s step, CAM++ embedding per local speaker, frame-level
  reconstruction), `clustering` (average-linkage cosine, NN-chain; cut at distance 0.6 or at the speaker
  count the user gives; checked against scipy), `alignment` (transcript segment -> speaker by overlap, nearest
  turn within 1 s, "shared" when the runner-up covers >= 30 %), `store`, `service` (one job at a time,
  progress/complete/error events, cancellable), `commands`.
* Models (`<app models>/diarization/`): downloaded only from Settings, pinned to Hugging Face revisions with
  size and SHA-256 checks (see `models.rs`). Same files as measured above.
* Input audio: `system_audio.wav` when the meeting has system-channel segments (mic segments keep "You");
  otherwise the mixed recording, and every segment is diarized. Mic-only meetings therefore still get
  speakers.
* Runs automatically after a recording is saved and after re-transcription, when enabled in Settings and the
  models are present; otherwise it is skipped silently. Uses all cores (max 8), or one fewer while another
  recording is running.
* Storage: results go to the additive migration's `meeting_speakers` table plus `transcripts.speaker_id`;
  a `diarization_runs` row records status so an interrupted run shows as failed, not stuck.
* Measured (release build, 4 vCPU, 4 threads, synthetic FLEURS meetings): 10 min / 3 speakers 0.80 %
  confusion in 17 s; 10 min / 4 speakers 1.54 % in 19 s; 60 min / 4 speakers 2.03 % in 113 s
  (requirement: < 180 s). Not yet measured on real meeting recordings.
* Export (FR-10.5): Markdown or plain text through a native save dialog; copy uses the same formatter.
  With no speakers, copy output is byte-identical to upstream.

## Speaker naming and summaries as built (Phase 4)

* Rename (FR-7.1) sets `meeting_speakers.display_name`; segments keep their speaker id, so every segment
  of that speaker shows the new name. An empty name restores "Speaker N".
* "Remember this voice" (on by default, not offered for "You", which has no voice sample) stores the
  speaker's CAM++ embedding in `speakers`. Renaming another speaker to the same name (case-insensitive)
  folds the new sample into that voice as a running mean.
* Suggestions (FR-7.3) are computed after each diarization run: unnamed speakers vs saved voices of the
  same embedding model, cosine >= 0.75, one voice per speaker, best scores first. A suggestion is only
  shown (name with a tick and a cross); it is applied when confirmed.
* Re-running diarization (e.g. after re-transcription) keeps the names of speakers whose voice matches a
  named speaker of the previous run.
* Summaries (FR-9.1, FR-9.2): with speakers, the summary model receives `[MM:SS] Name: text` lines (one
  per speaker turn) and an instruction to name action-item owners ("Owner: unassigned" when unclear).
  Without speakers, the payload and prompts are byte-identical to upstream.
* After a rename or a confirmed suggestion, a meeting with a summary offers "Regenerate summary" (FR-9.3).
* Not verified: suggestion quality on real meetings (the 0.75 threshold comes from FLEURS clips) and
  owner extraction quality, which depends on the summary model.

## Linux audio check

* Recording on Linux captures both roles through PulseAudio (or PipeWire's PulseAudio service) in
  `audio/stream.rs`: the microphone from its source, system audio from the selected output's `.monitor`
  source, 48 kHz. This path is implemented upstream and is what recordings use.
* The message "System audio capture not yet implemented for this platform" came from an older helper
  (`capture/system.rs`, command `start_system_audio_capture_command`) that the UI never calls. It now uses
  the same PulseAudio monitor capture on Linux. It still reports "not implemented" on Windows, where recording
  captures system audio through `audio/stream.rs` instead.
* The audio-level meter (`simple_level_monitor.rs`) emits simulated levels on every platform; its "Test Mic"
  button is commented out in `DeviceSelection.tsx`, so users never see it. Left as upstream.
* Verified on a PulseAudio 16 test server with virtual devices (two null sinks with the same description, a
  remapped virtual microphone), speech playing on both:
  - the five `pulse_linux` tests that need a sound server (list, default sink among duplicates, closeout,
    capture) pass;
  - `capture::system::linux_tests::captures_the_default_output_monitor` passes;
  - `channel_split::linux_recording_tests` opens the app's real recording streams for a microphone and a system
    device and receives both roles separately at 48 kHz with sound. On these virtual devices the server delivers
    about 4 s of audio in 6 s; PulseAudio's own `parec` gets exactly the same amounts, so the shortfall is the
    test server's, not Meetily's.
  Setup used:
  `pactl load-module module-null-sink sink_name=meetily_test_a sink_properties=device.description=TestSpeakers`
  (and `meetily_test_b`, set as default), `module-null-sink sink_name=micfeed` +
  `module-remap-source source_name=virtual_mic master=micfeed.monitor`, then `paplay` into `micfeed` and
  `meetily_test_b`, and
  `LINUX_CAPTURE_TEST_MIC=virtual_mic LINUX_CAPTURE_TEST_SYSTEM=meetily_test_b cargo test -- --ignored`.
* Not verified: real hardware, PipeWire itself, Bluetooth headsets, and a full recording in the desktop app.
