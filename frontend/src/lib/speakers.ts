// Speaker labels, colours, paragraphs and export for diarized transcripts (FR-6.3, FR-10.4, FR-10.5).
// Pure functions: no Tauri calls, so they are unit-tested in tests/lib/speakers.test.ts.

export interface MeetingSpeaker {
  speakerId: string;
  /** Name shown: the rename if any, else the default label ("You", "Speaker 1"). */
  label: string;
  defaultLabel: string;
  displayName?: string | null;
  speechSeconds?: number | null;
  savedSpeakerId?: string | null;
  suggestedSpeakerId?: string | null;
  suggestedName?: string | null;
  suggestionScore?: number | null;
}

export interface DiarizationRun {
  meetingId: string;
  status: 'running' | 'completed' | 'failed' | 'cancelled' | string;
  diarizer?: string | null;
  numSpeakersHint?: number | null;
  speakersFound?: number | null;
  error?: string | null;
  startedAt: string;
  finishedAt?: string | null;
}

export interface MeetingDiarization {
  run: DiarizationRun | null;
  running: boolean;
  speakers: MeetingSpeaker[];
}

/** Minimal transcript shape the helpers need. */
export interface SpeakerSegment {
  text: string;
  speaker_id?: string | null;
  audio_start_time?: number | null;
  audio_end_time?: number | null;
  timestamp?: string;
}

export const YOU = 'you';

// Tailwind classes, spelled out so the JIT keeps them. "You" always gets the first.
const COLOURS = [
  'bg-blue-100 text-blue-800 border-blue-200',
  'bg-emerald-100 text-emerald-800 border-emerald-200',
  'bg-amber-100 text-amber-900 border-amber-200',
  'bg-purple-100 text-purple-800 border-purple-200',
  'bg-rose-100 text-rose-800 border-rose-200',
  'bg-cyan-100 text-cyan-800 border-cyan-200',
  'bg-lime-100 text-lime-800 border-lime-200',
  'bg-orange-100 text-orange-800 border-orange-200',
  'bg-fuchsia-100 text-fuchsia-800 border-fuchsia-200',
  'bg-slate-200 text-slate-800 border-slate-300',
];

/** Stable colour per speaker id: "you" first, then "S1", "S2", ... in order. */
export function speakerColour(speakerId: string | null | undefined): string {
  if (!speakerId) return 'bg-gray-100 text-gray-600 border-gray-200';
  if (speakerId === YOU) return COLOURS[0];
  const n = Number.parseInt(speakerId.replace(/^S/, ''), 10);
  const index = Number.isFinite(n) && n > 0 ? n : hash(speakerId);
  return COLOURS[1 + ((index - 1) % (COLOURS.length - 1))];
}

function hash(s: string): number {
  let h = 0;
  for (const c of s) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return h + 1;
}

/** Label for a speaker id, falling back to "You" / "Speaker N" when the meeting has no row yet. */
export function speakerLabel(speakerId: string | null | undefined, speakers: MeetingSpeaker[]): string | null {
  if (!speakerId) return null;
  const s = speakers.find((x) => x.speakerId === speakerId);
  if (s) return s.label;
  if (speakerId === YOU) return 'You';
  const m = /^S(\d+)$/.exec(speakerId);
  return m ? `Speaker ${m[1]}` : speakerId;
}

export interface Paragraph<T extends SpeakerSegment> {
  speakerId: string | null;
  start?: number | null;
  end?: number | null;
  segments: T[];
}

/**
 * FR-6.3: consecutive segments of one speaker form a paragraph. A pause longer than `maxGapS`
 * also starts a new paragraph, so long monologues keep readable timestamps.
 */
export function paragraphs<T extends SpeakerSegment>(segments: T[], maxGapS = 30): Paragraph<T>[] {
  const out: Paragraph<T>[] = [];
  for (const seg of segments) {
    const speakerId = seg.speaker_id ?? null;
    const last = out[out.length - 1];
    const gap =
      last && last.end != null && seg.audio_start_time != null ? seg.audio_start_time - last.end : 0;
    if (last && last.speakerId === speakerId && gap <= maxGapS) {
      last.segments.push(seg);
      last.end = seg.audio_end_time ?? last.end;
    } else {
      out.push({ speakerId, start: seg.audio_start_time, end: seg.audio_end_time, segments: [seg] });
    }
  }
  return out;
}

/** [MM:SS] or [H:MM:SS] from seconds. */
export function formatTimestamp(seconds: number | null | undefined, fallback = ''): string {
  if (seconds == null || !Number.isFinite(seconds)) return fallback;
  const total = Math.max(0, Math.floor(seconds));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => n.toString().padStart(2, '0');
  return h > 0 ? `[${h}:${pad(m)}:${pad(s)}]` : `[${pad(m)}:${pad(s)}]`;
}

/** Upstream's recording-relative format: [MM:SS] with unbounded minutes. */
export function legacyTimestamp(seconds: number | null | undefined, fallback: string): string {
  if (seconds == null) return fallback;
  const total = Math.floor(seconds);
  const mins = Math.floor(total / 60);
  const secs = total % 60;
  return `[${mins.toString().padStart(2, '0')}:${secs.toString().padStart(2, '0')}]`;
}

export type ExportFormat = 'md' | 'txt';

/**
 * FR-10.5: transcript with speaker names and timestamps. Without any speaker ids the output is one
 * line per segment, as upstream's copy did.
 */
export function formatTranscript(
  segments: SpeakerSegment[],
  speakers: MeetingSpeaker[],
  options: { format: ExportFormat; title?: string; date?: string },
): string {
  const { format, title, date } = options;
  const lines: string[] = [];
  if (format === 'md') {
    if (title) lines.push(`# ${title}`, '');
    if (date) lines.push(`Date: ${date}`, '');
  } else {
    if (title) lines.push(title);
    if (date) lines.push(`Date: ${date}`);
    if (title || date) lines.push('');
  }
  const hasSpeakers = segments.some((s) => s.speaker_id);
  if (!hasSpeakers) {
    // Upstream's copy format, unchanged: "[MM:SS] text" (minutes may exceed 59), Markdown line breaks.
    const body = segments
      .map((s) => `${legacyTimestamp(s.audio_start_time, s.timestamp ?? '')} ${s.text}${format === 'md' ? '  ' : ''}`)
      .join('\n');
    return lines.length ? `${lines.join('\n')}\n${body}` : body;
  }
  for (const p of paragraphs(segments)) {
    const name = speakerLabel(p.speakerId, speakers) ?? 'Unknown speaker';
    const text = p.segments.map((s) => s.text.trim()).filter(Boolean).join(' ');
    const time = formatTimestamp(p.start);
    lines.push(format === 'md' ? `**${name}** ${time}  ` : `${name} ${time}`.trim());
    lines.push(text, '');
  }
  return lines.join('\n').trimEnd() + '\n';
}

/**
 * FR-9.1: transcript for the summary model as "[MM:SS] Name: text" lines, one per speaker turn.
 * Returns `null` when no segment has a speaker, so the caller keeps upstream's payload unchanged.
 */
export function summaryTranscript(segments: SpeakerSegment[], speakers: MeetingSpeaker[]): string | null {
  if (!segments.some((s) => s.speaker_id)) return null;
  return paragraphs(segments)
    .map((p) => {
      const first = p.segments[0];
      const time = legacyTimestamp(p.start, first.timestamp ?? '');
      const text = p.segments.map((s) => s.text.trim()).filter(Boolean).join(' ');
      const name = speakerLabel(p.speakerId, speakers);
      return `${time} ${name ? `${name}: ` : ''}${text}`;
    })
    .join('\n');
}
