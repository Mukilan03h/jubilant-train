import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { MeetingDiarization, MeetingSpeaker } from '@/lib/speakers';

interface StartResult {
  status: 'started' | 'skipped';
  reason?: string | null;
}

/**
 * Speakers and diarization status of one meeting (FR-5.5, FR-10.4). Listens for progress and
 * completion, and calls `onLabelsChanged` when segment labels were rewritten so the caller can
 * refetch transcripts.
 */
export function useMeetingDiarization(meetingId: string | undefined, onLabelsChanged?: () => void) {
  const [data, setData] = useState<MeetingDiarization | null>(null);
  const [percent, setPercent] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const onLabelsChangedRef = useRef(onLabelsChanged);
  onLabelsChangedRef.current = onLabelsChanged;

  const refresh = useCallback(async () => {
    if (!meetingId) return;
    try {
      const d = await invoke<MeetingDiarization>('diarization_get_meeting', { meetingId });
      setData(d);
      setPercent(d.running ? (p => p ?? 0) : null);
      if (d.run?.status === 'failed' && d.run.error) setError(d.run.error);
    } catch (e) {
      console.error('Failed to load speakers:', e);
    }
  }, [meetingId]);

  useEffect(() => {
    if (!meetingId) return;
    setData(null);
    setPercent(null);
    setError(null);
    refresh();
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    (async () => {
      const subs = await Promise.all([
        listen<{ meetingId: string; percent: number }>('diarization-progress', ({ payload }) => {
          if (payload.meetingId === meetingId) setPercent(payload.percent);
        }),
        listen<{ meetingId: string; speakers: number }>('diarization-complete', ({ payload }) => {
          if (payload.meetingId !== meetingId) return;
          setPercent(null);
          setError(null);
          toast.success(payload.speakers === 1 ? 'Found 1 speaker' : `Found ${payload.speakers} speakers`);
          refresh();
          onLabelsChangedRef.current?.();
        }),
        listen<{ meetingId: string; error: string; cancelled: boolean }>('diarization-error', ({ payload }) => {
          if (payload.meetingId !== meetingId) return;
          setPercent(null);
          setError(payload.cancelled ? null : payload.error);
          refresh();
        }),
      ]);
      if (disposed) subs.forEach(u => u());
      else unlisteners.push(...subs);
    })();
    return () => {
      disposed = true;
      unlisteners.forEach(u => u());
    };
  }, [meetingId, refresh]);

  const start = useCallback(
    async (numSpeakers?: number) => {
      if (!meetingId) return;
      setError(null);
      try {
        const r = await invoke<StartResult>('diarization_start', {
          meetingId,
          numSpeakers: numSpeakers && numSpeakers > 0 ? numSpeakers : null,
          automatic: false,
        });
        if (r.status === 'started') {
          setPercent(0);
          setData(d => (d ? { ...d, running: true } : d));
        }
      } catch (e) {
        const message = typeof e === 'string' ? e : String(e);
        setError(message);
        toast.error(message);
      }
    },
    [meetingId],
  );

  const cancel = useCallback(async () => {
    if (!meetingId) return;
    await invoke<boolean>('diarization_cancel', { meetingId }).catch(() => false);
  }, [meetingId]);

  // FR-7: rename, confirm or dismiss a suggestion. Each returns the meeting's updated speakers.
  const updateSpeakers = useCallback(
    async (command: string, args: Record<string, unknown>): Promise<boolean> => {
      if (!meetingId) return false;
      try {
        const speakers = await invoke<MeetingSpeaker[]>(command, { meetingId, ...args });
        setData(d => (d ? { ...d, speakers } : { run: null, running: false, speakers }));
        return true;
      } catch (e) {
        toast.error(typeof e === 'string' ? e : 'Could not update the speaker');
        return false;
      }
    },
    [meetingId],
  );
  const rename = useCallback(
    (speakerId: string, name: string, remember: boolean) => updateSpeakers('speaker_rename', { speakerId, name, remember }),
    [updateSpeakers],
  );
  const confirmSuggestion = useCallback(
    (speakerId: string) => updateSpeakers('speaker_confirm_suggestion', { speakerId }),
    [updateSpeakers],
  );
  const dismissSuggestion = useCallback(
    (speakerId: string) => updateSpeakers('speaker_dismiss_suggestion', { speakerId }),
    [updateSpeakers],
  );

  return {
    speakers: data?.speakers ?? [],
    run: data?.run ?? null,
    running: percent !== null || !!data?.running,
    percent,
    error,
    start,
    cancel,
    refresh,
    rename,
    confirmSuggestion,
    dismissSuggestion,
  };
}
