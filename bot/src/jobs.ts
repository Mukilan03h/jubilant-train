// Bot jobs: stored in <data>/jobs.json, one folder per job with recording.wav, log.txt and failure.png
// (FR-11.2, FR-11.3, FR-11.5). Scheduled jobs start on time; finished recordings stay until deleted.

import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseMeetingUrl, type PlatformId } from './platforms/index.ts';
import type { EndReason, SessionLimits, SessionResult, SessionUpdate } from './session.ts';

export type JobStatus = 'scheduled' | 'joining' | 'lobby' | 'recording' | 'finished' | 'failed' | 'cancelled';
const ACTIVE: JobStatus[] = ['joining', 'lobby', 'recording'];

export interface Job {
  id: string;
  title: string;
  url: string;
  platform: PlatformId;
  botName: string;
  startAt: string;
  status: JobStatus;
  createdAt: string;
  limits: SessionLimits;
  joinedAt?: string;
  endedAt?: string;
  endReason?: EndReason | 'interrupted' | 'missed';
  error?: string;
  recording?: { seconds: number; bytes: number; tracks: number };
  screenshot?: string;
}

export interface NewJob {
  url: string;
  title?: string;
  startAt?: string;
  botName?: string;
  maxMinutes?: number;
  lobbyMinutes?: number;
}

export class JobError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** A running session, as started by the runner. */
export interface RunningSession {
  stop(): void;
  done: Promise<SessionResult>;
}

export type SessionRunner = (job: Job, dir: string, onUpdate: (u: SessionUpdate) => void) => Promise<RunningSession>;

export interface JobManagerOptions {
  dataDir: string;
  runner: SessionRunner;
  maxConcurrent: number;
  defaultBotName: string;
  /** A scheduled job more than this late (service was off) is marked missed. */
  missedAfterMs?: number;
}

const DEFAULT_LIMITS: SessionLimits = {
  lobbyTimeoutMs: 10 * 60_000,
  aloneTimeoutMs: 2 * 60_000,
  silenceTimeoutMs: 20 * 60_000,
  maxDurationMs: 4 * 60 * 60_000,
};

const MESSAGES: Record<string, string> = {
  denied: 'The meeting did not let the bot in',
  removed: 'The bot was removed from the meeting',
  'lobby-timeout': 'Nobody admitted the bot from the lobby in time',
  'page-closed': 'The meeting page closed unexpectedly',
  stopped: 'Stopped before the bot joined',
  'meeting-ended': 'The meeting ended before the bot was admitted',
};

export class JobManager {
  private readonly o: JobManagerOptions;
  private readonly file: string;
  private jobs: Job[] = [];
  private readonly sessions = new Map<string, RunningSession>();
  private readonly starting = new Set<string>();
  private readonly stopWhenStarted = new Set<string>();
  private timer: NodeJS.Timeout | null = null;

  constructor(options: JobManagerOptions) {
    this.o = options;
    this.file = join(options.dataDir, 'jobs.json');
    mkdirSync(join(options.dataDir, 'jobs'), { recursive: true });
    this.load();
  }

  private load(): void {
    if (!existsSync(this.file)) return;
    try {
      this.jobs = JSON.parse(readFileSync(this.file, 'utf8')) as Job[];
    } catch (err) {
      // Keep the damaged file for inspection and start empty rather than refusing to start.
      renameSync(this.file, `${this.file}.damaged-${Date.now()}`);
      this.jobs = [];
      return;
    }
    // Jobs that were running when the service stopped.
    for (const job of this.jobs.filter((j) => ACTIVE.includes(j.status))) {
      const wav = this.recordingPath(job.id);
      const bytes = existsSync(wav) ? statSync(wav).size : 0;
      job.endedAt = new Date().toISOString();
      if (bytes > 44 + 32000) {
        job.status = 'finished';
        job.endReason = 'interrupted';
        job.recording = { seconds: (bytes - 44) / 32000, bytes, tracks: job.recording?.tracks ?? 0 };
      } else {
        job.status = 'failed';
        job.endReason = 'interrupted';
        job.error = 'The bot service stopped during this meeting';
      }
    }
    this.save();
  }

  private save(): void {
    const tmp = `${this.file}.tmp`;
    writeFileSync(tmp, JSON.stringify(this.jobs, null, 1));
    renameSync(tmp, this.file);
  }

  dir(id: string): string {
    return join(this.o.dataDir, 'jobs', id);
  }

  recordingPath(id: string): string {
    return join(this.dir(id), 'recording.wav');
  }

  list(): Job[] {
    return [...this.jobs].sort((a, b) => b.startAt.localeCompare(a.startAt));
  }

  get(id: string): Job {
    const job = this.jobs.find((j) => j.id === id);
    if (!job) throw new JobError(404, 'No such bot');
    return job;
  }

