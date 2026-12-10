// Wires the in-page capture script (page/capture.js) to Node (FR-11.4).

import { fileURLToPath } from 'node:url';
import type { BrowserContext, Page } from 'playwright';

const CAPTURE_SCRIPT = fileURLToPath(new URL('./page/capture.js', import.meta.url));

export interface CaptureHandlers {
  /** 16 kHz mono little-endian 16-bit PCM, about 250 ms per block, and the block's peak level (0–1). */
  onPcm(pcm: Buffer, peak: number): void;
  onEvent(event: { type: string; count?: number; error?: string; sampleRate?: number }): void;
}

/** Installs the capture script and bindings on a context. Only the main frame of `page()` is accepted. */
export async function installCapture(context: BrowserContext, page: () => Page | null, handlers: CaptureHandlers): Promise<void> {
  await context.addInitScript({ path: CAPTURE_SCRIPT });
  await context.exposeBinding('__meetilyPcm', (source, b64: unknown, peak: unknown) => {
    const p = page();
    if (!p || source.page !== p || source.frame !== p.mainFrame() || typeof b64 !== 'string') return;
    handlers.onPcm(Buffer.from(b64, 'base64'), typeof peak === 'number' ? peak : 0);
  });
  await context.exposeBinding('__meetilyEvent', (source, json: unknown) => {
    if (source.page !== page() || typeof json !== 'string') return;
    try {
      handlers.onEvent(JSON.parse(json));
    } catch {
      // Ignore malformed events from the page.
    }
  });
}

/** Starts the recording clock (called once the bot is in the meeting). */
export async function startCapture(page: Page): Promise<void> {
  await page.evaluate(() => (window as unknown as { __meetilyStartCapture?: () => void }).__meetilyStartCapture?.());
}
