// Small helpers for driving meeting pages by visible text and ARIA labels.

import type { Locator, Page } from 'playwright';

/** First locator that is visible now, or null. */
export async function firstVisible(locators: Locator[]): Promise<Locator | null> {
  for (const l of locators) {
    const first = l.first();
    if (await first.isVisible().catch(() => false)) return first;
  }
  return null;
}

/** Waits until one of the locators is visible; returns its index, or -1 on timeout. */
export async function waitForAny(page: Page, locators: Locator[], timeoutMs: number): Promise<number> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    for (let i = 0; i < locators.length; i++) {
      if (await locators[i].first().isVisible().catch(() => false)) return i;
    }
    await page.waitForTimeout(250);
  }
  return -1;
}

/** Clicks the first visible locator. Returns false if none is visible. */
export async function clickIfVisible(locators: Locator[]): Promise<boolean> {
  const l = await firstVisible(locators);
  if (!l) return false;
  await l.click({ timeout: 5000 }).catch(() => {});
  return true;
}

/** Any of the texts is visible on the page (case-insensitive regular expressions). */
export async function textVisible(page: Page, patterns: RegExp[]): Promise<boolean> {
  return (await firstVisible(patterns.map((p) => page.getByText(p)))) !== null;
}

/** Dismisses cookie banners and tip pop-ups that cover the join controls. */
export async function dismissPopups(page: Page): Promise<void> {
  await clickIfVisible([
    page.getByRole('button', { name: /^(got it|dismiss|close|ok|no thanks|accept all|reject all)$/i }),
  ]);
}
