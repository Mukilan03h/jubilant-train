import { describe, expect, test } from 'bun:test';

import {
  MeetingSpeaker,
  formatTimestamp,
  formatTranscript,
  paragraphs,
  speakerColour,
  speakerLabel,
  summaryTranscript,
} from '../../src/lib/speakers';

const speakers: MeetingSpeaker[] = [
  { speakerId: 'you', label: 'You', defaultLabel: 'You' },
  { speakerId: 'S1', label: 'Priya', defaultLabel: 'Speaker 1', displayName: 'Priya' },
  { speakerId: 'S2', label: 'Speaker 2', defaultLabel: 'Speaker 2' },
];

const seg = (text: string, start: number, end: number, speaker_id?: string) => ({
  text,
  audio_start_time: start,
  audio_end_time: end,
  speaker_id,
});

describe('speakers', () => {
  test('labels use renames and fall back to defaults', () => {
    expect(speakerLabel('S1', speakers)).toBe('Priya');
    expect(speakerLabel('S2', speakers)).toBe('Speaker 2');
    expect(speakerLabel('S7', [])).toBe('Speaker 7');
    expect(speakerLabel('you', [])).toBe('You');
    expect(speakerLabel(undefined, speakers)).toBeNull();
  });

  test('colours are stable and distinct for the first speakers', () => {
    const ids = ['you', 'S1', 'S2', 'S3', 'S4'];
    const colours = ids.map(speakerColour);
    expect(new Set(colours).size).toBe(ids.length);
    expect(speakerColour('S1')).toBe(speakerColour('S1'));
    expect(speakerColour('S10')).toBe(speakerColour('S1')); // palette wraps after 9 speakers
  });

  test('consecutive segments of one speaker form a paragraph', () => {
    const p = paragraphs([
      seg('a', 0, 2, 'S1'),
      seg('b', 2, 4, 'S1'),
      seg('c', 4, 6, 'you'),
      seg('d', 6, 8, 'S1'),
      seg('e', 60, 62, 'S1'), // long pause starts a new paragraph
    ]);
    expect(p.map((x) => [x.speakerId, x.segments.map((s) => s.text).join('')])).toEqual([
      ['S1', 'ab'],
      ['you', 'c'],
      ['S1', 'd'],
      ['S1', 'e'],
    ]);
    expect(p[0].start).toBe(0);
    expect(p[0].end).toBe(4);
  });

  test('timestamps', () => {
    expect(formatTimestamp(65.9)).toBe('[01:05]');
    expect(formatTimestamp(3725)).toBe('[1:02:05]');
    expect(formatTimestamp(undefined, '14:30')).toBe('14:30');
  });

  test('markdown export names speakers per paragraph', () => {
    const out = formatTranscript(
      [seg('Shall we start?', 0, 2, 'S1'), seg('Yes.', 2.5, 3, 'you'), seg('Okay', 3.5, 4, 'S1'), seg('first item', 4, 6, 'S1')],
      speakers,
      { format: 'md', title: 'Weekly sync', date: '1/2/2026' },
    );
    expect(out).toBe(
      '# Weekly sync\n\nDate: 1/2/2026\n\n**Priya** [00:00]  \nShall we start?\n\n**You** [00:02]  \nYes.\n\n**Priya** [00:03]  \nOkay first item\n',
    );
  });

  test('text export', () => {
    const out = formatTranscript([seg('Hello', 0, 1, 'S2')], speakers, { format: 'txt' });
    expect(out).toBe('Speaker 2 [00:00]\nHello\n');
  });

  test('without speakers the copy is byte-identical to upstream', () => {
    const transcripts = [seg('one', 0, 1), seg('two ', 4530, 4531), { text: 'old', timestamp: '14:30:05' }];
    // Upstream useCopyOperations: `${formatTime(t.audio_start_time, t.timestamp)} ${t.text}  ` joined by '\n'.
    const upstream = '[00:00] one  \n[75:30] two   \n14:30:05 old  ';
    expect(formatTranscript(transcripts, [], { format: 'md' })).toBe(upstream);
    expect(formatTranscript([seg('one', 0, 1)], [], { format: 'txt', title: 'T' })).toBe('T\n\n[00:00] one');
  });

  test('summary transcript names speakers and merges turns', () => {
    const named: MeetingSpeaker[] = [
      { speakerId: 'you', label: 'You', defaultLabel: 'You' },
      { speakerId: 'S1', label: 'Priya', defaultLabel: 'Speaker 1', displayName: 'Priya' },
    ];
    const out = summaryTranscript(
      [seg('Can you send the deck?', 0, 2, 'you'), seg('Yes,', 3, 4, 'S1'), seg(' by Friday.', 4, 5, 'S1'), seg('Thanks', 6, 7, 'S2'), seg('(noise)', 8, 9)],
      named,
    );
    expect(out).toBe('[00:00] You: Can you send the deck?\n[00:03] Priya: Yes, by Friday.\n[00:06] Speaker 2: Thanks\n[00:08] (noise)');
    expect(summaryTranscript([seg('a', 0, 1)], named)).toBeNull();
  });
});
