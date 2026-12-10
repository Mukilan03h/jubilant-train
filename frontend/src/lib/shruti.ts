// Types and API wrappers for the Shruti engine (FR-1, FR-10.2).
// Mirrors the Rust types in src-tauri/src/shruti_engine (serde camelCase).
import { invoke } from '@tauri-apps/api/core';

export type ShrutiLocalState =
  | { state: 'available' }
  | { state: 'missing' }
  | { state: 'partial'; presentBytes: number; totalBytes: number }
  | { state: 'corrupted'; file: string };

export interface ShrutiModelInfo {
  id: string;
  language: string;
  languageName: string;
  displayName: string;
  variant: '4bit' | 'int8' | string;
  sizeMb: number;
  approxRamMb: number;
  state: ShrutiLocalState;
  downloading: boolean;
  recommended: boolean;
  loaded: boolean;
}

export interface ShrutiFetchProgress {
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  speedMbps: number;
  currentFile: string;
}

export interface ShrutiDownloadProgressEvent {
  modelId: string;
  progress: ShrutiFetchProgress;
}

export interface ShrutiDownloadErrorEvent {
  modelId: string;
  error: string;
  cancelled: boolean;
}

export interface ShrutiSettings {
  /** "auto" | "en" | a language code such as "ta" */
  languageMode: string;
  /** 5 = beam search, 1 = greedy */
  beams: number;
  /** "cut" removes repeated loops, "off" keeps raw model output */
  loops: 'cut' | 'off';
  /** Names and product terms; passed to the summary prompt (FR-1.7) */
  keywords: string[];
  /** Auto routing (FR-3): "off", or the engine for segments detected as English */
  englishEngine: 'off' | 'parakeet' | 'whisper';
  /** Model of that engine; "" uses its default */
  englishModel: string;
  /** Detection confidence needed before a segment leaves Shruti */
  routeMinProb: number;
}

export const SHRUTI_PROVIDER = 'shruti' as const;

export const VARIANT_LABELS: Record<string, { label: string; tagline: string }> = {
  int8: { label: 'Standard (int8)', tagline: 'Low memory • Recommended for laptops under 8 GB RAM' },
  '4bit': { label: 'Compact (4-bit)', tagline: 'Smallest download • Uses about 1 GB RAM while loaded' },
};

export const isAvailable = (m: ShrutiModelInfo) => m.state.state === 'available';

export const ShrutiAPI = {
  init: () => invoke<void>('shruti_init'),
  listModels: () => invoke<ShrutiModelInfo[]>('shruti_get_available_models'),
  hasAvailableModels: () => invoke<boolean>('shruti_has_available_models'),
  download: (modelId: string) => invoke<void>('shruti_download_model', { modelId }),
  cancelDownload: (modelId: string) => invoke<boolean>('shruti_cancel_download', { modelId }),
  deleteModel: (modelId: string) => invoke<void>('shruti_delete_model', { modelId }),
  loadModel: (modelId: string) => invoke<void>('shruti_load_model', { modelId }),
  openModelsFolder: () => invoke<void>('open_shruti_models_folder'),
  getSettings: () => invoke<ShrutiSettings>('shruti_get_settings'),
  saveSettings: (settings: ShrutiSettings) => invoke<ShrutiSettings>('shruti_save_settings', { settings }),
};
