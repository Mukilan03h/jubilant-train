// One bot in one meeting: open a fresh browser context, join, record while in the meeting, leave
// (FR-11.2 – FR-11.4). The session reports progress through `onUpdate`; it never throws.

import { appendFileSync } from 'node:fs';
import { join as joinPath } from 'node:path';
import type { Browser, BrowserContext, Page } from 'playwright';
import { platformFor, type MeetingState, type PlatformId } from './platforms/index.ts';
import { installCapture, startCapture } from './capture.ts';
import { WavWriter } from './wav.ts';

export const SAMPLE_RATE = 16000;
/** Peak level above which a block counts as sound (about -50 dBFS). */
const SOUND_PEAK = 0.003;

export type ActiveStatus = 'joining' | 'lobby' | 'recording';
export type EndReason = 'meeting-ended' | 'alone' | 'silence' | 'max-duration' | 'stopped' | 'removed' | 'denied' | 'lobby-timeout' | 'error' | 'page-closed';

export interface SessionLimits {
  lobbyTimeoutMs: number;
  aloneTimeoutMs: number;
  silenceTimeoutMs: number;
  maxDurationMs: number;
}

export interface SessionUpdate {
  status?: ActiveStatus;
  joinedAt?: string;
  recording?: { seconds: number; bytes: number; tracks: number };
}

export interface SessionResult {
  reason: EndReason;
  error?: string;
  recordedSeconds: number;
  screenshot?: string;
}

export interface SessionOptions {
  browser: Browser;
  platform: PlatformId;
  url: string;
  botName: string;
  dir: string;
  limits: SessionLimits;
  onUpdate: (update: SessionUpdate) => void;
  /** Interval of the state loop; tests shorten it. */
  pollMs?: number;
  /** Tests only: e.g. serve stand-in meeting pages with `context.route`. */
  prepareContext?: (context: BrowserContext) => Promise<void>;
}

export class MeetingSession {
  private readonly o: SessionOptions;
  private stopRequested = false;
  private wav: WavWriter | null = null;
  private tracks = 0;
  private lastSoundAt = Date.now();
  private lastReport = 0;
  private readonly logFile: string;

  constructor(options: SessionOptions) {
    this.o = options;
    this.logFile = joinPath(options.dir, 'log.txt');
  }

  log(message: string): void {
    const line = `${new Date().toISOString()} ${message}\n`;
    try {
      appendFileSync(this.logFile, line);
    } catch {
      // The job folder may have been deleted; logging must not stop the bot.
    }
  }

  /** Asks the bot to leave. The running `run()` finishes with reason "stopped". */
  stop(): void {
    this.stopRequested = true;
  }

