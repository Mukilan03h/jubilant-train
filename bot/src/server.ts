// Local HTTP API (FR-11.1, FR-11.5). Every route except /health needs `Authorization: Bearer <token>`.
//
//   GET    /health                 service name and version
//   GET    /jobs                   all bots, newest first
//   POST   /jobs                   {url, title?, startAt?, botName?, maxMinutes?, lobbyMinutes?}
//   GET    /jobs/:id
//   POST   /jobs/:id/stop          cancel a scheduled bot, or make a running one leave
//   DELETE /jobs/:id               delete a bot that is not running, with its files
//   GET    /jobs/:id/recording     the WAV (finished bots only)
//   GET    /jobs/:id/screenshot    the page when joining failed, if captured

import { timingSafeEqual } from 'node:crypto';
import { createReadStream, existsSync, statSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { join } from 'node:path';
import { JobError, type JobManager } from './jobs.ts';

export const VERSION = '0.1.0';
const MAX_BODY = 16 * 1024;

export function createApi(jobs: JobManager, token: string): Server {
  const expected = Buffer.from(`Bearer ${token}`);
  return createServer((req, res) => {
    handle(req, res).catch((err) => {
      const status = err instanceof JobError ? err.status : 500;
      if (status === 500) console.error('bot API error:', err);
      send(res, status, { error: status === 500 ? 'Internal error' : (err as Error).message });
    });
  });

  async function handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(req.url ?? '/', 'http://localhost');
    const parts = url.pathname.split('/').filter(Boolean);
    const method = req.method ?? 'GET';

    if (method === 'GET' && url.pathname === '/health') return send(res, 200, { ok: true, service: 'meetily-bot', version: VERSION });

    const auth = Buffer.from(req.headers.authorization ?? '');
    if (auth.length !== expected.length || !timingSafeEqual(auth, expected)) {
      return send(res, 401, { error: 'Missing or wrong access token' });
    }

    if (parts[0] !== 'jobs' || parts.length > 3) return send(res, 404, { error: 'Not found' });
    if (parts.length === 1) {
      if (method === 'GET') return send(res, 200, { jobs: jobs.list() });
      if (method === 'POST') return send(res, 201, jobs.create(await readJson(req)));
      return send(res, 405, { error: 'Method not allowed' });
    }
    const id = parts[1];
    if (!/^[0-9a-f-]{36}$/.test(id)) return send(res, 404, { error: 'No such bot' });
    const action = parts[2];
    if (!action) {
      if (method === 'GET') return send(res, 200, jobs.get(id));
      if (method === 'DELETE') {
        jobs.delete(id);
        res.writeHead(204).end();
        return;
      }
    } else if (action === 'stop' && method === 'POST') {
      return send(res, 200, jobs.stop(id));
    } else if (action === 'recording' && method === 'GET') {
      const job = jobs.get(id);
      if (job.status !== 'finished') throw new JobError(409, 'This bot has no finished recording');
      return sendFile(res, jobs.recordingPath(id), 'audio/wav', `${id}.wav`);
    } else if (action === 'screenshot' && method === 'GET') {
      const job = jobs.get(id);
      if (!job.screenshot) throw new JobError(404, 'No screenshot');
      return sendFile(res, join(jobs.dir(id), job.screenshot), 'image/png');
    }
    return send(res, 405, { error: 'Method not allowed' });
  }
}

function send(res: ServerResponse, status: number, body: unknown): void {
  if (res.headersSent) return void res.end();
  const data = Buffer.from(JSON.stringify(body));
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': data.length, 'cache-control': 'no-store' });
  res.end(data);
}

function sendFile(res: ServerResponse, file: string, type: string, name?: string): void {
  if (!existsSync(file)) return send(res, 404, { error: 'File not found' });
  const headers: Record<string, string | number> = { 'content-type': type, 'content-length': statSync(file).size, 'cache-control': 'no-store' };
  if (name) headers['content-disposition'] = `attachment; filename="${name}"`;
  res.writeHead(200, headers);
  createReadStream(file).pipe(res);
}

async function readJson(req: IncomingMessage): Promise<any> {
  if (!/^application\/json\b/i.test(req.headers['content-type'] ?? '')) throw new JobError(415, 'Send JSON');
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += (chunk as Buffer).length;
    if (size > MAX_BODY) throw new JobError(413, 'Request too large');
    chunks.push(chunk as Buffer);
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } catch {
    throw new JobError(400, 'Invalid JSON');
  }
}
