// Types and display helpers for the Meeting Bot screen (FR-11.5, FR-11.6).

export interface BotSettings {
  baseUrl: string;
  hasToken: boolean;
  tokenSource: 'saved' | 'bot-folder' | 'none';
  autoImport: boolean;
}

export type BotStatus = 'scheduled' | 'joining' | 'lobby' | 'recording' | 'finished' | 'failed' | 'cancelled';

export interface BotJob {
  id: string;
  title: string;
  url: string;
  platform: 'google-meet' | 'teams';
  botName: string;
  startAt: string;
  status: BotStatus;
  createdAt: string;
  joinedAt?: string;
  endedAt?: string;
  endReason?: string;
  error?: string;
  recording?: { seconds: number; bytes: number; tracks: number };
  meetingId?: string | null;
  importAttempts: number;
  importError?: string | null;
}

const END_REASONS: Record<string, string> = {
  stopped: 'Stopped',
  alone: 'Left when everyone else had gone',
  'meeting-ended': 'The meeting ended',
  'page-closed': 'The meeting page closed unexpectedly',
  error: 'Stopped after an error',
  removed: 'Removed from the meeting',
  silence: 'Left after a long silence',
  'max-duration': 'Reached the longest recording time',
  interrupted: 'The bot service stopped during the meeting; the recording so far was kept',
  missed: 'Missed: the bot service was not running at the start time',
  denied: 'Not admitted to the meeting',
  'lobby-timeout': 'Nobody admitted the bot in time',
};

export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  return h > 0 ? `${h}h ${m}m` : m > 0 ? `${m}m ${r}s` : `${r}s`;
}

export function describeJob(job: BotJob): { label: string; detail?: string; tone: 'normal' | 'live' | 'error' } {
  const reason = job.endReason ? END_REASONS[job.endReason] ?? job.endReason : undefined;
  switch (job.status) {
    case 'scheduled':
      return { label: 'Scheduled', tone: 'normal' };
    case 'joining':
      return { label: 'Joining…', tone: 'live' };
    case 'lobby':
      return { label: 'Waiting to be admitted', tone: 'live' };
    case 'recording':
      return { label: 'Recording', tone: 'live' };
    case 'cancelled':
      return { label: 'Cancelled', tone: 'normal' };
    case 'failed':
      return { label: job.error || reason || 'Failed', tone: 'error' };
    case 'finished': {
      const length = job.recording ? formatDuration(job.recording.seconds) : undefined;
      if (job.meetingId) return { label: `Imported${length ? ` · ${length}` : ''}`, detail: reason, tone: 'normal' };
      if (job.importError) {
        return {
          label: job.importAttempts >= 3 ? 'Import failed; use Import to try again' : 'Import will be retried',
          detail: job.importError,
          tone: 'error',
        };
      }
      if (!job.recording || job.recording.seconds < 1) return { label: 'Finished without audio', detail: reason, tone: 'normal' };
      return { label: `Recorded ${length}; waiting to import`, detail: reason, tone: 'normal' };
    }
  }
}

export const canStop = (job: BotJob) => ['scheduled', 'joining', 'lobby', 'recording'].includes(job.status);
export const canDelete = (job: BotJob) => ['finished', 'failed', 'cancelled'].includes(job.status);

/** `datetime-local` value (local time) to ISO; empty means now. Refuses times in the past. */
export function toIsoStart(value: string, now: Date = new Date()): string | null {
  if (!value.trim()) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) throw new Error('Enter a valid start time');
  if (date.getTime() < now.getTime() - 60_000) throw new Error('The start time is in the past');
  return date.toISOString();
}

export function errorText(e: unknown): string {
  if (typeof e === 'string') return e;
  if (e instanceof Error) return e.message;
  return 'Something went wrong';
}
