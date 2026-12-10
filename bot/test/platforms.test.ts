import assert from 'node:assert/strict';
import { test } from 'node:test';
import { MeetingUrlError, parseMeetingUrl } from '../src/platforms/index.ts';
import { desktopUserAgent } from '../src/session.ts';

test('meeting links are recognised and cleaned', () => {
  assert.deepEqual(parseMeetingUrl(' https://meet.google.com/abc-defg-hij?pli=1&authuser=1 '), {
    platform: 'google-meet',
    url: 'https://meet.google.com/abc-defg-hij?authuser=1',
  });
  const teams = 'https://teams.microsoft.com/l/meetup-join/19%3ameeting_X%40thread.v2/0?context=%7b%22Tid%22%3a%22t%22%7d';
  assert.deepEqual(parseMeetingUrl(teams), { platform: 'teams', url: teams });
  assert.equal(parseMeetingUrl('https://teams.live.com/meet/9876543210?p=abc').platform, 'teams');
});

test('other links are refused', () => {
  for (const bad of [
    'http://meet.google.com/abc-defg-hij',
    'https://meet.google.com/landing',
    'https://meet.google.com.evil.example/abc-defg-hij',
    'https://user:pw@meet.google.com/abc-defg-hij',
    'https://teams.microsoft.com/',
    'https://zoom.us/j/123',
    'file:///etc/passwd',
    'not a url',
  ]) {
    assert.throws(() => parseMeetingUrl(bad), MeetingUrlError, bad);
  }
});

test('user agent hides headless', () => {
  const ua = desktopUserAgent('140.0.7339.16');
  assert.match(ua, /Chrome\/140\.0\.0\.0 Safari/);
  assert.doesNotMatch(ua, /Headless/);
});
