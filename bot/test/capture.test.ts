// Records audio that arrives over a real WebRTC connection (FR-11.4), with the same capture code the bot uses.

import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { chromium, type Browser, type Page } from 'playwright';
import { installCapture, startCapture } from '../src/capture.ts';
import { WavWriter } from '../src/wav.ts';
import { AUDIO_ARGS, browserEnv } from '../src/browser.ts';

// A page that sends an oscillator to itself over two RTCPeerConnections, like a remote participant.
const PAGE = `<!doctype html><title>loopback</title><script>
window.addParticipant = async (freq) => {
  const ctx = new AudioContext();
  const osc = ctx.createOscillator();
  osc.frequency.value = freq;
  const gain = ctx.createGain();
  gain.gain.value = 0.3;
  const dst = ctx.createMediaStreamDestination();
  osc.connect(gain).connect(dst);
  osc.start();
  const a = new RTCPeerConnection(), b = new RTCPeerConnection();
  a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
  b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
  for (const t of dst.stream.getTracks()) a.addTrack(t, dst.stream);
  const offer = await a.createOffer();
  await a.setLocalDescription(offer);
  await b.setRemoteDescription(offer);
  const answer = await b.createAnswer();
  await b.setLocalDescription(answer);
  await a.setRemoteDescription(answer);
  window.keep = (window.keep || []).concat([a, b, ctx]);
};
</script>`;

let server: Server;
let base: string;
let browser: Browser;

before(async () => {
  server = createServer((_, res) => res.writeHead(200, { 'content-type': 'text/html' }).end(PAGE));
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  const addr = server.address();
  base = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}/`;
  browser = await chromium.launch({
    env: browserEnv(),
    args: [...AUDIO_ARGS, '--disable-features=WebRtcHideLocalIpsWithMdns'],
  });
});

after(async () => {
  await browser?.close();
  server?.close();
});

function samples(file: string): Int16Array {
  const buf = readFileSync(file);
  assert.equal(buf.toString('ascii', 0, 4), 'RIFF');
  assert.equal(buf.readUInt32LE(24), 16000);
  const dataBytes = buf.readUInt32LE(40);
  assert.equal(dataBytes, buf.length - 44, 'header length matches the file');
  return new Int16Array(buf.buffer.slice(buf.byteOffset + 44, buf.byteOffset + 44 + dataBytes));
}

/** Relative power at `freq` in `x` (Goertzel), normalised by the signal energy. */
function tone(x: Int16Array, freq: number, rate = 16000): number {
  const k = (2 * Math.cos((2 * Math.PI * freq) / rate));
  let s1 = 0, s2 = 0, energy = 0;
  for (const v of x) {
    const s = v + k * s1 - s2;
    s2 = s1;
    s1 = s;
    energy += v * v;
  }
  const power = s1 * s1 + s2 * s2 - k * s1 * s2;
  return energy > 0 ? power / (energy * x.length / 2) : 0;
}

function rms(x: Int16Array): number {
  let e = 0;
  for (const v of x) e += v * v;
  return Math.sqrt(e / Math.max(x.length, 1)) / 32768;
}

test('records remote WebRTC audio on a wall-clock timeline and mixes participants', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'meetily-bot-'));
  try {
    const context = await browser.newContext();
    let page: Page | null = null;
    const wav = new WavWriter(join(dir, 'recording.wav'), 16000);
    const events: string[] = [];
    await installCapture(context, () => page, {
      onPcm: (pcm) => wav.write(pcm),
      onEvent: (e) => events.push(e.type),
    });
    page = await context.newPage();
    await page.goto(base);

    await startCapture(page); // "admitted": the clock starts with nobody talking
    await page.waitForTimeout(1500);
    await page.evaluate(() => (window as any).addParticipant(440));
    await page.waitForTimeout(2500);
    await page.evaluate(() => (window as any).addParticipant(660));
    await page.waitForTimeout(2500);
    await context.close();
    wav.close();

    assert.ok(events.includes('capture-started'), `events: ${events}`);
    assert.equal(events.filter((e) => e === 'track-added').length, 2, `events: ${events}`);
    const x = samples(join(dir, 'recording.wav'));
    const secs = x.length / 16000;
    assert.ok(secs > 5.5 && secs < 7.5, `recorded ${secs.toFixed(2)} s for ~6.5 s of meeting`);

    const lead = x.subarray(0, 16000); // first second: nobody connected yet
    assert.ok(rms(lead) < 0.001, `silence before the first participant, rms ${rms(lead)}`);
    const one = x.subarray(Math.round(2.6 * 16000), Math.round(3.6 * 16000));
    assert.ok(rms(one) > 0.05, `first participant audible, rms ${rms(one)}`);
    // A tone that is present scores well above 0.03 even with the odd dropout; an absent one scores ~1e-7.
    const present = (v: number) => v > 0.03, absent = (v: number) => v < 0.005;
    assert.ok(present(tone(one, 440)) && absent(tone(one, 660)), `440 Hz only: ${tone(one, 440)}, ${tone(one, 660)}`);
    // Both participants, away from the moment the page closes.
    const both = x.subarray(x.length - 24000, x.length - 8000);
    assert.ok(present(tone(both, 440)) && present(tone(both, 660)), `both mixed: ${tone(both, 440)}, ${tone(both, 660)}`);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
