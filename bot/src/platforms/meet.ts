// Google Meet as a guest (FR-11.2). The host must admit the bot. Matched by visible text and ARIA labels
// as of the Meet web client in 2026; if Google changes them, adjust the patterns here.

import type { Page } from 'playwright';
import type { JoinOptions, MeetingState, Platform } from './index.ts';
import { clickIfVisible, dismissPopups, firstVisible, textVisible, waitForAny } from './ui.ts';

const JOIN_BUTTON = /^(ask to join|join now|join anyway|switch here)$/i;
const LEAVE_BUTTON = /leave call/i;

const DENIED = [
  /you can.t join this (video )?call/i,
  /someone in the call denied your request/i,
  /your request to join was (denied|declined)/i,
  /no one responded to your request/i,
];
const REMOVED = [/you.ve been removed from the (meeting|call)/i, /someone has removed you/i];
const ENDED = [/you left the meeting/i, /the call has ended/i, /this call has ended/i, /return to home screen/i, /meeting has ended/i];
const INVALID = [/check your meeting code/i, /this meeting code (has expired|is invalid)/i, /meeting code.*(expired|not found)/i];
const LOBBY = [/asking to join/i, /you.ll join the call when someone lets you in/i, /please wait until a meeting host brings you into the call/i];
const ALONE = [/you.re the only one here/i, /no one else is here/i];

async function state(page: Page): Promise<MeetingState> {
  if (await textVisible(page, REMOVED)) return 'removed';
  if (await textVisible(page, DENIED)) return 'denied';
  if (await textVisible(page, INVALID)) return 'unreachable';
  if (await textVisible(page, ENDED)) return 'ended';
  if (await firstVisible([page.getByRole('button', { name: LEAVE_BUTTON })])) return 'in-meeting';
  if (await textVisible(page, LOBBY)) return 'lobby';
  if (await firstVisible([page.getByRole('button', { name: JOIN_BUTTON })])) return 'prejoin';
  return 'unknown';
}

async function join(page: Page, { botName, log }: JoinOptions): Promise<void> {
  const nameInput = [page.getByPlaceholder(/your name/i), page.getByLabel(/your name/i), page.getByRole('textbox', { name: /name/i })];
  const joinButton = page.getByRole('button', { name: JOIN_BUTTON });
  const refused = DENIED.map((d) => page.getByText(d));
  const invalid = INVALID.map((d) => page.getByText(d));
  const found = await waitForAny(page, [...nameInput, joinButton, ...refused, ...invalid], 60_000);
  if (found < 0) throw new Error('Google Meet did not show its join screen (the page may be blocked or changed)');
  if (found > nameInput.length + refused.length) throw new Error('This Google Meet link is not valid or has expired');
  if (found > nameInput.length) throw new Error('Google Meet refused the bot before it could ask to join');
  await dismissPopups(page);

  const input = await firstVisible(nameInput);
  if (input) {
    await input.fill(botName);
    log('Meet: name entered');
  } else {
    log('Meet: no name field (signed-in profile?)');
  }
  // Microphone and camera off. Labels include the shortcut, e.g. "Turn off microphone (ctrl + d)".
  if (await clickIfVisible([page.getByRole('button', { name: /turn off microphone/i })])) log('Meet: microphone off');
  if (await clickIfVisible([page.getByRole('button', { name: /turn off camera/i })])) log('Meet: camera off');

  const button = await firstVisible([joinButton]);
  if (!button) throw new Error('Google Meet join button not found');
  // Wait for the button to enable (it is disabled until a name is typed).
  for (let i = 0; i < 20 && !(await button.isEnabled({ timeout: 1000 }).catch(() => false)); i++) await page.waitForTimeout(250);
  // Read the label first: the button disappears once clicked.
  const label = ((await button.textContent({ timeout: 2000 }).catch(() => '')) ?? '').trim() || 'join';
  await button.click({ timeout: 10_000 });
  log(`Meet: clicked "${label}"`);
}

async function isAlone(page: Page): Promise<boolean> {
  return textVisible(page, ALONE);
}

async function leave(page: Page): Promise<void> {
  await clickIfVisible([page.getByRole('button', { name: LEAVE_BUTTON })]);
}

export const meet: Platform = { id: 'google-meet', label: 'Google Meet', join, state, isAlone, leave };
