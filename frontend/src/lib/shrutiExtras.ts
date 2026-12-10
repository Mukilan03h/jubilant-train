// Types and helpers for Shruti auto routing (FR-3) and transcript clean-up (FR-8).

import type { ShrutiSettings } from './shruti';

export interface PostprocessSettings {
  punctuation: boolean;
  numbers: boolean;
}

export interface PostprocessStatus {
  model: { state: 'available' | 'missing' | 'partial' | 'corrupted' };
  downloading: boolean;
  sizeMb: number;
  settings: PostprocessSettings;
}

/** Names of downloaded models from `parakeet_get_available_models` / `whisper_get_available_models`. */
export function availableModelNames(list: unknown[]): string[] {
  return list
    .filter((m): m is { name: string; status: unknown } => typeof m === 'object' && m !== null && 'name' in m)
    .filter(m => m.status === 'Available')
    .map(m => m.name);
}

export function routingSummary(settings: ShrutiSettings, downloaded: string[]): { text: string; warning: boolean } {
  const engine = settings.englishEngine ?? 'off';
  if (engine === 'off') {
    return { text: 'Shruti handles Tamil, English and mixed speech on its own.', warning: false };
  }
  const name = engine === 'parakeet' ? 'Parakeet' : 'Whisper';
  if (settings.languageMode !== 'auto') {
    return { text: `Set Language to Auto-detect above, otherwise nothing is sent to ${name}.`, warning: true };
  }
  if (downloaded.length === 0) {
    return { text: `Download a ${name} model first (Transcription settings). Until then Shruti handles everything.`, warning: true };
  }
  if (settings.englishModel && !downloaded.includes(settings.englishModel)) {
    return { text: `The chosen ${name} model is not downloaded. Until it is, Shruti handles everything.`, warning: true };
  }
  return {
    text: `Segments Shruti hears as English go to ${name}; Tamil, mixed and unsure segments stay with Shruti. Uses more memory while recording.`,
    warning: false,
  };
}
