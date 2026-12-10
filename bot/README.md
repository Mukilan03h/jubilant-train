# Meetily meeting bot

Joins Google Meet and Microsoft Teams meetings as "Meetily Notetaker" and records them on this machine. Meetily
then imports each recording, transcribes it and identifies speakers. No third-party service is involved:
the only outside connection is the bot's connection to the meeting itself. Design and limits:
[docs/MEETING_BOT.md](../docs/MEETING_BOT.md).

## Install

Needs Node.js 22.18 or newer and pnpm.

```bash
cd bot
pnpm install --frozen-lockfile
pnpm run install-browser
```

## Run

```bash
pnpm start
```

The service listens on `http://127.0.0.1:8787` and prints an access token. In Meetily, open
**Meeting Bot** in the sidebar. On the same machine Meetily finds the token by itself; otherwise enter the
address and token there. Then add meetings on that page.

Options (flag or environment variable):

| Flag | Environment | Default |
| --- | --- | --- |
| `--port` | `MEETILY_BOT_PORT` | `8787` |
| `--host` | `MEETILY_BOT_HOST` | `127.0.0.1` (this machine only) |
| `--data-dir` | `MEETILY_BOT_DATA` | `~/.meetily-bot` |
| `--max-concurrent` | | `2` meetings at once |
| `--bot-name` | | `Meetily Notetaker` |
| `--headed` | | off (shows the browser window, for troubleshooting) |

To run the bot on another computer on your network, start it with `--host 0.0.0.0` (or that computer's address)
and enter that address in Meetily. Anyone on the network who has the token can control it.

The service must be running at meeting time. To start it with the computer, use your system's service manager
(systemd user service, launchd agent, or Task Scheduler) to run `pnpm --dir <path>/bot start`.

## Data

`<data-dir>/jobs.json` lists the bots. Each bot has a folder `jobs/<id>/` with `recording.wav` (16 kHz mono),
`log.txt` and, when joining failed, `failure.png` (a screenshot of the meeting page). Deleting a bot in Meetily
deletes its folder. `token` is the access token; delete it and restart to make a new one.

## Tests

```bash
pnpm test        # WAV writer, links, API and scheduler, WebRTC capture, sessions on stand-in pages
pnpm typecheck
```

The session tests use local copies of the Meet and Teams join screens. They prove the bot's logic, not that the
real sites are unchanged. If joining stops working, run with `--headed`, look at `failure.png` and `log.txt`,
and update the patterns in `src/platforms/meet.ts` or `src/platforms/teams.ts`.

## Recording consent

The bot appears in the participant list under its name and cannot be hidden. Tell participants that the meeting
is recorded and follow the recording-consent rules that apply to you.
