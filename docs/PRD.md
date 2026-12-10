# PRD: Meetily fork with Shruti STT and speaker diarization

Dec 10, 2026 · @Mukilan

## Overview

We will fork Meetily Community Edition (MIT, Tauri + Rust + Next.js) and add two things: Shruti as a local speech-to-text engine for Tamil, English and Tamil-English code-mixed speech, and offline speaker diarization so transcripts say who spoke. Everything stays on the user's machine.

**Problem.** Meetily's built-in engines (Whisper, Parakeet) are weak on Indian code-mixed speech, and speaker labels exist only in the paid PRO edition. Our own tests show Shruti performs well on Tamil and English meeting audio.

**Goals**

1. Shruti selectable as a transcription engine, live and after the meeting, fully offline.
2. Every transcript segment labelled with a speaker ("You", "Speaker 1", or a name the user sets).
3. Summaries that use speaker names, so action items say who owns them.
4. Existing Whisper and Parakeet paths keep working unchanged.

**Non-goals (this version)**

- Cloud transcription or any network call during transcription.
- Live speaker labels during the meeting (labels arrive after the meeting ends).
- Languages beyond Tamil and English, though the design should allow adding other Shruti language models later.
- Rebuilding Meetily's audio capture, UI shell or summary providers.

## Users and user stories

Primary users are Indian teams who hold meetings in Tamil, English or both, and cannot or will not send meeting audio to a cloud service.

| ID | As a… | I want… | So that… |
| --- | --- | --- | --- |
| US-1 | meeting host | to pick "Shruti (Tamil + English)" as my engine | Tamil and mixed speech is transcribed accurately |
| US-2 | meeting host | a live transcript while the meeting runs | I can follow along and catch errors early |
| US-3 | meeting host | each line labelled with who spoke after the meeting | I can read the transcript like minutes |
| US-4 | meeting host | my own lines labelled "You" automatically | I never have to tag myself |
| US-5 | meeting host | to rename "Speaker 2" to "Priya" once | the whole transcript and summary update |
| US-6 | regular user | colleagues recognised by voice in later meetings | I don't rename the same people every time |
| US-7 | meeting host | action items that name an owner | follow-up is clear |
| US-8 | any user | everything to work with Wi-Fi off | I trust that audio never leaves my laptop |

## Architecture

The fork keeps Meetily's capture, storage, UI and summary providers, and adds Shruti, a channel split, diarization and alignment as new modules.

```
LIVE PATH (during the meeting)
  mic capture ──► mic VAD ──► engine (Whisper | Parakeet | Shruti) ──► segment {channel: mic,    speaker: "You"}
  system capture ─► sys VAD ──► engine ─────────────────────────────► segment {channel: system, speaker: none yet}
        │                                                   echo guard drops mic copies of system speech
        └──► system_audio.wav (16 kHz, meeting folder)      mixed mic+system ──► audio.mp4 (unchanged)

POST-MEETING PATH (after recording stops and the meeting is saved)
  system_audio.wav ──► Diarizer (turns + one embedding per speaker)
                   ──► alignment (pure function) ──► speaker on every system segment
                   ──► voice memory (cosine match to saved voices) ──► suggested names
```

Mic and system audio are transcribed separately in real time. When recording stops, only the system audio goes through the diarizer; alignment then puts a speaker on every remote segment, and the user's own lines are already labelled "You".

Current Meetily pipeline, for reference: audio capture → Whisper or Parakeet → transcript in the local database → summary via Ollama, Claude, Groq, OpenRouter or a custom endpoint.

## Functional requirements

Each requirement has an ID so Claude Code tasks and commits can reference it.

### FR-1 Shruti transcription engine

