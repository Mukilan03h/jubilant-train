// Job lifecycle and HTTP API with a fake session (no browser, no meeting).

import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { JobManager, type Job, type SessionRunner } from '../src/jobs.ts';
import { createApi } from '../src/server.ts';
import type { SessionResult } from '../src/session.ts';
import { wavHeader } from '../src/wav.ts';

const TOKEN = 'a'.repeat(64);
const MEET = 'https://meet.google.com/abc-defg-hij';

/** Fake bot: "records" `seconds` of audio, then waits until stopped (or ends with `reason`). */
function fakeRunner(behaviour: { seconds: number; reason?: SessionResult['reason'] }) {
  const started: string[] = [];
  const runner: SessionRunner = async (job, dir, onUpdate) => {
    started.push(job.id);
    let stop!: () => void;
    const stopped = new Promise<void>((r) => (stop = r));
    const done = (async (): Promise<SessionResult> => {
      onUpdate({ status: 'recording', joinedAt: new Date().toISOString() });
      if (behaviour.seconds > 0) {
        const bytes = Math.round(behaviour.seconds * 32000);
        writeFileSync(join(dir, 'recording.wav'), Buffer.concat([wavHeader(16000, bytes), Buffer.alloc(bytes)]));
      }
      if (behaviour.reason) return { reason: behaviour.reason, recordedSeconds: behaviour.seconds };
      await stopped;
      return { reason: 'stopped', recordedSeconds: behaviour.seconds };
    })();
    return { stop, done };
  };
  return { runner, started };
}

let dir: string;
beforeEach(() => (dir = mkdtempSync(join(tmpdir(), 'bot-api-'))));
afterEach(() => rmSync(dir, { recursive: true, force: true }));

async function withApi(jobs: JobManager, fn: (call: (path: string, init?: RequestInit) => Promise<Response>) => Promise<void>) {
  const server = createApi(jobs, TOKEN);
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const call = (path: string, init: RequestInit = {}) =>
    fetch(base + path, { ...init, headers: { authorization: `Bearer ${TOKEN}`, 'content-type': 'application/json', ...(init.headers ?? {}) } });
  try {
    await fn(call);
  } finally {
    await jobs.shutdown();
    server.close();
  }
}

const until = async (check: () => boolean, ms = 3000) => {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error('timed out');
    await new Promise((r) => setTimeout(r, 20));
  }
};

test('a bot joins now, records, is stopped, and its recording can be downloaded and deleted', async () => {
  const fake = fakeRunner({ seconds: 3 });
  const jobs = new JobManager({ dataDir: dir, runner: fake.runner, maxConcurrent: 2, defaultBotName: 'Meetily Notetaker' });
  await withApi(jobs, async (call) => {
    const created = await call('/jobs', { method: 'POST', body: JSON.stringify({ url: MEET, title: 'Standup' }) });
    assert.equal(created.status, 201);
    const job = (await created.json()) as Job;
    assert.equal(job.platform, 'google-meet');
    assert.equal(job.botName, 'Meetily Notetaker');
    await until(() => jobs.get(job.id).status === 'recording');

    assert.equal((await call(`/jobs/${job.id}`, { method: 'DELETE' })).status, 409, 'running bots cannot be deleted');
    assert.equal((await call(`/jobs/${job.id}/recording`)).status, 409, 'no download before it finishes');

    await call(`/jobs/${job.id}/stop`, { method: 'POST' });
    await until(() => jobs.get(job.id).status === 'finished');
    const finished = (await (await call(`/jobs/${job.id}`)).json()) as Job;
    assert.equal(finished.endReason, 'stopped');
    assert.equal(finished.recording?.seconds, 3);

    const wav = await call(`/jobs/${job.id}/recording`);
    assert.equal(wav.status, 200);
    assert.equal(wav.headers.get('content-type'), 'audio/wav');
    assert.equal((await wav.arrayBuffer()).byteLength, 44 + 96000);

    assert.equal((await call(`/jobs/${job.id}`, { method: 'DELETE' })).status, 204);
    assert.equal((await call(`/jobs/${job.id}`)).status, 404);
  });
});

