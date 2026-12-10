"use client";

import { Transcript, TranscriptSegmentData } from '@/types';
import { TranscriptView } from '@/components/TranscriptView';
import { VirtualizedTranscriptView } from '@/components/VirtualizedTranscriptView';
import { TranscriptButtonGroup } from './TranscriptButtonGroup';
import { SpeakerBar } from './SpeakerBar';
import { toast } from 'sonner';
import { useMeetingDiarization } from '@/hooks/useMeetingDiarization';
import { speakerColour, speakerLabel } from '@/lib/speakers';
import { useCallback, useMemo, useState } from 'react';

interface TranscriptPanelProps {
  transcripts: Transcript[];
  customPrompt: string;
  onPromptChange: (value: string) => void;
  onCopyTranscript: () => void;
  onExportTranscript?: (format: 'md' | 'txt') => void;
  /** FR-9.3: offered after a speaker rename when the meeting already has a summary. */
  hasSummary?: boolean;
  onRegenerateSummary?: () => void;
  onOpenMeetingFolder: () => Promise<void>;
  isRecording: boolean;
  disableAutoScroll?: boolean;

  // Optional pagination props (when using virtualization)
  usePagination?: boolean;
  segments?: TranscriptSegmentData[];
  hasMore?: boolean;
  isLoadingMore?: boolean;
  totalCount?: number;
  loadedCount?: number;
  onLoadMore?: () => void;

  // Retranscription props
  meetingId?: string;
  meetingFolderPath?: string | null;
  onRefetchTranscripts?: () => Promise<void>;
}

export function TranscriptPanel({
  transcripts,
  customPrompt,
  onPromptChange,
  onCopyTranscript,
  onExportTranscript,
  hasSummary,
  onRegenerateSummary,
  onOpenMeetingFolder,
  isRecording,
  disableAutoScroll = false,
  usePagination = false,
  segments,
  hasMore,
  isLoadingMore,
  totalCount,
  loadedCount,
  onLoadMore,
  meetingId,
  meetingFolderPath,
  onRefetchTranscripts,
}: TranscriptPanelProps) {
  // Convert transcripts to segments if pagination is not used but we want virtualization
  const convertedSegments = useMemo(() => {
    if (usePagination && segments) {
      return segments;
    }
    // Convert transcripts to segments for virtualization
    return transcripts.map(t => ({
      id: t.id,
      timestamp: t.audio_start_time ?? 0,
      endTime: t.audio_end_time,
      text: t.text,
      confidence: t.confidence,
      speakerId: t.speaker_id,
    }));
  }, [transcripts, usePagination, segments]);

  // Fork (FR-10.4): speaker chips, filter and "Identify speakers".
  const diarization = useMeetingDiarization(isRecording ? undefined : meetingId, onRefetchTranscripts);
  const [hiddenSpeakers, setHiddenSpeakers] = useState<Set<string>>(new Set());
  const toggleSpeaker = useCallback((id: string) => {
    setHiddenSpeakers(prev => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);
  const displaySegments = useMemo(() => {
    if (!convertedSegments.some(s => s.speakerId)) return convertedSegments;
    let previous: string | undefined;
    return convertedSegments
      .filter(s => !s.speakerId || !hiddenSpeakers.has(s.speakerId))
      .map(s => {
        const showSpeaker = !!s.speakerId && s.speakerId !== previous;
        previous = s.speakerId;
        return {
          ...s,
          speakerLabel: speakerLabel(s.speakerId, diarization.speakers) ?? undefined,
          speakerColour: speakerColour(s.speakerId),
          showSpeaker,
        };
      });
  }, [convertedSegments, hiddenSpeakers, diarization.speakers]);
  // FR-9.3: a name change makes an existing summary stale; offer to regenerate it.
  const offerSummaryRegeneration = useCallback(() => {
    if (!hasSummary || !onRegenerateSummary) return;
    toast('Speaker names changed', {
      description: 'The summary still uses the old names.',
      action: { label: 'Regenerate summary', onClick: () => onRegenerateSummary() },
      duration: 10000,
    });
  }, [hasSummary, onRegenerateSummary]);
  const renameSpeaker = useCallback(
    async (speakerId: string, name: string, remember: boolean) => {
      const ok = await diarization.rename(speakerId, name, remember);
      if (ok) offerSummaryRegeneration();
      return ok;
    },
    [diarization.rename, offerSummaryRegeneration],
  );
  const confirmSpeaker = useCallback(
    async (speakerId: string) => {
      const ok = await diarization.confirmSuggestion(speakerId);
      if (ok) offerSummaryRegeneration();
      return ok;
    },
    [diarization.confirmSuggestion, offerSummaryRegeneration],
  );
  const showSpeakerBar =
    !isRecording && !!meetingId && convertedSegments.length > 0;

  return (
    <div className="flex h-full min-w-0 w-full bg-white flex-col relative @container">
      {/* Title area */}
      <div className="p-4 border-b border-gray-200">
        <TranscriptButtonGroup
          transcriptCount={usePagination ? (totalCount ?? convertedSegments.length) : (transcripts?.length || 0)}
          onCopyTranscript={onCopyTranscript}
          onExportTranscript={onExportTranscript}
          onOpenMeetingFolder={onOpenMeetingFolder}
          meetingId={meetingId}
          meetingFolderPath={meetingFolderPath}
          onRefetchTranscripts={onRefetchTranscripts}
        />
      </div>

      {showSpeakerBar && (
        <SpeakerBar
          speakers={diarization.speakers}
          hidden={hiddenSpeakers}
          onToggle={toggleSpeaker}
          onShowAll={() => setHiddenSpeakers(new Set())}
          running={diarization.running}
          percent={diarization.percent}
          error={diarization.error}
          hasRun={!!diarization.run}
          onStart={diarization.start}
          onCancel={diarization.cancel}
          onRename={renameSpeaker}
          onConfirmSuggestion={confirmSpeaker}
          onDismissSuggestion={diarization.dismissSuggestion}
        />
      )}

      {/* Transcript content - use virtualized view for better performance */}
      <div className="flex-1 overflow-hidden pb-4">
        <VirtualizedTranscriptView
          segments={displaySegments}
          isRecording={isRecording}
          isPaused={false}
          isProcessing={false}
          isStopping={false}
          enableStreaming={false}
          showConfidence={true}
          disableAutoScroll={disableAutoScroll}
          hasMore={hasMore}
          isLoadingMore={isLoadingMore}
          totalCount={totalCount}
          loadedCount={loadedCount}
          onLoadMore={onLoadMore}
        />
      </div>

      {/* Custom prompt input at bottom of transcript section */}
      {!isRecording && convertedSegments.length > 0 && (
        <div className="p-1 border-t border-gray-200">
          <textarea
            placeholder="Add context for AI summary. For example people involved, meeting overview, objective etc..."
            className="w-full px-3 py-2 border border-gray-200 rounded-md text-sm focus:outline-none focus:ring-1 focus:ring-blue-500 focus:border-blue-500 bg-white shadow-sm min-h-[80px] resize-y"
            value={customPrompt}
            onChange={(e) => onPromptChange(e.target.value)}
          />
        </div>
      )}
    </div>
  );
}