- FR-1.1 Add `Shruti` as a third engine next to Whisper and Parakeet, behind the same engine trait or interface Meetily already uses. Do not fork the transcription pipeline.
- FR-1.2 Load the Shruti ONNX model from [udgamlabs/Shruti-ONNX](https://huggingface.co/udgamlabs/Shruti-ONNX) through ONNX Runtime in Rust (the `ort` crate). First check whether Meetily's Parakeet code already wraps ONNX Runtime and reuse it.
- FR-1.3 Alternative runtime: the Shruti-ONNX card mentions sherpa-onnx, so check whether `sherpa-rs` can run Shruti directly. If yes, prefer it, since the same crate also does diarization (FR-5).
- FR-1.4 One model per language. Ship Tamil first; the model list must be a config, not hard-coded, so other Shruti languages can be added.
- FR-1.5 Support both fp32 and int8 variants; default to int8 on machines with under 8 GB RAM.
- FR-1.6 Download models on first use through Meetily's existing model manager, with progress and a checksum check.
- FR-1.7 Expose a keywords list (names, product terms) per meeting or workspace and pass it to Shruti if the runtime supports it.

### FR-2 Segmentation and timestamps

- FR-2.1 Cut audio into speech segments with Silero VAD before sending to Shruti. Target 2–15 s segments, split at pauses.
- FR-2.2 Every transcript segment stores `start_ms`, `end_ms`, `channel` (mic or system), `text`, `engine`, `language`.
- FR-2.3 If Shruti returns word timestamps, store them too; diarization alignment uses them when present.

### FR-3 Engine routing (optional, phase 4)

- FR-3.1 Setting: "Auto (Shruti for Tamil, Parakeet/Whisper for English)". Default off until tested.
- FR-3.2 Route per segment using Shruti's own language detection; fall back to Shruti if detection is unsure.

### FR-4 Mic and system channel split

- FR-4.1 Keep mic audio and system audio as separate streams end to end (check how Meetily mixes them today and stop mixing before transcription).
- FR-4.2 All mic segments get speaker `You` (renameable). Mic segments are never sent to diarization.
- FR-4.3 Echo guard: if a mic segment overlaps a system segment with near-identical text (speaker bleed), drop the mic copy.

### FR-5 Speaker diarization (post-meeting)

- FR-5.1 When recording stops, run diarization on the full system-audio recording.
- FR-5.2 Primary library: [speakrs](https://github.com/avencera/speakrs) (pyannote community-1 pipeline in Rust, no Python). Fallback: `sherpa-rs` with pyannote segmentation 3.0 + a speaker-embedding model. Hide both behind a `Diarizer` trait.
- FR-5.3 Output: list of turns `{start_ms, end_ms, speaker_id}`, plus one embedding vector per speaker.
- FR-5.4 Allow an optional "number of speakers" hint in the UI; otherwise auto-detect.
- FR-5.5 Show progress ("Identifying speakers… 40%") and let the user cancel. The transcript stays usable while it runs.

### FR-6 Alignment

- FR-6.1 Assign each system-channel transcript segment to the speaker whose turns overlap it most.
- FR-6.2 If a segment overlaps two speakers by more than 30% each, split it at the turn boundary when word timestamps exist; otherwise keep the majority speaker.
- FR-6.3 Merge consecutive segments from the same speaker into one paragraph for display.
- FR-6.4 Alignment is a pure function with unit tests (input: segments + turns, output: labelled segments).

### FR-7 Speaker naming and memory

- FR-7.1 Click a speaker label to rename it; the rename applies to every segment of that speaker in the meeting.
- FR-7.2 On rename, save the speaker's embedding with the name in a local `speakers` table (SQLite).
- FR-7.3 In later meetings, match new speakers to saved ones by cosine similarity above a tunable threshold (start at 0.75); show the suggested name with a confirm tick.
- FR-7.4 Settings page to view and delete saved voices.

### FR-8 Post-processing

- FR-8.1 Punctuation and casing restoration for English text, as a separate step after transcription (small ONNX model). Leave Tamil script untouched unless a Tamil-capable model is found.
- FR-8.2 Optional: convert spoken numbers to digits for English.
- FR-8.3 Keep the raw Shruti output in the database; post-processed text is a separate field.

### FR-9 Summaries

- FR-9.1 Send the speaker-labelled transcript (`Name: text`) to the existing summary providers.
- FR-9.2 Update the summary prompt so action items include an owner name when one can be inferred.
- FR-9.3 Renaming a speaker after the summary exists offers "Regenerate summary".

### FR-10 Settings and UI

- FR-10.1 Engine dropdown: Whisper / Parakeet / Shruti (+ Auto when FR-3 ships).
- FR-10.2 Shruti language dropdown (Tamil first) and model variant (int8 / fp32).
- FR-10.3 Toggle "Identify speakers after meeting" (default on).
- FR-10.4 Transcript view shows speaker chips with distinct colours, and a filter by speaker.
- FR-10.5 Export (Markdown/TXT) includes speaker names and timestamps.

## Non-functional requirements

| Area | Requirement |
| --- | --- |
| Offline | No network calls during recording, transcription or diarization. Model downloads only on explicit user action. |
| Live latency | Live Shruti text appears within 2 s of the end of a speech segment on a 4-core laptop CPU. |
| Diarization time | A 60-minute meeting diarizes in under 3 minutes on a 4-core CPU with no GPU. |
| Memory | Peak RAM added by Shruti + diarization stays under 1.5 GB during a 60-minute meeting. |
| Platforms | Windows x64 and macOS Apple Silicon must work; Linux x86\_64 best effort, same as upstream Meetily. |
| Acceleration | CPU path is the default and must always work. CoreML on macOS and CUDA on Windows/Linux are optional. |
| Reliability | If Shruti or diarization fails, the meeting is still saved with whatever transcript exists and a clear error. Never lose audio. |
| Licences | Meetily (MIT) and Shruti (Apache-2.0): keep licence files. pyannote community-1 weights (CC-BY-4.0): credit in an About/Licences screen. Check the speakrs licence before shipping. |
| Upstream sync | Keep changes in new modules where possible, so upstream Meetily releases can be merged with few conflicts. |

## Build phases for Claude Code

Run one phase per Claude Code session. Each phase ends with its acceptance checks passing and a commit; don't start the next phase until then.

**Phase 0: Explore and plan (no code changes)**

- [ ] Map Meetily's audio capture, transcription engine interface, model manager, database schema and transcript UI. Write findings to `docs/ARCHITECTURE_NOTES.md`.
- [ ] Confirm whether mic and system audio are separate streams before transcription.
- [ ] Inspect the Shruti Tamil ONNX files: inputs, outputs, tokenizer, and whether sherpa-onnx can load them.
- [ ] Write `docs/PLAN.md` with the files each later phase will touch.

Done when: both docs exist and the plan names concrete files and functions.

**Phase 1: Shruti engine (FR-1, FR-2, FR-10.1–10.2)**

- [ ] Add the Shruti engine behind the existing engine interface.
- [ ] Add Silero VAD segmentation and segment timestamps.
- [ ] Add model download, the engine dropdown and the language/variant settings.

Done when: a 10-minute Tamil test recording transcribes offline in a live meeting and via re-transcribe; WER is within 2 points of the Python `shruti-onnx` reference on the same clips; Whisper and Parakeet still work.

**Phase 2: Channel split (FR-4)**

- [ ] Keep mic and system audio separate through transcription.
- [ ] Label mic segments "You" and add the echo guard.

Done when: in a 2-person test call, every mic line shows "You" and no line appears twice.

**Phase 3: Diarization and alignment (FR-5, FR-6, FR-10.3–10.5)**

- [ ] Add the `Diarizer` trait with the speakrs implementation; sherpa-rs fallback behind a feature flag.
- [ ] Run diarization after recording stops, with progress and cancel.
- [ ] Implement alignment as a pure function with unit tests.
- [ ] Show speaker chips and include speakers in export.

Done when: DER on the internal test set is under 20% for meetings with up to 4 remote speakers, and a 60-minute meeting diarizes in under 3 minutes on CPU.

**Phase 4: Speaker naming, memory and summaries (FR-7, FR-9)**

- [ ] Rename speakers, store embeddings, suggest names in later meetings.
- [ ] Send labelled transcript to summaries; owners on action items.

Done when: a colleague renamed in meeting 1 is suggested correctly in meeting 2, and summaries list action-item owners.

**Phase 5: Polish (FR-3, FR-8)**

- [ ] Punctuation restoration for English, number formatting.
- [ ] Auto engine routing, tested against Shruti-only on the test set; ship only if it lowers WER.

## Testing and evaluation

Build a small internal test set before Phase 1 and reuse it in every phase.

- **Test set:** 10 real meetings, 10–30 min each, recorded with consent: 4 mostly Tamil, 3 mostly English, 3 heavily mixed; 2–6 speakers; at least 2 with background noise.
- **Ground truth:** hand-corrected transcripts plus speaker turns in RTTM format for each recording.
- **Metrics:** WER (CER for Tamil script) per engine; DER for diarization; speaker-attributed accuracy (share of words with the right speaker); real-time factor and peak RAM.
- **Script:** `scripts/eval.py` runs every engine and diarizer over the set and writes a results table, so each phase can be compared with the last.
- **Unit tests:** alignment (FR-6), echo guard (FR-4.3), speaker matching threshold (FR-7.3).
- **Regression:** Whisper and Parakeet transcripts on 2 English recordings must not change after Phases 1–3.

## Risks and open questions

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Shruti ONNX format is hard to run from Rust | Phase 1 slips | Try sherpa-rs first; fall back to a bundled helper process using `shruti-onnx` |
| Shruti has no punctuation | Transcripts and summaries read poorly | FR-8 punctuation step; LLM summary tolerates raw text |
| Noise not tested by Shruti's authors | Worse accuracy in real rooms | Include noisy meetings in the test set; optional noise suppression before VAD |
| Mic and system audio are mixed upstream | Phase 2 needs deeper changes | Phase 0 confirms this before any code |
| Diarization miscounts speakers on short meetings | Wrong labels | Speaker-count hint (FR-5.4) and easy merge of two speakers in the UI |
| Upstream Meetily changes fast | Merge conflicts | New modules, thin hooks into existing code |

**Open questions**

- Does Shruti return word-level timestamps? (decides FR-6.2 splitting)
- Is the speakrs licence compatible with distribution?
- Is a Tamil punctuation model available, or do we leave Tamil text unpunctuated?
- Will this be open source, internal only, or a paid product? (affects licence work and naming)

## How to use this PRD with Claude Code

1. Export this doc as Markdown and save it in the fork as `docs/PRD.md`.
2. Add a short `CLAUDE.md` at the repo root: "Read docs/PRD.md first. Work one phase at a time. Reference FR IDs in commit messages. Never break Whisper or Parakeet paths. Ask before changing the database schema."
3. Start each session with: "Do Phase N from docs/PRD.md. Start in plan mode, show me the plan, then implement and run the Done-when checks."
4. After each phase, update the checkboxes here and note any decision that changed the plan.
