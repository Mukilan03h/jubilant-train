import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import {
  SHRUTI_PROVIDER,
  ShrutiAPI,
  ShrutiDownloadErrorEvent,
  ShrutiDownloadProgressEvent,
  ShrutiFetchProgress,
  ShrutiModelInfo,
  ShrutiSettings,
  VARIANT_LABELS,
  isAvailable,
} from '../lib/shruti';
import { Label } from './ui/label';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from './ui/select';
import { Textarea } from './ui/textarea';
import { ShrutiRoutingSettings, TranscriptCleanupSettings } from './ShrutiExtrasSettings';

interface ShrutiModelManagerProps {
  selectedModel?: string;
  onModelSelect?: (modelId: string) => void;
  className?: string;
  autoSave?: boolean;
}

const DEFAULT_SETTINGS: ShrutiSettings = {
  languageMode: 'auto', beams: 5, loops: 'cut', keywords: [], englishEngine: 'off', englishModel: '', routeMinProb: 0.9,
};

/**
 * Shruti (Tamil / English / Tamil-English) model manager: download, cancel, delete and select
 * a variant, and edit the engine settings. Models download only when the user clicks Download.
 */
export function ShrutiModelManager({ selectedModel, onModelSelect, className = '', autoSave = false }: ShrutiModelManagerProps) {
  const [models, setModels] = useState<ShrutiModelInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<Record<string, ShrutiFetchProgress>>({});
  const [settings, setSettings] = useState<ShrutiSettings>(DEFAULT_SETTINGS);
  const [keywordsText, setKeywordsText] = useState('');
  const mounted = useRef(true);

  const refresh = useCallback(async () => {
    try {
      await ShrutiAPI.init();
      const list = await ShrutiAPI.listModels();
      if (!mounted.current) return;
      setModels(list);
      setError(null);
    } catch (err) {
      if (!mounted.current) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mounted.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    const unlisteners: Array<() => void> = [];
    let disposed = false;

    (async () => {
      const subs = await Promise.all([
        listen<ShrutiDownloadProgressEvent>('shruti-model-download-progress', ({ payload }) => {
          setProgress(prev => ({ ...prev, [payload.modelId]: payload.progress }));
        }),
        listen<{ modelId: string }>('shruti-model-download-complete', ({ payload }) => {
          setProgress(prev => {
            const next = { ...prev };
            delete next[payload.modelId];
            return next;
          });
          toast.success('Shruti model ready');
          refresh();
        }),
        listen<ShrutiDownloadErrorEvent>('shruti-model-download-error', ({ payload }) => {
          setProgress(prev => {
            const next = { ...prev };
            delete next[payload.modelId];
            return next;
          });
          if (payload.cancelled) {
            toast.info('Shruti download cancelled. It will resume where it stopped.');
          } else {
            toast.error('Shruti download failed', { description: payload.error });
          }
          refresh();
        }),
      ]);
      if (disposed) subs.forEach(u => u());
      else unlisteners.push(...subs);
      await refresh();
      try {
        const s = await ShrutiAPI.getSettings();
        if (mounted.current) {
          setSettings(s);
          setKeywordsText(s.keywords.join(', '));
        }
      } catch (err) {
        console.error('Failed to load Shruti settings:', err);
      }
    })();

    return () => {
      disposed = true;
      mounted.current = false;
      unlisteners.forEach(u => u());
    };
  }, [refresh]);

  const saveSettings = async (next: ShrutiSettings) => {
    setSettings(next);
    try {
      const saved = await ShrutiAPI.saveSettings(next);
      if (mounted.current) setSettings(saved);
    } catch (err) {
      toast.error('Failed to save Shruti settings', { description: String(err) });
    }
  };

  const download = async (model: ShrutiModelInfo) => {
    setModels(prev => prev.map(m => (m.id === model.id ? { ...m, downloading: true } : m)));
    try {
      await ShrutiAPI.download(model.id);
    } catch {
      // The error event already reported it.
    }
  };

  const cancel = async (model: ShrutiModelInfo) => {
    try {
      await ShrutiAPI.cancelDownload(model.id);
    } catch (err) {
      toast.error('Failed to cancel download', { description: String(err) });
    }
  };

  const remove = async (model: ShrutiModelInfo) => {
    try {
      await ShrutiAPI.deleteModel(model.id);
      toast.success(`${model.displayName} deleted`);
      refresh();
    } catch (err) {
      toast.error(`Failed to delete ${model.displayName}`, { description: String(err) });
    }
  };

  const select = async (model: ShrutiModelInfo) => {
    onModelSelect?.(model.id);
    if (autoSave) {
      try {
        await invoke('api_save_transcript_config', { provider: SHRUTI_PROVIDER, model: model.id, apiKey: null });
      } catch (err) {
        console.error('Failed to save Shruti model selection:', err);
      }
    }
    toast.success(`Switched to Shruti ${VARIANT_LABELS[model.variant]?.label ?? model.variant}`);
  };

  if (loading) {
    return (
      <div className={`animate-pulse space-y-3 ${className}`}>
        <div className="h-20 bg-gray-100 rounded-lg" />
        <div className="h-20 bg-gray-100 rounded-lg" />
      </div>
    );
  }

  if (error) {
    return (
      <div className={`bg-red-50 border border-red-200 rounded-lg p-4 ${className}`}>
        <p className="text-sm text-red-800">Failed to load Shruti models</p>
        <p className="text-xs text-red-600 mt-1">{error}</p>
      </div>
    );
  }

  const languages = Array.from(new Map(models.map(m => [m.language, m.languageName])).entries());

  return (
    <div className={`space-y-4 ${className}`}>
      <p className="text-xs text-gray-600">
        Shruti transcribes Tamil, English and Tamil-English mixed speech fully on this device.
        Models download only when you click Download.
      </p>

      <div className="space-y-3">
        {models.map(model => {
          const available = isAvailable(model);
          const isSelected = selectedModel === model.id;
          const p = progress[model.id];
          const downloading = model.downloading || !!p;
          const partial = model.state.state === 'partial';
          const corrupted = model.state.state === 'corrupted';
          const label = VARIANT_LABELS[model.variant];
          return (
            <div
              key={model.id}
              className={`relative rounded-lg border-2 p-4 transition-colors ${
                isSelected ? 'border-blue-500 bg-blue-50' : 'border-gray-200 bg-white'
              } ${available && !isSelected ? 'cursor-pointer hover:border-gray-300' : ''}`}
              onClick={() => available && !isSelected && select(model)}
            >
              <div className="flex items-start justify-between gap-3">
                <div className="flex-1">
                  <div className="flex items-center gap-2 mb-1">
                    <h3 className="font-semibold text-gray-900">
                      {model.languageName} · {label?.label ?? model.variant}
                    </h3>
                    {model.recommended && (
                      <span className="bg-blue-600 text-white px-2 py-0.5 rounded-full text-xs font-medium">
                        Recommended
                      </span>
                    )}
                  </div>
                  <p className="text-sm text-gray-600">{label?.tagline}</p>
                  <p className="text-xs text-gray-500 mt-1">
                    {model.sizeMb} MB download · about {model.approxRamMb} MB RAM
                  </p>
                  {corrupted && (
                    <p className="text-xs text-red-600 mt-1">Files are damaged. Delete and download again.</p>
                  )}
                </div>

                <div className="flex items-center gap-2" onClick={e => e.stopPropagation()}>
                  {available && (
                    <>
                      <span className="flex items-center gap-1.5 text-green-600 text-xs font-medium">
                        <span className="w-2 h-2 bg-green-500 rounded-full" /> Ready
                      </span>
                      {!isSelected && (
                        <button
                          className="bg-blue-600 text-white px-3 py-1.5 rounded-md text-sm font-medium hover:bg-blue-700"
                          onClick={() => select(model)}
                        >
                          Use
                        </button>
                      )}
                      <button
                        className="text-gray-400 hover:text-red-600 p-1 text-sm"
                        title="Delete model"
                        aria-label={`Delete ${model.displayName}`}
                        onClick={() => remove(model)}
                      >
                        Delete
                      </button>
                    </>
                  )}
                  {!available && !downloading && (
                    <>
                      {corrupted && (
                        <button
                          className="text-gray-500 hover:text-red-600 px-2 py-1.5 text-sm"
                          onClick={() => remove(model)}
                        >
                          Delete
                        </button>
                      )}
                      <button
                        className="bg-blue-600 text-white px-3 py-1.5 rounded-md text-sm font-medium hover:bg-blue-700"
                        onClick={() => download(model)}
                      >
                        {partial ? 'Resume' : 'Download'}
                      </button>
                    </>
                  )}
                  {downloading && (
                    <button
                      className="bg-red-600 text-white px-3 py-1.5 rounded-md text-sm font-medium hover:bg-red-700"
                      onClick={() => cancel(model)}
                    >
                      Cancel
                    </button>
                  )}
                </div>
              </div>

              {downloading && (
                <div className="mt-3 pt-3 border-t border-gray-200">
                  <div className="flex justify-between text-xs text-gray-600 mb-1">
                    <span>Downloading…</span>
                    <span>
                      {p ? `${p.percent.toFixed(0)}% · ${(p.downloadedBytes / 1e6).toFixed(1)} / ${(p.totalBytes / 1e6).toFixed(1)} MB · ${p.speedMbps.toFixed(1)} MB/s` : 'Starting…'}
                    </span>
                  </div>
                  <div className="w-full h-2 bg-gray-200 rounded-full overflow-hidden">
                    <div className="h-full bg-blue-600 transition-all" style={{ width: `${p?.percent ?? 0}%` }} />
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>

      <div className="space-y-3 pt-2 border-t border-gray-200">
        <div>
          <Label className="block text-sm font-medium text-gray-700 mb-1">Language</Label>
          <Select value={settings.languageMode} onValueChange={v => saveSettings({ ...settings, languageMode: v })}>
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="auto">Auto-detect (Tamil, English or mixed)</SelectItem>
              <SelectItem value="en">English (Indian-accented)</SelectItem>
              {languages.map(([code, name]) => (
                <SelectItem key={code} value={code}>{name} only</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <div className="grid grid-cols-2 gap-3">
          <div>
            <Label className="block text-sm font-medium text-gray-700 mb-1">Decoding</Label>
            <Select value={String(settings.beams)} onValueChange={v => saveSettings({ ...settings, beams: Number(v) })}>
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="5">Accurate (beam search)</SelectItem>
                <SelectItem value="1">Fast (greedy)</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <div>
            <Label className="block text-sm font-medium text-gray-700 mb-1">Repeated phrases</Label>
            <Select value={settings.loops} onValueChange={v => saveSettings({ ...settings, loops: v as ShrutiSettings['loops'] })}>
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="cut">Remove loops</SelectItem>
                <SelectItem value="off">Keep as heard</SelectItem>
              </SelectContent>
            </Select>
          </div>
        </div>

        <div>
          <Label className="block text-sm font-medium text-gray-700 mb-1">Names and terms</Label>
          <Textarea
            rows={2}
            placeholder="Comma-separated, e.g. Meenakshi, Kubernetes, Q3 roadmap"
            value={keywordsText}
            onChange={e => setKeywordsText(e.target.value)}
            onBlur={() =>
              saveSettings({
                ...settings,
                keywords: keywordsText.split(',').map(k => k.trim()).filter(Boolean),
              })
            }
          />
          <p className="text-xs text-gray-500 mt-1">Used to spell names correctly in summaries.</p>
        </div>

        <ShrutiRoutingSettings settings={settings} onChange={saveSettings} />
        <TranscriptCleanupSettings />

        <button className="text-xs text-blue-600 hover:underline" onClick={() => ShrutiAPI.openModelsFolder()}>
          Open models folder
        </button>
      </div>
    </div>
  );
}
