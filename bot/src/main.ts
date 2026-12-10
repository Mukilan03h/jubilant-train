#!/usr/bin/env node
// Meetily meeting bot service. Runs on the owner's machine; see docs/MEETING_BOT.md.
//
//   node src/main.ts [--port 8787] [--host 127.0.0.1] [--data-dir DIR] [--headed] [--max-concurrent 2]
//                    [--bot-name "Meetily Notetaker"]
//
// The access token is in <data-dir>/token (created on first start) and is printed at startup.

import { randomBytes } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { chromium, type Browser } from 'playwright';
import { JobManager, type SessionRunner } from './jobs.ts';
import { createApi, VERSION } from './server.ts';
import { MeetingSession } from './session.ts';
import { wavHeader } from './wav.ts';
import { AUDIO_ARGS, browserEnv } from './browser.ts';

const { values } = parseArgs({
  options: {
    port: { type: 'string', default: process.env.MEETILY_BOT_PORT ?? '8787' },
    host: { type: 'string', default: process.env.MEETILY_BOT_HOST ?? '127.0.0.1' },
    'data-dir': { type: 'string', default: process.env.MEETILY_BOT_DATA ?? join(homedir(), '.meetily-bot') },
    headed: { type: 'boolean', default: false },
    'max-concurrent': { type: 'string', default: '2' },
    'bot-name': { type: 'string', default: 'Meetily Notetaker' },
  },
});

const dataDir = values['data-dir'];
mkdirSync(dataDir, { recursive: true, mode: 0o700 });
const port = Number(values.port);
const maxConcurrent = Number(values['max-concurrent']);
if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('--port must be 1-65535');
if (!Number.isInteger(maxConcurrent) || maxConcurrent < 1 || maxConcurrent > 8) throw new Error('--max-concurrent must be 1-8');

const tokenFile = join(dataDir, 'token');
if (!existsSync(tokenFile)) {
  writeFileSync(tokenFile, randomBytes(32).toString('hex'), { mode: 0o600 });
}
chmodSync(tokenFile, 0o600);
const token = readFileSync(tokenFile, 'utf8').trim();

// The bot's microphone is a silent file: nothing the bot "says" can reach the meeting.
const silence = join(dataDir, 'silence.wav');
if (!existsSync(silence)) writeFileSync(silence, Buffer.concat([wavHeader(16000, 32000), Buffer.alloc(32000)]));

let browser: Browser | null = null;
let launching: Promise<Browser> | null = null;
async function getBrowser(): Promise<Browser> {
  if (browser?.isConnected()) return browser;
  launching ??= chromium
    .launch({
      headless: !values.headed,
      env: browserEnv(),
      args: [
        '--use-fake-ui-for-media-stream',
        '--use-fake-device-for-media-stream',
        `--use-file-for-fake-audio-capture=${silence}`,
        ...AUDIO_ARGS,
        '--disable-blink-features=AutomationControlled',
      ],
    })
    .then((b) => {
      browser = b;
      b.on('disconnected', () => (browser = null));
      return b;
    })
    .finally(() => (launching = null));
  return launching;
}

const runner: SessionRunner = async (job, dir, onUpdate) => {
  const session = new MeetingSession({
    browser: await getBrowser(),
    platform: job.platform,
    url: job.url,
    botName: job.botName,
    dir,
    limits: job.limits,
    onUpdate,
  });
  return { stop: () => session.stop(), done: session.run() };
};

const jobs = new JobManager({ dataDir, runner, maxConcurrent, defaultBotName: values['bot-name'] });
jobs.startScheduler();
const server = createApi(jobs, token);
server.listen(port, values.host, () => {
  console.log(`Meetily bot ${VERSION} listening on http://${values.host}:${port}`);
  console.log(`Data folder: ${dataDir}`);
  console.log(`Access token (Meetily > Meeting Bot; found automatically on this machine): ${token}`);
  if (values.host !== '127.0.0.1' && values.host !== 'localhost' && values.host !== '::1') {
    console.warn('Warning: listening beyond this machine. Anyone on the network with the token can control the bot.');
  }
});

let stopping = false;
async function shutdown(signal: string): Promise<void> {
  if (stopping) return;
  stopping = true;
  console.log(`${signal}: leaving meetings and saving recordings…`);
  server.close();
  await jobs.shutdown();
  await browser?.close().catch(() => {});
  process.exit(0);
}
process.on('SIGINT', () => void shutdown('SIGINT'));
process.on('SIGTERM', () => void shutdown('SIGTERM'));
