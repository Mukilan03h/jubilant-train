"use client";

import { useState } from 'react';
import { Check, Pencil, Users, X } from 'lucide-react';
import { Input } from '@/components/ui/input';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { MeetingSpeaker, YOU, speakerColour } from '@/lib/speakers';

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
  /** FR-7.1/7.2: resolves true when saved. An empty name restores the default label. */
  onRename: (speakerId: string, name: string, remember: boolean) => Promise<boolean>;
  onConfirmSuggestion: (speakerId: string) => Promise<boolean>;
  onDismissSuggestion: (speakerId: string) => Promise<boolean>;
}

/** Rename popover for one speaker (FR-7.1, FR-7.2). */
function RenameSpeaker({ speaker, onRename }: { speaker: MeetingSpeaker; onRename: SpeakerBarProps['onRename'] }) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState('');
  const [remember, setRemember] = useState(true);
  const [saving, setSaving] = useState(false);
  const canRemember = speaker.speakerId !== YOU;

  const save = async (value: string) => {
    setSaving(true);
    const ok = await onRename(speaker.speakerId, value, canRemember && remember);
    setSaving(false);
    if (ok) setOpen(false);
  };

  return (
    <Popover
      open={open}
      onOpenChange={o => {
        setOpen(o);
        if (o) {
          setName(speaker.displayName ?? '');
          setRemember(true);
        }
      }}
    >
      <PopoverTrigger asChild>
        <button type="button" className="text-gray-400 hover:text-gray-700 p-0.5" title={`Rename ${speaker.label}`} aria-label={`Rename ${speaker.label}`}>
          <Pencil className="w-3 h-3" />
        </button>
      </PopoverTrigger>
      <PopoverContent className="w-64 space-y-3" align="start">
        <form
          className="space-y-3"
          onSubmit={e => {
            e.preventDefault();
            void save(name);
          }}
        >
          <div className="text-sm font-medium">Rename {speaker.defaultLabel}</div>
          <Input autoFocus value={name} maxLength={80} placeholder={speaker.defaultLabel} onChange={e => setName(e.target.value)} className="h-8 text-sm" />
          {canRemember && (
            <label className="flex items-start gap-2 text-xs text-gray-600">
              <input type="checkbox" className="mt-0.5" checked={remember} onChange={e => setRemember(e.target.checked)} />
              <span>Remember this voice and suggest the name in later meetings (stored on this device)</span>
            </label>
          )}
          <div className="flex gap-2">
            <button type="submit" disabled={saving || !name.trim()} className="flex-1 bg-blue-600 text-white text-sm py-1.5 rounded-md hover:bg-blue-700 disabled:opacity-50">
              Save
            </button>
            {speaker.displayName && (
              <button type="button" disabled={saving} onClick={() => void save('')} className="text-sm px-2 py-1.5 rounded-md border border-gray-200 hover:bg-gray-50">
                Reset
              </button>
            )}
          </div>
        </form>
      </PopoverContent>
    </Popover>
  );
}

/** Speaker chips with a filter, and the "Identify speakers" control (FR-5.4, FR-5.5, FR-10.4). */
export function SpeakerBar({
  speakers,
  hidden,
  onToggle,
  onShowAll,
  running,
  percent,
  error,
  hasRun,
  onStart,
  onCancel,
  onRename,
  onConfirmSuggestion,
  onDismissSuggestion,
}: SpeakerBarProps) {
  const [count, setCount] = useState('auto');
  const [open, setOpen] = useState(false);

  return (
    <div className="px-4 py-2 border-b border-gray-200 space-y-2">
      <div className="flex flex-wrap items-center gap-1.5">
        {speakers.map(s => {
          const off = hidden.has(s.speakerId);
          return (
            <span key={s.speakerId} className="inline-flex items-center gap-0.5">
              <button
                type="button"
                onClick={() => onToggle(s.speakerId)}
                title={off ? `Show ${s.label}` : `Hide ${s.label}`}
                aria-pressed={!off}
                className={`text-xs px-2 py-0.5 rounded-full border transition-opacity ${speakerColour(s.speakerId)} ${off ? 'opacity-40 line-through' : ''}`}
              >
                {s.label}
              </button>
              {!running && <RenameSpeaker speaker={s} onRename={onRename} />}
              {!running && s.suggestedName && !s.displayName && (
                <span
                  className="inline-flex items-center gap-0.5 text-xs text-gray-600 bg-yellow-50 border border-yellow-200 rounded-full pl-2 pr-1"
                  title={`Voice matches saved voice "${s.suggestedName}" (similarity ${Math.round((s.suggestionScore ?? 0) * 100)}%)`}
                >
                  {s.suggestedName}?
                  <button type="button" className="text-green-600 hover:text-green-800 p-0.5" onClick={() => void onConfirmSuggestion(s.speakerId)} aria-label={`Confirm ${s.suggestedName}`}>
                    <Check className="w-3 h-3" />
                  </button>
                  <button type="button" className="text-gray-400 hover:text-red-600 p-0.5" onClick={() => void onDismissSuggestion(s.speakerId)} aria-label={`Not ${s.suggestedName}`}>
                    <X className="w-3 h-3" />
                  </button>
                </span>
              )}
            </span>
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
                <p className="text-xs text-gray-500">Runs on this device. Names you gave are kept for voices that are found again.</p>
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