  create(input: NewJob): Job {
    if (!input || typeof input.url !== 'string') throw new JobError(400, 'A meeting link is required');
    let parsed;
    try {
      parsed = parseMeetingUrl(input.url);
    } catch (err) {
      throw new JobError(400, (err as Error).message);
    }
    const now = Date.now();
    let startAt = now;
    if (input.startAt !== undefined && input.startAt !== null && input.startAt !== '') {
      const t = Date.parse(String(input.startAt));
      if (Number.isNaN(t)) throw new JobError(400, 'The start time is not a valid date');
      if (t > now + 366 * 24 * 3600_000) throw new JobError(400, 'The start time is too far ahead');
      startAt = Math.max(t, now);
    }
    const limits = { ...DEFAULT_LIMITS };
    if (input.maxMinutes !== undefined) limits.maxDurationMs = minutes(input.maxMinutes, 5, 12 * 60, 'maxMinutes');
    if (input.lobbyMinutes !== undefined) limits.lobbyTimeoutMs = minutes(input.lobbyMinutes, 1, 60, 'lobbyMinutes');
    const botName = clean(input.botName, 60) || this.o.defaultBotName;
    const job: Job = {
      id: randomUUID(),
      title: clean(input.title, 200) || defaultTitle(parsed.platform, startAt),
      url: parsed.url,
      platform: parsed.platform,
      botName,
      startAt: new Date(startAt).toISOString(),
      status: 'scheduled',
      createdAt: new Date(now).toISOString(),
      limits,
    };
    mkdirSync(this.dir(job.id), { recursive: true });
    this.jobs.push(job);
    this.save();
    this.tick();
    return job;
  }

  /** Cancels a scheduled bot, or makes a running one leave (its recording is kept). */
  stop(id: string): Job {
    const job = this.get(id);
    if (job.status === 'scheduled') {
      this.update(job, { status: 'cancelled', endedAt: new Date().toISOString(), endReason: 'stopped' });
    } else if (this.sessions.has(id)) {
      this.sessions.get(id)?.stop();
    } else if (this.starting.has(id)) {
      this.stopWhenStarted.add(id);
    }
    return job;
  }

  delete(id: string): void {
    const job = this.get(id);
    if (ACTIVE.includes(job.status) || this.starting.has(id)) throw new JobError(409, 'Stop the bot before deleting it');
    rmSync(this.dir(id), { recursive: true, force: true });
    this.jobs = this.jobs.filter((j) => j.id !== id);
    this.save();
  }

  startScheduler(intervalMs = 5000): void {
    this.timer = setInterval(() => this.tick(), intervalMs);
    this.timer.unref();
    this.tick();
  }

  /** Starts due jobs, within the concurrency limit. */
  tick(): void {
    const now = Date.now();
    const missedAfter = this.o.missedAfterMs ?? 30 * 60_000;
    for (const job of this.jobs) {
      if (job.status !== 'scheduled') continue;
      const due = Date.parse(job.startAt);
      if (due > now) continue;
      if (now - due > missedAfter) {
        this.update(job, { status: 'failed', endReason: 'missed', error: 'The bot service was not running at the meeting time', endedAt: new Date().toISOString() });
        continue;
      }
      if (this.sessions.size + this.starting.size >= this.o.maxConcurrent) break;
      void this.start(job);
    }
  }

  private async start(job: Job): Promise<void> {
    this.starting.add(job.id);
    this.update(job, { status: 'joining' });
    try {
      const session = await this.o.runner(job, this.dir(job.id), (u) => this.update(job, u));
      this.sessions.set(job.id, session);
      this.starting.delete(job.id);
      if (this.stopWhenStarted.delete(job.id)) session.stop();
      const result = await session.done;
      this.finish(job, result);
    } catch (err) {
      this.finish(job, { reason: 'error', error: (err as Error).message, recordedSeconds: 0 });
    } finally {
      this.starting.delete(job.id);
      this.stopWhenStarted.delete(job.id);
      this.sessions.delete(job.id);
      this.tick();
    }
  }

  private finish(job: Job, r: SessionResult): void {
    const wav = this.recordingPath(job.id);
    const bytes = existsSync(wav) ? statSync(wav).size : 0;
    const patch: Partial<Job> = { endedAt: new Date().toISOString(), endReason: r.reason, screenshot: r.screenshot };
    if (r.recordedSeconds >= 1) {
      patch.status = 'finished';
      patch.recording = { seconds: r.recordedSeconds, bytes, tracks: job.recording?.tracks ?? 0 };
      if (r.reason === 'error') patch.error = r.error;
    } else if (r.reason === 'stopped') {
      patch.status = 'cancelled';
    } else {
      patch.status = 'failed';
      patch.error = r.error || MESSAGES[r.reason] || 'The bot could not record this meeting';
    }
    this.update(job, patch);
  }

  private update(job: Job, patch: Partial<Job>): void {
    Object.assign(job, Object.fromEntries(Object.entries(patch).filter(([, v]) => v !== undefined)));
    this.save();
  }

  /** Makes every running bot leave and waits for them (service shutdown). */
  async shutdown(): Promise<void> {
    if (this.timer) clearInterval(this.timer);
    const running = [...this.sessions.values()];
    for (const s of running) s.stop();
    await Promise.allSettled(running.map((s) => s.done));
    // Let the `start` continuations record the results.
    await new Promise((r) => setImmediate(r));
  }
}

function minutes(v: unknown, min: number, max: number, name: string): number {
  const n = Number(v);
  if (!Number.isFinite(n) || n < min || n > max) throw new JobError(400, `${name} must be between ${min} and ${max}`);
  return Math.round(n * 60_000);
}

function clean(v: unknown, max: number): string {
  if (typeof v !== 'string') return '';
  // Control characters are removed; names are shown to other meeting participants.
  return v.replace(/[\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim().slice(0, max);
}

function defaultTitle(platform: PlatformId, at: number): string {
  const label = platform === 'google-meet' ? 'Google Meet' : 'Teams meeting';
  return `${label} ${new Date(at).toISOString().slice(0, 16).replace('T', ' ')} UTC`;
}
