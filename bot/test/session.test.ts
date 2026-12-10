// Whole sessions against stand-in Meet and Teams pages: the real join code, state loop, capture and WAV.
// The stand-ins copy the visible texts and roles the platform modules rely on; they do not prove the real
// sites still use them (see docs/MEETING_BOT.md).

import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { chromium, type Browser, type BrowserContext } from 'playwright';
import { MeetingSession, type SessionLimits, type SessionUpdate } from '../src/session.ts';
import { AUDIO_ARGS, browserEnv } from '../src/browser.ts';

const PARTICIPANT = `
async function addParticipant(freq) {
  const ctx = new AudioContext();
  const osc = ctx.createOscillator(); osc.frequency.value = freq;
  const dst = ctx.createMediaStreamDestination(); osc.connect(dst); osc.start();
  const a = new RTCPeerConnection(), b = new RTCPeerConnection();
  a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
  b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
  dst.stream.getTracks().forEach((t) => a.addTrack(t, dst.stream));
  const o = await a.createOffer(); await a.setLocalDescription(o); await b.setRemoteDescription(o);
  const s = await b.createAnswer(); await b.setLocalDescription(s); await a.setRemoteDescription(s);
  window.keep = [a, b, ctx];
}
function show(html) { document.body.innerHTML = html; }
`;

// Google Meet stand-in: name, mic/camera, "Ask to join", lobby, admitted, then alone.
const MEET_PAGE = `<!doctype html><title>Meet</title><body></body><script>${PARTICIPANT}
const outcome = new URLSearchParams(location.search).get('outcome') || 'admit';
show('<input placeholder="Your name"><button aria-label="Turn off microphone (ctrl + d)">mic</button>' +
     '<button aria-label="Turn off camera (ctrl + e)">cam</button><button id="j" disabled>Ask to join</button>');
document.querySelector('input').addEventListener('input', (e) => (document.getElementById('j').disabled = !e.target.value));
document.getElementById('j').onclick = () => {
  window.joinedAs = document.querySelector('input').value;
  show('<div>Asking to join...</div>');
  setTimeout(() => {
    if (outcome === 'deny') return show("<div>You can't join this video call</div>");
    show('<button aria-label="Leave call">x</button><div id="s"></div>');
    document.querySelector('[aria-label="Leave call"]').onclick = () => show('<div>You left the meeting</div><button>Return to home screen</button>');
    addParticipant(440);
    setTimeout(() => (document.getElementById('s').textContent = "You're the only one here"), 2500);
  }, 800);
};
</script>`;

// Teams stand-in: launcher, pre-join with switches, lobby, then denied.
const TEAMS_PAGE = `<!doctype html><title>Teams</title><body></body><script>${PARTICIPANT}
show('<h1>How do you want to join your Teams meeting?</h1><button>Continue on this browser</button>');
document.querySelector('button').onclick = () => {
  // Same structure as the real 2026 pre-join screen: checkbox switches named by title, checked = on.
  show('<input placeholder="Type your name">' +
       '<div data-tid="toggle-video"><input type="checkbox" role="switch" title="Turn camera off (Ctrl+Shift+O)"></div>' +
       '<div data-tid="toggle-mute"><input type="checkbox" role="switch" title="Mute mic (Ctrl+Shift+M)" checked></div>' +
       '<button title="Turn speaker off ()" id="spk">s</button><button>Join now</button>');
  document.getElementById('spk').onclick = () => (window.speakerTouched = true);
  document.querySelector('button:last-of-type').onclick = () => {
    show('<div>Someone in the meeting should let you in soon</div>');
    setTimeout(() => show("<div>Sorry, but you've been denied access to the meeting.</div>"), 800);
  };
};
</script>`;

let browser: Browser;
before(async () => {
  browser = await chromium.launch({
    env: browserEnv(),
    args: [...AUDIO_ARGS, '--disable-features=WebRtcHideLocalIpsWithMdns', '--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'],
  });
});
after(async () => browser?.close());

