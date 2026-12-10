@AGENTS.md

## Fork rules (Shruti + speaker diarization)

- Read docs/PRD.md first, then docs/ARCHITECTURE_NOTES.md and docs/PLAN.md.
- Work one phase at a time. Reference FR IDs in commit messages.
- Never break the Whisper or Parakeet paths; their behaviour must stay unchanged.
- Ask before changing the database schema. Schema changes are additive migrations only.
- Keep new work in new modules (`src/shruti_engine/`, `src/diarization/`) with thin hooks into upstream files.
- No network calls during recording, transcription or diarization; models download only on explicit user action.
