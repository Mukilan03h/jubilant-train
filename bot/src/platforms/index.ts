// Meeting platforms the bot can join (FR-11.2).

import type { Page } from 'playwright';
import { meet } from './meet.ts';
import { teams } from './teams.ts';

export type PlatformId = 'google-meet' | 'teams';

/** What the meeting page shows right now. `unreachable`: the site could not connect the bot (bad or expired link). */
export type MeetingState = 'prejoin' | 'lobby' | 'in-meeting' | 'denied' | 'removed' | 'ended' | 'unreachable' | 'unknown';

export interface JoinOptions {
  botName: string;
  log: (message: string) => void;
}

export interface Platform {
  id: PlatformId;
  label: string;
  /** Fills in the name, turns camera and microphone off, and asks to join. Returns when the request is sent. */
  join(page: Page, options: JoinOptions): Promise<void>;
  state(page: Page): Promise<MeetingState>;
  /** True when the page says nobody else is in the meeting. */
  isAlone(page: Page): Promise<boolean>;
  leave(page: Page): Promise<void>;
}

const MEET_CODE = /^\/[a-z]{3}-[a-z]{4}-[a-z]{3}$/;
const TEAMS_HOSTS = new Set(['teams.microsoft.com', 'teams.live.com', 'teams.cloud.microsoft']);

export class MeetingUrlError extends Error {}

/** Checks a meeting link and returns its platform and a cleaned URL. Only https links of known hosts. */
export function parseMeetingUrl(raw: string): { platform: PlatformId; url: string } {
  let u: URL;
  try {
    u = new URL(raw.trim());
  } catch {
    throw new MeetingUrlError('This is not a valid link');
  }
  if (u.protocol !== 'https:') throw new MeetingUrlError('Meeting links must start with https://');
  if (u.username || u.password || u.port) throw new MeetingUrlError('This meeting link is not supported');
  const host = u.hostname.toLowerCase();
  if (host === 'meet.google.com') {
    if (!MEET_CODE.test(u.pathname)) throw new MeetingUrlError('Google Meet links look like https://meet.google.com/abc-defg-hij');
    // Drop tracking parameters; keep authuser/hs that Meet itself may need.
    const clean = new URL(`https://meet.google.com${u.pathname}`);
    for (const key of ['authuser', 'hs']) {
      const v = u.searchParams.get(key);
      if (v) clean.searchParams.set(key, v);
    }
    return { platform: 'google-meet', url: clean.toString() };
  }
  if (TEAMS_HOSTS.has(host)) {
    const path = u.pathname.toLowerCase();
    if (!(path.startsWith('/l/meetup-join/') || path.startsWith('/meet/') || path.startsWith('/v2/') || path.startsWith('/dl/launcher/'))) {
      throw new MeetingUrlError('Use the "Join the meeting" link from the Teams invitation');
    }
    return { platform: 'teams', url: u.toString() };
  }
  throw new MeetingUrlError('Only Google Meet and Microsoft Teams links are supported');
}

export function platformFor(id: PlatformId): Platform {
  return id === 'google-meet' ? meet : teams;
}
