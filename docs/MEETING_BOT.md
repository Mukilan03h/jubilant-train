# Meeting bot (FR-11)

Added on the project owner's decision after Phase 4: Meetily can send a bot that joins a Google Meet or
Microsoft Teams meeting as a participant and records it, so the owner does not need to attend or press
Record. The bot runs only on the owner's own machine; no third-party service is used.

## Requirements

- FR-11.1 A local bot service (`bot/`) runs on the owner's machine and listens on a local port
  (default `127.0.0.1:8787`). Every request needs the access token the service writes to its data folder.
  Binding to a LAN address is possible but must be chosen explicitly.
- FR-11.2 Join Google Meet and Microsoft Teams meetings from their links, now or at a scheduled time, under
  a visible name (default "Meetily Notetaker"), with camera and microphone off. The bot never speaks.
- FR-11.3 Wait in the lobby until admitted (time limit, default 10 min). Leave when the meeting ends, when
  the bot is the only one left for 2 minutes, when it is removed, at a maximum length (default 4 h), or when
  the owner stops it.
- FR-11.4 Record the meeting audio that reaches the bot (all other participants, mixed) to a 16 kHz mono WAV.
  Write it incrementally so a crash leaves a valid file.
- FR-11.5 Meetily lists bots and their state (scheduled, joining, waiting in lobby, recording, finished,
  failed), and can add, cancel and stop them.
- FR-11.6 When a bot finishes, Meetily imports the recording as a meeting (existing import path:
  transcription with the selected engine), then identifies speakers (Phase 3) and names them from saved
  voices (Phase 4).
- FR-11.7 Privacy: audio and transcripts stay on the owner's machines. The only outside connections are the
  bot's connection to the meeting itself (Google or Microsoft) and loading the meeting web page. No
  analytics, no cloud APIs, no calendar API in this version (meetings are added by link and time).
- FR-11.8 The bot's name makes clear that it records. Recording consent is the owner's responsibility.

## Architecture

```
Meetily (Tauri)                         bot service (Node.js, same or LAN machine)
  src/meeting_bot/  -- HTTP + token -->   HTTP API (127.0.0.1:8787)
  Bot page in UI                          scheduler (jobs.json)
  import + diarize  <-- recording.wav --  one Chromium per meeting (Playwright)
                                            page script: WebRTC remote audio -> AudioWorklet
                                            -> PCM -> Node -> recording.wav
```

- Audio capture does not depend on the meeting page's layout. A script injected before the page loads wraps
  `RTCPeerConnection`, collects every incoming audio track, and mixes them in an AudioContext at 16 kHz. An
  AudioWorklet posts PCM blocks to Node through a Playwright binding. The bot's own microphone is Chromium's
  fake device, muted, and is never recorded.
- On Linux the bot's Chromium is started without access to the desktop sound server (`PULSE_SERVER` points
  nowhere), so Web Audio runs on Chromium's own clock. With a virtual PulseAudio sink the recording came out
  about 20 % short; this also keeps bots off the owner's speakers. Audio output itself stays on, because
  Google Meet refuses a browser with no audio output ("You can't join this video call").
- Joining depends on each site's pages (buttons such as "Ask to join", "Continue on this browser",
  "Join now"). These are matched by visible text and ARIA labels, kept in one file per platform. If a step
  fails, the service saves a screenshot to the job folder.

## Meetily side (FR-11.5, FR-11.6)

`frontend/src-tauri/src/meeting_bot/`:

- `settings.rs`: address (default `http://127.0.0.1:8787`), token and "import automatically" in
  `<app data>/meeting_bot/settings.json` (owner-only on Unix). The token never goes to the UI, which only
  learns whether one is available. With no saved token and a loopback address, Meetily reads the bot's own
  `~/.meetily-bot/token`.
- `client.rs`: HTTP client with no redirects and timeouts; job ids are checked before use; downloads go to a
  `.part` file and are checked for a WAV header and full length before use.
- `importer.rs`: every 30 s, if automatic import is on, Meetily is not recording and no other import runs,
  it imports the oldest finished recording through `audio::import::start_import` with the selected local
  engine (Whisper, Parakeet or Shruti; a cloud provider falls back to local Whisper), deletes the download,
  starts speaker identification (`diarization_start`, automatic) and emits `meeting-bot-imported`.
  Results are kept in `imported.json`; a failing recording is retried at most 3 times, then waits for the
  Import button. One import runs at a time.
- Commands: `meeting_bot_get_settings`, `meeting_bot_save_settings`, `meeting_bot_test_connection`,
  `meeting_bot_list_jobs`, `meeting_bot_create_job`, `meeting_bot_stop_job`, `meeting_bot_delete_job`,
  `meeting_bot_import_job`.

UI: **Meeting Bot** in the sidebar (`/meeting-bot`): connection settings, a form for link, title and start
time, and the list of bots with Cancel/Stop, Import, Open and Delete. The list refreshes every 10 s while the
page is open, and not while Meetily records. The meetings list refreshes after a background import.

## Known limits

- Google Meet: the bot joins as a guest, so the host must admit it. Meetings that only allow signed-in or
  same-organisation users refuse guests. Google can change the page or block automated browsers at any time.
- Teams: the bot joins via "Continue on this browser" as a guest and waits in the lobby. Tenants that block
  anonymous join refuse it.
- Speaker names: this version tells speakers apart by voice (Phase 3) and names them from saved voices
  (Phase 4). It does not yet read the meeting's active-speaker indicator.
- The bot machine must be on and online at the meeting time.