const LIMITS: SessionLimits = { lobbyTimeoutMs: 20_000, aloneTimeoutMs: 1000, silenceTimeoutMs: 60_000, maxDurationMs: 60_000 };

async function serve(context: BrowserContext): Promise<void> {
  await context.route('https://meet.google.com/**', (r) => r.fulfill({ contentType: 'text/html', body: MEET_PAGE }));
  await context.route('https://teams.microsoft.com/**', (r) => r.fulfill({ contentType: 'text/html', body: TEAMS_PAGE }));
}

test('Meet: joins as guest, waits in the lobby, records, leaves when alone', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'session-'));
  try {
    const updates: SessionUpdate[] = [];
    let checked: Promise<unknown> = Promise.resolve();
    const session = new MeetingSession({
      browser,
      platform: 'google-meet',
      url: 'https://meet.google.com/abc-defg-hij',
      botName: 'Meetily Notetaker',
      dir,
      limits: LIMITS,
      pollMs: 200,
      onUpdate: (u) => updates.push(u),
      prepareContext: async (ctx) => {
        await serve(ctx);
        ctx.on('page', (p) => (checked = p.waitForFunction(() => (window as any).joinedAs, null, { timeout: 15000 }).then((h) => h.jsonValue())));
      },
    });
    const result = await session.run();
    assert.equal(result.reason, 'alone', JSON.stringify(result));
    assert.equal(await checked, 'Meetily Notetaker');
    const statuses = updates.map((u) => u.status).filter(Boolean);
    assert.deepEqual([...new Set(statuses)], ['joining', 'lobby', 'recording']);
    assert.ok(result.recordedSeconds > 2 && result.recordedSeconds < 8, `recorded ${result.recordedSeconds}`);
    const wav = readFileSync(join(dir, 'recording.wav'));
    let peak = 0;
    for (let i = 44; i < wav.length; i += 2) peak = Math.max(peak, Math.abs(wav.readInt16LE(i)));
    assert.ok(peak > 3000, `participant audible (peak ${peak})`);
    const log = readFileSync(join(dir, 'log.txt'), 'utf8');
    for (const line of ['Meet: name entered', 'Meet: microphone off', 'Meet: camera off', 'Meet: clicked "Ask to join"', 'admitted: recording', 'track-added']) {
      assert.ok(log.includes(line), `log has "${line}":\n${log}`);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Meet: a refused bot fails without a recording', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'session-'));
  try {
    const session = new MeetingSession({
      browser, platform: 'google-meet', url: 'https://meet.google.com/abc-defg-hij?outcome=deny', botName: 'B', dir,
      limits: LIMITS, pollMs: 200, onUpdate: () => {}, prepareContext: serve,
    });
    const result = await session.run();
    assert.equal(result.reason, 'denied');
    assert.equal(result.recordedSeconds, 0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Teams: continues in the browser, turns the microphone off, reports the denial', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'session-'));
  try {
    const session = new MeetingSession({
      browser, platform: 'teams', url: 'https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0', botName: 'Meetily Notetaker', dir,
      limits: LIMITS, pollMs: 200, onUpdate: () => {}, prepareContext: serve,
    });
    const result = await session.run();
    assert.equal(result.reason, 'denied', JSON.stringify(result));
    const log = readFileSync(join(dir, 'log.txt'), 'utf8');
    for (const line of ['Teams: continue in browser', 'Teams: name entered', 'Teams: microphone off', 'Teams: clicked "Join now"', 'state: lobby', 'state: denied']) {
      assert.ok(log.includes(line), `log has "${line}":\n${log}`);
    }
    assert.ok(!log.includes('camera off'), 'camera was already off and is left alone');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('stop() before admission leaves the lobby and reports "stopped"', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'session-'));
  try {
    const session = new MeetingSession({
      browser, platform: 'teams', url: 'https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0', botName: 'B', dir,
      limits: LIMITS, pollMs: 100, prepareContext: serve,
      onUpdate: (u) => { if (u.status === 'lobby') session.stop(); },
    });
    const result = await session.run();
    assert.equal(result.reason, 'stopped');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
