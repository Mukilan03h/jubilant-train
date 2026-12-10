// Incremental 16-bit PCM mono WAV writer (FR-11.4). The header is rewritten about once a second, so a
// crash or power loss leaves a playable file with at most a second missing from its length fields.

import { closeSync, fsyncSync, openSync, writeSync } from 'node:fs';

const HEADER_BYTES = 44;

export function wavHeader(sampleRate: number, dataBytes: number): Buffer {
  const h = Buffer.alloc(HEADER_BYTES);
  h.write('RIFF', 0, 'ascii');
  h.writeUInt32LE(36 + dataBytes, 4);
  h.write('WAVE', 8, 'ascii');
  h.write('fmt ', 12, 'ascii');
  h.writeUInt32LE(16, 16); // PCM chunk size
  h.writeUInt16LE(1, 20); // PCM
  h.writeUInt16LE(1, 22); // mono
  h.writeUInt32LE(sampleRate, 24);
  h.writeUInt32LE(sampleRate * 2, 28); // byte rate
  h.writeUInt16LE(2, 32); // block align
  h.writeUInt16LE(16, 34); // bits per sample
  h.write('data', 36, 'ascii');
  h.writeUInt32LE(dataBytes, 40);
  return h;
}

export class WavWriter {
  readonly path: string;
  readonly sampleRate: number;
  private fd: number | null;
  private dataBytes = 0;
  private lastHeaderAt = 0;

  constructor(path: string, sampleRate: number) {
    this.path = path;
    this.sampleRate = sampleRate;
    this.fd = openSync(path, 'w');
    writeSync(this.fd, wavHeader(sampleRate, 0), 0, HEADER_BYTES, 0);
  }

  get seconds(): number {
    return this.dataBytes / 2 / this.sampleRate;
  }

  get bytes(): number {
    return HEADER_BYTES + this.dataBytes;
  }

  /** Appends little-endian 16-bit samples. */
  write(pcm: Buffer): void {
    if (this.fd === null) throw new Error('WAV file is closed');
    const even = pcm.length - (pcm.length % 2);
    if (even === 0) return;
    writeSync(this.fd, pcm, 0, even, HEADER_BYTES + this.dataBytes);
    this.dataBytes += even;
    const now = Date.now();
    if (now - this.lastHeaderAt >= 1000) {
      this.rewriteHeader();
      this.lastHeaderAt = now;
    }
  }

  private rewriteHeader(): void {
    if (this.fd === null) return;
    writeSync(this.fd, wavHeader(this.sampleRate, this.dataBytes), 0, HEADER_BYTES, 0);
  }

  close(): void {
    if (this.fd === null) return;
    this.rewriteHeader();
    fsyncSync(this.fd);
    closeSync(this.fd);
    this.fd = null;
  }
}
