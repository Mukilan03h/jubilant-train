import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { WavWriter } from '../src/wav.ts';

test('header is valid while writing and after closing', () => {
  const dir = mkdtempSync(join(tmpdir(), 'wav-'));
  try {
    const file = join(dir, 'a.wav');
    const w = new WavWriter(file, 16000);
    const block = Buffer.alloc(8000, 1);
    w.write(block); // first write rewrites the header
    let b = readFileSync(file);
    assert.equal(b.readUInt32LE(40), 8000, 'readable mid-recording');
    w.write(block);
    w.write(Buffer.alloc(3)); // odd byte dropped
    assert.equal(w.seconds, 8001 / 16000);
    w.close();
    b = readFileSync(file);
    assert.equal(b.length, 44 + 16002);
    assert.equal(b.readUInt32LE(4), 36 + 16002);
    assert.equal(b.readUInt32LE(40), 16002);
    assert.equal(b.readUInt16LE(22), 1);
    assert.equal(b.readUInt32LE(28), 32000);
    assert.throws(() => w.write(block));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
