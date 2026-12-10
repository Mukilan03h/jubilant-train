import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { Switch } from '@/components/ui/switch';
import { SavedVoicesSettings } from './SavedVoicesSettings';

interface ModelsStatus {
  state: { state: 'available' | 'missing' | 'partial' | 'corrupted' };
  downloading: boolean;
  sizeMb: number;
}

interface Progress {
  percent: number;
  downloadedBytes: number;
  totalBytes: number;
  speedMbps: number;
}

/**
 * "Identify speakers after meeting" (FR-10.3) and the speaker-model download (FR-5). Nothing is
 * downloaded until the user clicks Download.
 */
export function SpeakerIdentificationSettings() {
  const [enabled, setEnabled] = useState(true);
  const [status, setStatus] = useState<ModelsStatus | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);

  const refresh = useCallback(async () => {
    try {
      setStatus(await invoke<ModelsStatus>('diarization_get_models_status'));
    } catch (e) {
      console.error('Failed to read speaker model status:', e);
    }
  }, []);

  useEffect(() => {
    invoke<{ enabled: boolean }>('diarization_get_settings')
      .then(s => setEnabled(s.enabled))
      .catch(e => console.error('Failed to read speaker settings:', e));
    refresh();
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    (async () => {
      const subs = await Promise.all([
        listen<{ progress: Progress }>('diarization-models-download-progress', ({ payload }) => setProgress(payload.progress)),
        listen('diarization-models-download-complete', () => {
          setProgress(null);
          toast.success('Speaker identification is ready');
          refresh();
        }),
        listen<{ error: string; cancelled: boolean }>('diarization-models-download-error', ({ payload }) => {
          setProgress(null);
          if (payload.cancelled) toast.info('Download cancelled. It will resume where it stopped.');
          else toast.error('Speaker model download failed', { description: payload.error });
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
  }, [refresh]);

  const toggle = async (value: boolean) => {
    setEnabled(value);
    try {
      await invoke('diarization_save_settings', { settings: { enabled: value } });
    } catch (e) {
      setEnabled(!value);
      toast.error('Failed to save setting');
    }
  };

  const download = async () => {
    setProgress({ percent: 0, downloadedBytes: 0, totalBytes: 0, speedMbps: 0 });
    setStatus(s => (s ? { ...s, downloading: true } : s));
    try {
      await invoke('diarization_download_models');
    } catch {
      // Reported by the error event.
    }
  };

  const remove = async () => {
    try {
      await invoke('diarization_delete_models');
      toast.success('Speaker models deleted');
    } catch (e) {
      toast.error(String(e));
    }
    refresh();
  };

  const state = status?.state.state;
  const downloading = !!progress || !!status?.downloading;

  return (
    <div className="p-4 border rounded-lg space-y-3">
      <div className="flex items-center justify-between">
        <div className="flex-1">
          <div className="font-medium">Identify Speakers After Meeting</div>
          <div className="text-sm text-gray-600">
            When a recording is saved, tell the other participants apart (Speaker 1, Speaker 2, …) on this
            device. Needs saved audio.
          </div>
        </div>
        <Switch checked={enabled} onCheckedChange={toggle} />
      </div>

      <div className="flex items-center justify-between text-sm">
        <div className="text-gray-600">
          {state === 'available' && <span className="text-green-700">Speaker models ready</span>}
          {state === 'missing' && !downloading && <span>Speaker models not downloaded ({status?.sizeMb} MB)</span>}
          {state === 'partial' && !downloading && <span>Download incomplete</span>}
          {state === 'corrupted' && <span className="text-red-600">Model files are damaged</span>}
          {downloading && (
            <span>
              Downloading… {progress?.percent ?? 0}%
              {progress && progress.totalBytes > 0 && ` · ${(progress.downloadedBytes / 1e6).toFixed(1)} / ${(progress.totalBytes / 1e6).toFixed(1)} MB`}
            </span>
          )}
        </div>
        <div className="flex gap-2">
          {downloading ? (
            <button type="button" className="px-3 py-1.5 text-sm rounded-md bg-red-600 text-white hover:bg-red-700" onClick={() => invoke('diarization_cancel_models_download')}>
              Cancel
            </button>
          ) : state === 'available' ? (
            <button type="button" className="px-3 py-1.5 text-sm text-gray-500 hover:text-red-600" onClick={remove}>
              Delete
            </button>
          ) : (
            <>
              {state === 'corrupted' && (
                <button type="button" className="px-3 py-1.5 text-sm text-gray-500 hover:text-red-600" onClick={remove}>
                  Delete
                </button>
              )}
              <button type="button" className="px-3 py-1.5 text-sm rounded-md bg-blue-600 text-white hover:bg-blue-700" onClick={download}>
                {state === 'partial' ? 'Resume' : 'Download'}
              </button>
            </>
          )}
        </div>
      </div>
      {downloading && (
        <div className="w-full h-1.5 bg-gray-200 rounded-full overflow-hidden">
          <div className="h-full bg-blue-600 transition-all" style={{ width: `${progress?.percent ?? 0}%` }} />
        </div>
      )}
      <div className="pt-3 border-t">
        <SavedVoicesSettings />
      </div>
    </div>
  );
}
