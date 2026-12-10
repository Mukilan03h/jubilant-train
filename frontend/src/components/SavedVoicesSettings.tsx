import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'sonner';
import { Check, Pencil, Trash2, X } from 'lucide-react';
import { Input } from '@/components/ui/input';

interface SavedVoice {
  id: string;
  name: string;
  embeddingModel: string;
  sampleCount: number;
  meetingCount: number;
  createdAt: string;
  updatedAt: string;
}

/**
 * Saved voices (FR-7.4): names remembered from renamed speakers, used to suggest names in later
 * meetings. Stored only on this device. Deleting a voice keeps the names already shown in meetings.
 */
export function SavedVoicesSettings() {
  const [voices, setVoices] = useState<SavedVoice[] | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [name, setName] = useState('');

  const refresh = useCallback(async () => {
    try {
      setVoices(await invoke<SavedVoice[]>('saved_voices_list'));
    } catch (e) {
      console.error('Failed to load saved voices:', e);
      setVoices([]);
    }
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const rename = async (id: string) => {
    try {
      await invoke('saved_voice_rename', { id, name });
      setEditing(null);
      refresh();
    } catch (e) {
      toast.error(typeof e === 'string' ? e : 'Could not rename the voice');
    }
  };

  const remove = async (voice: SavedVoice) => {
    if (!window.confirm(`Forget the voice of "${voice.name}"? Names already shown in meetings stay.`)) return;
    try {
      await invoke('saved_voice_delete', { id: voice.id });
      toast.success(`Forgot ${voice.name}`);
      refresh();
    } catch (e) {
      toast.error('Could not delete the voice');
    }
  };

  return (
    <div className="space-y-2">
      <div>
        <div className="font-medium text-sm">Saved Voices</div>
        <div className="text-xs text-gray-600">
          When you rename a speaker and keep "Remember this voice" on, a voice sample (not audio) is stored here and the
          name is suggested when the voice is heard again.
        </div>
      </div>
      {voices === null ? null : voices.length === 0 ? (
        <div className="text-sm text-gray-500">No saved voices yet.</div>
      ) : (
        <ul className="divide-y border rounded-md">
          {voices.map(v => (
            <li key={v.id} className="flex items-center gap-2 px-3 py-2 text-sm">
              {editing === v.id ? (
                <form
                  className="flex flex-1 items-center gap-1"
                  onSubmit={e => {
                    e.preventDefault();
                    void rename(v.id);
                  }}
                >
                  <Input autoFocus value={name} maxLength={80} onChange={e => setName(e.target.value)} className="h-7 text-sm" />
                  <button type="submit" disabled={!name.trim()} className="p-1 text-green-600 hover:text-green-800 disabled:opacity-40" aria-label="Save name">
                    <Check className="w-4 h-4" />
                  </button>
                  <button type="button" className="p-1 text-gray-400 hover:text-gray-700" onClick={() => setEditing(null)} aria-label="Cancel">
                    <X className="w-4 h-4" />
                  </button>
                </form>
              ) : (
                <>
                  <div className="flex-1 min-w-0">
                    <div className="truncate">{v.name}</div>
                    <div className="text-xs text-gray-500">
                      {v.meetingCount === 1 ? '1 meeting' : `${v.meetingCount} meetings`} · {v.sampleCount}{' '}
                      {v.sampleCount === 1 ? 'sample' : 'samples'}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="p-1 text-gray-400 hover:text-gray-700"
                    onClick={() => {
                      setEditing(v.id);
                      setName(v.name);
                    }}
                    aria-label={`Rename ${v.name}`}
                  >
                    <Pencil className="w-4 h-4" />
                  </button>
                  <button type="button" className="p-1 text-gray-400 hover:text-red-600" onClick={() => void remove(v)} aria-label={`Forget ${v.name}`}>
                    <Trash2 className="w-4 h-4" />
                  </button>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
