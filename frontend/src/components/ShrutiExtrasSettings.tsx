'use client';

// Shruti extras: auto engine routing (FR-3) and English transcript clean-up (FR-8).

import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { ShrutiSettings } from '../lib/shruti';
import {
  PostprocessStatus,
  PostprocessSettings,
  availableModelNames,
  routingSummary,
} from '../lib/shrutiExtras';
import { Label } from './ui/label';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from './ui/select';
import { Switch } from './ui/switch';
import { Input } from './ui/input';
import { Button } from './ui/button';

const DEFAULT_MODEL = '__default__';

export function ShrutiRoutingSettings({ settings, onChange }: { settings: ShrutiSettings; onChange: (s: ShrutiSettings) => void }) {
  const [models, setModels] = useState<string[]>([]);
  const engine = settings.englishEngine ?? 'off';

  useEffect(() => {
    if (engine === 'off') {
      setModels([]);
      return;
    }
    let cancelled = false;
    invoke<unknown[]>(engine === 'parakeet' ? 'parakeet_get_available_models' : 'whisper_get_available_models')
      .then(list => { if (!cancelled) setModels(availableModelNames(list)); })
      .catch(() => { if (!cancelled) setModels([]); });
    return () => { cancelled = true; };
  }, [engine]);

  const summary = routingSummary(settings, models);

  return (
    <div className="space-y-2 pt-2 border-t border-gray-200">
      <Label className="block text-sm font-medium text-gray-700">Auto engine for English</Label>
      <Select value={engine} onValueChange={v => onChange({ ...settings, englishEngine: v as ShrutiSettings['englishEngine'], englishModel: '' })}>
        <SelectTrigger>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="off">Off: Shruti transcribes everything</SelectItem>
          <SelectItem value="parakeet">Auto: Shruti for Tamil, Parakeet for English</SelectItem>
          <SelectItem value="whisper">Auto: Shruti for Tamil, Whisper for English</SelectItem>
        </SelectContent>
      </Select>
      {engine !== 'off' && (
        <div className="grid grid-cols-2 gap-3">
          <div>
            <Label className="block text-xs text-gray-600 mb-1">{engine === 'parakeet' ? 'Parakeet' : 'Whisper'} model</Label>
            <Select value={settings.englishModel || DEFAULT_MODEL}
              onValueChange={v => onChange({ ...settings, englishModel: v === DEFAULT_MODEL ? '' : v })}>
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={DEFAULT_MODEL}>Default</SelectItem>
                {models.map(m => <SelectItem key={m} value={m}>{m}</SelectItem>)}
              </SelectContent>
            </Select>
          </div>
          <div>
            <Label className="block text-xs text-gray-600 mb-1">Switch when English is at least</Label>
            <Select value={String(settings.routeMinProb ?? 0.9)} onValueChange={v => onChange({ ...settings, routeMinProb: Number(v) })}>
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="0.8">80% likely</SelectItem>
                <SelectItem value="0.9">90% likely (recommended)</SelectItem>
                <SelectItem value="0.97">97% likely</SelectItem>
              </SelectContent>
            </Select>
          </div>
        </div>
      )}
      <p className={`text-xs ${summary.warning ? 'text-amber-700' : 'text-gray-500'}`}>{summary.text}</p>
    </div>
  );
}

export function TranscriptCleanupSettings() {
  const [status, setStatus] = useState<PostprocessStatus | null>(null);
  const [percent, setPercent] = useState<number | null>(null);
  const [sample, setSample] = useState('so we sold twenty five thousand units last year what do you think');
  const [preview, setPreview] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setStatus(await invoke<PostprocessStatus>('postprocess_get_status'));
    } catch (e) {
      console.error('Failed to read post-processing status:', e);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const subs = [
      listen<{ progress: { percent: number } }>('postprocess-model-download-progress', e => setPercent(e.payload.progress.percent)),
      listen('postprocess-model-download-complete', () => { setPercent(null); void refresh(); toast.success('Punctuation model ready'); }),
      listen<{ error: string; cancelled: boolean }>('postprocess-model-download-error', e => {
        setPercent(null);
        void refresh();
        if (!e.payload.cancelled) toast.error('Punctuation model download failed', { description: e.payload.error });
      }),
    ];
    return () => { subs.forEach(p => void p.then(off => off())); };
  }, [refresh]);

  const save = async (next: PostprocessSettings) => {
    setStatus(s => (s ? { ...s, settings: next } : s));
    try {
      await invoke('postprocess_save_settings', { settings: next });
    } catch (e) {
      toast.error('Failed to save', { description: String(e) });
      void refresh();
    }
  };

  if (!status) return null;
  const ready = status.model.state === 'available';
  const downloading = status.downloading || percent !== null;

  return (
    <div className="space-y-2 pt-2 border-t border-gray-200">
      <Label className="block text-sm font-medium text-gray-700">English clean-up</Label>
      <p className="text-xs text-gray-500">
        For English that Shruti writes. Tamil text, Whisper and Parakeet are never changed. The original text is kept.
      </p>
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Switch id="pp-punct" checked={status.settings.punctuation} disabled={!ready}
            onCheckedChange={v => save({ ...status.settings, punctuation: v })} />
          <Label htmlFor="pp-punct" className="font-normal text-sm">Punctuation and capitals</Label>
        </div>
        {ready ? (
          <Button size="sm" variant="ghost" onClick={async () => {
            try { await invoke('postprocess_delete_model'); void refresh(); } catch (e) { toast.error(String(e)); }
          }}>Delete model</Button>
        ) : downloading ? (
          <div className="flex items-center gap-2 text-xs text-gray-600">
            {percent ?? 0}%
            <Button size="sm" variant="ghost" onClick={() => invoke('postprocess_cancel_download')}>Cancel</Button>
          </div>
        ) : (
          <Button size="sm" variant="outline" onClick={() => {
            setPercent(0);
            invoke('postprocess_download_model').catch(() => {});
          }}>Download ({status.sizeMb} MB)</Button>
        )}
      </div>
      <div className="flex items-center gap-2">
        <Switch id="pp-num" checked={status.settings.numbers} onCheckedChange={v => save({ ...status.settings, numbers: v })} />
        <Label htmlFor="pp-num" className="font-normal text-sm">Spoken numbers as digits (twenty five → 25)</Label>
      </div>
      {(ready || status.settings.numbers) && (
        <div className="space-y-1">
          <div className="flex gap-2">
            <Input value={sample} onChange={e => setSample(e.target.value)} className="text-xs" aria-label="Sample text" />
            <Button size="sm" variant="outline" onClick={async () => {
              try { setPreview(await invoke<string>('postprocess_preview', { text: sample })); } catch (e) { toast.error(String(e)); }
            }}>Try</Button>
          </div>
          {preview !== null && <p className="text-xs text-gray-700">{preview}</p>}
        </div>
      )}
    </div>
  );
}