  async run(): Promise<SessionResult> {
    const platform = platformFor(this.o.platform);
    let context: BrowserContext | null = null;
    let page: Page | null = null;
    let result: SessionResult;
    try {
      context = await this.o.browser.newContext({
        locale: 'en-US',
        extraHTTPHeaders: { 'Accept-Language': 'en-US,en;q=0.9' },
        userAgent: desktopUserAgent(this.o.browser.version()),
        viewport: { width: 1280, height: 800 },
        permissions: ['microphone', 'camera'],
      });
      // A step that waits on a vanished element must not stall the bot for Playwright's default 30 s.
      context.setDefaultTimeout(10_000);
      await this.o.prepareContext?.(context);
      await installCapture(context, () => page, {
        onPcm: (pcm, peak) => this.onPcm(pcm, peak),
        onEvent: (e) => this.onPageEvent(e),
      });
      page = await context.newPage();
      this.o.onUpdate({ status: 'joining' });
      this.log(`opening ${platform.label}`);
      await page.goto(this.o.url, { waitUntil: 'domcontentloaded', timeout: 60_000 });
      if (this.stopRequested) {
        result = { reason: 'stopped', recordedSeconds: 0 };
      } else {
        await platform.join(page, { botName: this.o.botName, log: (m) => this.log(m) });
        result = await this.watch(page);
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.log(`error: ${message}`);
      result = { reason: 'error', error: message, recordedSeconds: this.wav?.seconds ?? 0 };
      result.screenshot = await this.screenshot(page);
    }
    try {
      if (page && !page.isClosed() && ['stopped', 'alone', 'silence', 'max-duration'].includes(result.reason)) {
        await platform.leave(page);
        await page.waitForTimeout(1000);
      }
    } catch {
      // Closing the context below leaves the meeting anyway.
    }
    await context?.close().catch(() => {});
    return this.finish(result);
  }

  private finish(result: SessionResult): SessionResult {
    this.wav?.close();
    result.recordedSeconds = this.wav?.seconds ?? 0;
    this.log(`finished: ${result.reason}${result.error ? ` (${result.error})` : ''}, ${result.recordedSeconds.toFixed(1)} s recorded`);
    return result;
  }

  private async watch(page: Page): Promise<SessionResult> {
    const platform = platformFor(this.o.platform);
    const { lobbyTimeoutMs, aloneTimeoutMs, silenceTimeoutMs, maxDurationMs } = this.o.limits;
    const poll = this.o.pollMs ?? 1000;
    const askedAt = Date.now();
    let joinedAt = 0;
    let aloneSince = 0;
    let last: MeetingState | null = null;
    let closed = false;
    page.once('close', () => (closed = true));
    page.once('crash', () => (closed = true));

    for (;;) {
      if (closed) return { reason: 'page-closed', recordedSeconds: 0 };
      if (this.stopRequested) return { reason: 'stopped', recordedSeconds: 0 };
      const state = await platform.state(page).catch((): MeetingState => 'unknown');
      if (state !== last) {
        this.log(`state: ${state}`);
        last = state;
      }
      const now = Date.now();
      if (state === 'removed') return { reason: 'removed', recordedSeconds: 0 };
      if (state === 'denied') return { reason: 'denied', recordedSeconds: 0 };
      if (state === 'unreachable') {
        return { reason: 'error', error: 'Could not connect to the meeting. Check that the link is correct and the meeting has not expired.', recordedSeconds: 0, screenshot: await this.screenshot(page) };
      }
      if (state === 'ended') return { reason: joinedAt ? 'meeting-ended' : 'denied', recordedSeconds: 0 };

      if (!joinedAt) {
        if (state === 'in-meeting') {
          joinedAt = now;
          this.lastSoundAt = now;
          await startCapture(page).catch(() => {});
          this.o.onUpdate({ status: 'recording', joinedAt: new Date(now).toISOString() });
          this.log('admitted: recording');
        } else {
          if (state === 'lobby') this.o.onUpdate({ status: 'lobby' });
          if (now - askedAt > lobbyTimeoutMs) {
            return { reason: 'lobby-timeout', recordedSeconds: 0, screenshot: await this.screenshot(page) };
          }
        }
      } else {
        if (now - joinedAt > maxDurationMs) return { reason: 'max-duration', recordedSeconds: 0 };
        if (now - this.lastSoundAt > silenceTimeoutMs) return { reason: 'silence', recordedSeconds: 0 };
        if (await platform.isAlone(page).catch(() => false)) {
          aloneSince ||= now;
          if (now - aloneSince > aloneTimeoutMs) return { reason: 'alone', recordedSeconds: 0 };
        } else {
          aloneSince = 0;
        }
      }
      await page.waitForTimeout(poll).catch(() => (closed = true));
    }
  }

  private onPcm(pcm: Buffer, peak: number): void {
    if (!this.wav) {
      this.wav = new WavWriter(joinPath(this.o.dir, 'recording.wav'), SAMPLE_RATE);
      this.log('recording.wav opened');
    }
    this.wav.write(pcm);
    if (peak > SOUND_PEAK) this.lastSoundAt = Date.now();
    const now = Date.now();
    if (now - this.lastReport >= 2000) {
      this.lastReport = now;
      this.o.onUpdate({ recording: { seconds: this.wav.seconds, bytes: this.wav.bytes, tracks: this.tracks } });
    }
  }

  private onPageEvent(e: { type: string; count?: number; error?: string; sampleRate?: number }): void {
    if (typeof e.count === 'number') this.tracks = e.count;
    if (e.type === 'capture-error') this.log(`capture error: ${e.error}`);
    else if (e.type === 'capture-started') this.log(`capture started at ${e.sampleRate} Hz`);
    else if (e.type === 'track-added' || e.type === 'track-ended') this.log(`${e.type}: ${e.count} incoming audio track(s)`);
  }

  private async screenshot(page: Page | null): Promise<string | undefined> {
    if (!page || page.isClosed()) return undefined;
    const file = joinPath(this.o.dir, 'failure.png');
    try {
      await page.screenshot({ path: file, timeout: 5000 });
      return 'failure.png';
    } catch {
      return undefined;
    }
  }
}

/** A normal desktop Chrome user agent: meeting sites refuse or degrade "HeadlessChrome". */
export function desktopUserAgent(version: string): string {
  const os =
    process.platform === 'darwin'
      ? 'Macintosh; Intel Mac OS X 10_15_7'
      : process.platform === 'win32'
        ? 'Windows NT 10.0; Win64; x64'
        : 'X11; Linux x86_64';
  const major = version.split('.')[0] || '140';
  return `Mozilla/5.0 (${os}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${major}.0.0.0 Safari/537.36`;
}
