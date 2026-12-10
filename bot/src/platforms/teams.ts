// Microsoft Teams as an anonymous guest in the browser (FR-11.2). The bot waits in the lobby until someone
// admits it. Matched by visible text and ARIA labels as of the Teams web client in 2026; if Microsoft changes
// them, adjust the patterns here.

import type { Page } from 'playwright';
import type { JoinOptions, MeetingState, Platform } from './index.ts';
import { clickIfVisible, dismissPopups, firstVisible, textVisible, waitForAny } from './ui.ts';

const CONTINUE_IN_BROWSER = /^(continue on this browser|join on the web instead|use the web app instead)$/i;
const JOIN_BUTTON = /^join now$/i;
const LEAVE_BUTTON = /^(leave|hang up)$/i;

const DENIED = [
  /you.ve been denied access/i,
  /denied access to the meeting/i,
  /no one let you in/i,
  /your request to join wasn.t answered/i,
  /anonymous users can.t join/i,
  /you can.t join this meeting/i,
];
const UNREACHABLE = [/sorry, we couldn.t connect you/i, /we couldn.t find this meeting/i, /this meeting link is (invalid|expired)/i];
const REMOVED = [/you.ve been removed from this meeting/i, /someone removed you from the meeting/i];
const ENDED = [/the meeting has ended/i, /you left the meeting/i, /meeting ended/i, /thanks for joining/i];
const LOBBY = [/someone in the meeting should let you in soon/i, /we.ve let people in the meeting know you.re waiting/i, /waiting to be admitted/i];
const ALONE = [/you.re the only one here/i, /waiting for others to join/i];

async function state(page: Page): Promise<MeetingState> {
  if (await textVisible(page, REMOVED)) return 'removed';
  if (await textVisible(page, DENIED)) return 'denied';
  if (await textVisible(page, UNREACHABLE)) return 'unreachable';
  if (await textVisible(page, ENDED)) return 'ended';
  if (await firstVisible([page.locator('#hangup-button'), page.getByRole('button', { name: LEAVE_BUTTON })])) return 'in-meeting';
  if (await textVisible(page, LOBBY)) return 'lobby';
  if (await firstVisible([page.getByRole('button', { name: JOIN_BUTTON })])) return 'prejoin';
  return 'unknown';
}

async function join(page: Page, { botName, log }: JoinOptions): Promise<void> {
  const inBrowser = [page.getByRole('button', { name: CONTINUE_IN_BROWSER }), page.getByRole('link', { name: CONTINUE_IN_BROWSER })];
  const nameInput = [page.getByPlaceholder(/type your name|enter (your )?name/i), page.getByLabel(/type your name|your name/i)];
  const joinButton = page.getByRole('button', { name: JOIN_BUTTON });

  // The launcher page ("How do you want to join?") comes first unless the link opens the web client directly.
  const first = await waitForAny(page, [...inBrowser, ...nameInput, joinButton, ...DENIED.map((d) => page.getByText(d))], 60_000);
  if (first < 0) throw new Error('Teams did not show its join screen (the page may be blocked or changed)');
  if (first > inBrowser.length + nameInput.length) throw new Error('Teams refused the bot before it could ask to join');
  if (first < inBrowser.length) {
    await clickIfVisible(inBrowser);
    log('Teams: continue in browser');
  }

  const ready = await waitForAny(page, [...nameInput, joinButton], 90_000);
  if (ready < 0) throw new Error('Teams did not show the pre-join screen');
  await dismissPopups(page);

  const input = await firstVisible(nameInput);
  if (input) {
    await input.fill(botName);
    log('Teams: name entered');
  }
  // Pre-join switches (2026 web client): input[role=switch] named "Turn camera off (Ctrl+Shift+O)" and
  // "Mute mic (Ctrl+Shift+M)", checked while the camera / microphone is on. Never touch "Turn speaker off".
  const switches: Array<[string, RegExp, string]> = [
    ['camera', /turn camera off|^camera$/i, '[data-tid="toggle-video"] [role="switch"]'],
    ['microphone', /mute mic|turn off mic|^microphone$/i, '[data-tid="toggle-mute"] [role="switch"]'],
  ];
  for (const [label, name, css] of switches) {
    const toggle = await firstVisible([page.getByRole('switch', { name }), page.locator(css)]);
    if (!toggle) {
      log(`Teams: no ${label} switch found`);
      continue;
    }
    if ((await toggle.getAttribute('aria-checked', { timeout: 2000 }).catch(() => null)) === 'true' || (await toggle.isChecked({ timeout: 2000 }).catch(() => false))) {
      await toggle.click({ timeout: 5000 }).catch(() => {});
      log(`Teams: ${label} off`);
    }
  }
  // Do not choose "Don't use audio": the bot must receive the meeting's audio.
  const button = await firstVisible([joinButton]);
  if (!button) throw new Error('Teams "Join now" button not found');
  for (let i = 0; i < 20 && !(await button.isEnabled({ timeout: 1000 }).catch(() => false)); i++) await page.waitForTimeout(250);
  await button.click({ timeout: 10_000 });
  log('Teams: clicked "Join now"');
}

async function isAlone(page: Page): Promise<boolean> {
  return textVisible(page, ALONE);
}

async function leave(page: Page): Promise<void> {
  await clickIfVisible([page.locator('#hangup-button'), page.getByRole('button', { name: LEAVE_BUTTON })]);
}

export const teams: Platform = { id: 'teams', label: 'Microsoft Teams', join, state, isAlone, leave };
