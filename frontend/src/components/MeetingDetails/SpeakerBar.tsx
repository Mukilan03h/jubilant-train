"use client";

import { useState } from 'react';
import { Users, X } from 'lucide-react';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { MeetingSpeaker, speakerColour } from '@/lib/speakers';

interface SpeakerBarProps {
  speakers: MeetingSpeaker[];
  /** Speaker ids currently hidden by the filter. */
  hidden: Set<string>;
  onToggle: (speakerId: string) => void;
  onShowAll: () => void;
  running: boolean;
  percent: number | null;
  error: string | null;
  hasRun: boolean;
  onStart: (numSpeakers?: number) => void;
  onCancel: () => void;
}

/** Speaker chips with a filter, and the "Identify speakers" control (FR-5.4, FR-5.5, FR-10.4). */
export function SpeakerBar({ speakers, hidden, onToggle, onShowAll, running, percent, error, hasRun, onStart, onCancel }: SpeakerBarProps) {
  const [count, setCount] = useState('auto');
  const [open, setOpen] = useState(false);

  return (
    <div className="px-4 py-2 border-b border-gray-200 space-y-2">
      <div className="flex flex-wrap items-center gap-1.5">
        {speakers.map(s => {
          const off = hidden.has(s.speakerId);
          return (
            <button
              key={s.speakerId}
              type="button"
              onClick={() => onToggle(s.speakerId)}
              title={off ? `Show ${s.label}` : `Hide ${s.label}`}
              aria-pressed={!off}
              className={`text-xs px-2 py-0.5 rounded-full border transition-opacity ${speakerColour(s.speakerId)} ${off ? 'opacity-40 line-through' : ''}`}
            >
              {s.label}
            </button>
          );
        })}
        {hidden.size > 0 && (
          <button type="button" className="text-xs text-blue-600 hover:underline" onClick={onShowAll}>
            Show all
          </button>
        )}

        <div className="ml-auto">
          {running ? (
            <div className="flex items-center gap-2 text-xs text-gray-600">
              <span>Identifying speakers… {percent ?? 0}%</span>
              <div className="w-24 h-1.5 bg-gray-200 rounded-full overflow-hidden">
                <div className="h-full bg-blue-600 transition-all" style={{ width: `${percent ?? 0}%` }} />
              </div>
              <button type="button" onClick={onCancel} className="text-gray-400 hover:text-red-600" title="Cancel" aria-label="Cancel speaker identification">
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          ) : (
            <Popover open={open} onOpenChange={setOpen}>
              <PopoverTrigger asChild>
                <button type="button" className="flex items-center gap-1 text-xs text-gray-600 hover:text-gray-900 px-2 py-1 rounded border border-gray-200 hover:bg-gray-50">
                  <Users className="w-3.5 h-3.5" />
                  {hasRun ? 'Re-identify speakers' : 'Identify speakers'}
                </button>
              </PopoverTrigger>
              <PopoverContent className="w-64 space-y-3" align="end">
                <div className="text-sm font-medium">Identify speakers</div>
                <div className="space-y-1">
                  <div className="text-xs text-gray-600">How many people spoke (other than you)?</div>
                  <Select value={count} onValueChange={setCount}>
                    <SelectTrigger className="h-8 text-sm">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="auto">Detect automatically</SelectItem>
                      {Array.from({ length: 9 }, (_, i) => i + 2).map(n => (
                        <SelectItem key={n} value={String(n)}>{n}</SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
                <p className="text-xs text-gray-500">Runs on this device. Speaker names you set are kept for "You" only.</p>
                <button
                  type="button"
                  className="w-full bg-blue-600 text-white text-sm py-1.5 rounded-md hover:bg-blue-700"
                  onClick={() => {
                    setOpen(false);
                    onStart(count === 'auto' ? undefined : Number(count));
                  }}
                >
                  Start
                </button>
              </PopoverContent>
            </Popover>
          )}
        </div>
      </div>
      {error && !running && <p className="text-xs text-red-600">{error}</p>}
    </div>
  );
}