test('requests without the token are refused; bad input is explained', async () => {
  const jobs = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 0 }).runner, maxConcurrent: 1, defaultBotName: 'B' });
  await withApi(jobs, async (call) => {
    assert.equal((await call('/health', { headers: { authorization: '' } })).status, 200);
    assert.equal((await call('/jobs', { headers: { authorization: 'Bearer wrong' } })).status, 401);
    assert.equal((await call('/jobs', { headers: { authorization: '' } })).status, 401);
    const bad = await call('/jobs', { method: 'POST', body: JSON.stringify({ url: 'https://zoom.us/j/1' }) });
    assert.equal(bad.status, 400);
    assert.match(((await bad.json()) as { error: string }).error, /Google Meet and Microsoft Teams/);
    assert.equal((await call('/jobs', { method: 'POST', body: '{' })).status, 400);
    assert.equal((await call('/jobs', { method: 'POST', body: 'x'.repeat(20_000) })).status, 413);
    assert.equal((await call('/jobs', { method: 'POST', body: JSON.stringify({ url: MEET, maxMinutes: 0 }) })).status, 400);
    assert.equal((await call('/jobs/../token')).status, 404);
  });
});

test('scheduled bots wait for their time, respect the concurrency limit, and can be cancelled', async () => {
  const fake = fakeRunner({ seconds: 2 });
  const jobs = new JobManager({ dataDir: dir, runner: fake.runner, maxConcurrent: 1, defaultBotName: 'B' });
  const later = jobs.create({ url: MEET, startAt: new Date(Date.now() + 3600_000).toISOString() });
  const a = jobs.create({ url: MEET });
  const b = jobs.create({ url: MEET });
  await until(() => jobs.get(a.id).status === 'recording');
  assert.equal(jobs.get(b.id).status, 'scheduled', 'second bot waits for a free slot');
  assert.equal(jobs.get(later.id).status, 'scheduled');
  jobs.stop(later.id);
  assert.equal(jobs.get(later.id).status, 'cancelled');
  jobs.stop(a.id);
  await until(() => jobs.get(b.id).status === 'recording');
  await jobs.shutdown();
  assert.equal(jobs.get(b.id).status, 'finished');
  assert.deepEqual(fake.started, [a.id, b.id]);
});

test('a bot that is refused fails with a reason; a restart recovers interrupted bots', async () => {
  const refused = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 0, reason: 'denied' }).runner, maxConcurrent: 1, defaultBotName: 'B' });
  const job = refused.create({ url: 'https://teams.live.com/meet/9876543210?p=abc' });
  await until(() => refused.get(job.id).status === 'failed');
  assert.equal(refused.get(job.id).error, 'The meeting did not let the bot in');

  // Simulate a crash while recording: the job is "recording" on disk with 2 s of audio.
  const crashed = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 2 }).runner, maxConcurrent: 1, defaultBotName: 'B' });
  const live = crashed.create({ url: MEET });
  await until(() => crashed.get(live.id).status === 'recording');
  const reopened = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 0 }).runner, maxConcurrent: 1, defaultBotName: 'B' });
  const recovered = reopened.get(live.id);
  assert.equal(recovered.status, 'finished');
  assert.equal(recovered.endReason, 'interrupted');
  assert.equal(recovered.recording?.seconds, 2);
  await crashed.shutdown();
});

test('a schedule missed while the service was off is reported', async () => {
  const first = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 0 }).runner, maxConcurrent: 1, defaultBotName: 'B' });
  const job = first.create({ url: MEET, startAt: new Date(Date.now() + 200).toISOString() });
  const later = new JobManager({ dataDir: dir, runner: fakeRunner({ seconds: 0 }).runner, maxConcurrent: 1, defaultBotName: 'B', missedAfterMs: 50 });
  await new Promise((r) => setTimeout(r, 400));
  later.tick();
  assert.equal(later.get(job.id).status, 'failed');
  assert.equal(later.get(job.id).endReason, 'missed');
});
