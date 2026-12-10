import { describe, expect, test } from 'bun:test';
import { BotJob, canDelete, canStop, describeJob, formatDuration, toIsoStart } from '../../src/lib/meetingBot';

const base: BotJob = {
  id: '2b1f7c3e-0f4e-4a8e-9a43-6b8c2d1e0f11',
  title: 'Standup',
  url: 'https://meet.google.com/abc-defg-hij',
  platform: 'google-meet',
  botName: 'Meetily Notetaker',
  startAt: '2026-12-10T10:00:00.000Z',
  status: 'finished',
  createdAt: '2026-12-10T09:00:00.000Z',
  importAttempts: 0,
};

describe('meeting bot helpers', () => {
  test('durations', () => {
    expect(formatDuration(5)).toBe('5s');
    expect(formatDuration(125)).toBe('2m 5s');
    expect(formatDuration(3725)).toBe('1h 2m');
  });

  test('finished bots show their import state', () => {
    const rec = { seconds: 1800, bytes: 1, tracks: 2 };
    expect(describeJob({ ...base, recording: rec }).label).toBe('Recorded 30m 0s; waiting to import');
    expect(describeJob({ ...base, recording: rec, meetingId: 'm1', endReason: 'alone' })).toEqual({
      label: 'Imported · 30m 0s', detail: 'Left when everyone else had gone', tone: 'normal',
    });
    const retry = describeJob({ ...base, recording: rec, importAttempts: 1, importError: 'disk full' });
    expect(retry.label).toBe('Import will be retried');
    expect(retry.tone).toBe('error');
    expect(describeJob({ ...base, recording: rec, importAttempts: 3, importError: 'x' }).label).toContain('use Import');
    expect(describeJob({ ...base, recording: { ...rec, seconds: 0.2 } }).label).toBe('Finished without audio');
  });

  test('failed bots show the service message', () => {
    expect(describeJob({ ...base, status: 'failed', error: 'This Google Meet link is not valid or has expired' }).label)
      .toBe('This Google Meet link is not valid or has expired');
    expect(describeJob({ ...base, status: 'failed', endReason: 'lobby-timeout' }).label).toBe('Nobody admitted the bot in time');
  });

  test('actions follow status', () => {
    expect(canStop({ ...base, status: 'recording' })).toBe(true);
    expect(canStop({ ...base, status: 'finished' })).toBe(false);
    expect(canDelete({ ...base, status: 'lobby' })).toBe(false);
    expect(canDelete({ ...base, status: 'cancelled' })).toBe(true);
  });

  test('start times', () => {
    const now = new Date('2026-12-10T10:00:00');
    expect(toIsoStart('', now)).toBeNull();
    expect(toIsoStart('2026-12-10T11:30', now)).toBe(new Date('2026-12-10T11:30').toISOString());
    expect(() => toIsoStart('2026-12-10T09:00', now)).toThrow('in the past');
    expect(() => toIsoStart('nonsense', now)).toThrow('valid start time');
  });
});
