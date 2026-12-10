//! `ShrutiEngine`: model discovery, download, load/unload and thread-safe transcription.

use super::catalog::{default_variant, Catalog, ModelId, Variant};
use super::model::{DecodeOptions, ShrutiModel, ShrutiOutput};
use crate::model_fetch::{self, FetchProgress, LocalState};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShrutiModelInfo {
    /// `shruti-<language>-<variant>`, stored as the transcript config's model.
    pub id: String,
    pub language: String,
    pub language_name: String,
    pub display_name: String,
    pub variant: String,
    pub size_mb: u32,
    pub approx_ram_mb: u32,
    pub state: LocalState,
    pub downloading: bool,
    pub recommended: bool,
    pub loaded: bool,
}

struct Loaded {
    id: ModelId,
    model: Arc<StdMutex<ShrutiModel>>,
}

pub struct ShrutiEngine {
    dir: PathBuf,
    catalog: Catalog,
    loaded: Mutex<Option<Loaded>>,
    downloads: Mutex<std::collections::HashMap<String, CancellationToken>>,
    threads: usize,
}

impl ShrutiEngine {
    /// `models_root` is the app's models directory; Shruti uses `<models_root>/shruti/`.
    pub fn new(models_root: &Path) -> Result<Self> {
        let dir = models_root.join("shruti");
        std::fs::create_dir_all(&dir)?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4);
        Ok(Self {
            catalog: Catalog::load(&dir),
            dir,
            loaded: Mutex::new(None),
            downloads: Mutex::new(Default::default()),
            threads,
        })
    }

    pub fn models_dir(&self) -> &Path {
        &self.dir
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    fn model_dir(&self, id: &ModelId) -> PathBuf {
        self.dir.join(&id.language).join(id.variant.as_str())
    }

    fn spec(&self, id: &str) -> Result<(ModelId, &super::catalog::VariantSpec)> {
        let parsed = ModelId::parse(id).ok_or_else(|| anyhow!("'{}' is not a Shruti model id", id))?;
        let spec = self
            .catalog
            .variant(&parsed)
            .ok_or_else(|| anyhow!("Shruti model '{}' is not in the catalog", id))?;
        Ok((parsed, spec))
    }

    pub async fn list_models(&self) -> Vec<ShrutiModelInfo> {
        let recommended = default_variant();
        let loaded = self.loaded.lock().await.as_ref().map(|l| l.id.to_id());
        let downloads = self.downloads.lock().await;
        let mut out = Vec::new();
        for lang in &self.catalog.languages {
            for (variant, spec) in &lang.variants {
                let id = ModelId { language: lang.code.clone(), variant: *variant };
                let id_str = id.to_id();
                let bytes: u64 = spec.files.iter().map(|f| f.bytes).sum();
                out.push(ShrutiModelInfo {
                    state: model_fetch::local_state(&self.model_dir(&id), &spec.files),
                    downloading: downloads.contains_key(&id_str),
                    loaded: loaded.as_deref() == Some(id_str.as_str()),
                    id: id_str,
                    language: lang.code.clone(),
                    language_name: lang.name.clone(),
                    display_name: lang.display_name.clone(),
                    variant: variant.as_str().to_string(),
                    size_mb: (bytes as f64 / (1024.0 * 1024.0)).ceil() as u32,
                    approx_ram_mb: spec.approx_ram_mb,
                    recommended: *variant == recommended,
                });
            }
        }
        out
    }

    /// The model to use when the user has not chosen one: the recommended variant of `language`.
    pub fn default_model_id(&self, language: &str) -> String {
        ModelId { language: language.to_string(), variant: default_variant() }.to_id()
    }

    pub async fn is_downloaded(&self, id: &str) -> bool {
        match self.spec(id) {
            Ok((parsed, spec)) => model_fetch::local_state(&self.model_dir(&parsed), &spec.files) == LocalState::Available,
            Err(_) => false,
        }
    }

    pub async fn download<F>(&self, id: &str, on_progress: F) -> Result<()>
    where
        F: FnMut(FetchProgress) + Send,
    {
        let (parsed, spec) = self.spec(id)?;
        let token = CancellationToken::new();
        {
            let mut downloads = self.downloads.lock().await;
            if downloads.contains_key(id) {
                return Err(anyhow!("'{}' is already downloading", id));
            }
            downloads.insert(id.to_string(), token.clone());
        }
        let url = self.catalog.url_for(spec);
        let dir = self.model_dir(&parsed);
        let result = model_fetch::download_files(&url, &dir, &spec.files, &token, on_progress).await;
        self.downloads.lock().await.remove(id);
        if result.is_ok() {
            // Keep the licence notice next to the weights (Apache-2.0 §4(d)).
            let _ = std::fs::write(dir.join("NOTICE.txt"), SHRUTI_NOTICE);
            // Every file was hash-checked while downloading.
            let _ = std::fs::write(dir.join(VERIFIED_MARKER), b"ok");
        }
        result
    }

    pub async fn cancel_download(&self, id: &str) -> bool {
        match self.downloads.lock().await.get(id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        let (parsed, spec) = self.spec(id)?;
        {
            let mut loaded = self.loaded.lock().await;
            if loaded.as_ref().map(|l| l.id == parsed).unwrap_or(false) {
                *loaded = None;
            }
        }
        model_fetch::delete_files(&self.model_dir(&parsed), &spec.files).await?;
        for extra in ["NOTICE.txt", VERIFIED_MARKER] {
            let _ = tokio::fs::remove_file(self.model_dir(&parsed).join(extra)).await;
        }
        let _ = tokio::fs::remove_dir(self.model_dir(&parsed)).await;
        Ok(())
    }

    /// Loads `id`, replacing any loaded model. Verifies checksums the first time a model is loaded.
    pub async fn load(&self, id: &str) -> Result<()> {
        let (parsed, spec) = self.spec(id)?;
        let mut loaded = self.loaded.lock().await;
        if loaded.as_ref().map(|l| l.id == parsed).unwrap_or(false) {
            return Ok(());
        }
        let dir = self.model_dir(&parsed);
        match model_fetch::local_state(&dir, &spec.files) {
            LocalState::Available => {}
            LocalState::Corrupted { file } => {
                return Err(anyhow!("Shruti model file {} is damaged. Delete the model and download it again.", file))
            }
            _ => return Err(anyhow!("Shruti model '{}' is not downloaded. Download it in Settings → Transcription.", id)),
        }
        *loaded = None; // free the old model's memory before loading the new one
        let files = spec.files.clone();
        let threads = self.threads;
        let language = parsed.language.clone();
        let model = tokio::task::spawn_blocking(move || -> Result<ShrutiModel> {
            let marker = dir.join(VERIFIED_MARKER);
            if !marker.exists() {
                model_fetch::verify_files(&dir, &files)?;
                let _ = std::fs::write(&marker, b"ok");
            }
            let model = ShrutiModel::load(&dir, threads)?;
            if model.language() != language {
                return Err(anyhow!("{} holds a '{}' model, not '{}'", dir.display(), model.language(), language));
            }
            Ok(model)
        })
        .await
        .map_err(|e| anyhow!("model loading task failed: {}", e))??;
        log::info!("Loaded Shruti model {} ({} threads)", id, threads);
        *loaded = Some(Loaded { id: parsed, model: Arc::new(StdMutex::new(model)) });
        Ok(())
    }

    pub async fn unload(&self) -> bool {
        self.loaded.lock().await.take().is_some()
    }

    pub async fn current_model(&self) -> Option<String> {
        self.loaded.lock().await.as_ref().map(|l| l.id.to_id())
    }

    pub async fn is_loaded(&self) -> bool {
        self.loaded.lock().await.is_some()
    }

    /// Transcribes 16 kHz mono audio on a blocking thread. Calls are serialised per model.
    pub async fn transcribe(&self, audio: Vec<f32>, options: DecodeOptions) -> Result<ShrutiOutput> {
        let model = self
            .loaded
            .lock()
            .await
            .as_ref()
            .map(|l| l.model.clone())
            .ok_or_else(|| anyhow!("No Shruti model is loaded"))?;
        tokio::task::spawn_blocking(move || {
            let mut model = model.lock().map_err(|_| anyhow!("Shruti model lock poisoned"))?;
            model.transcribe(&audio, &options).map_err(anyhow::Error::from)
        })
        .await
        .map_err(|e| anyhow!("transcription task failed: {}", e))?
    }

    pub fn variant_of(id: &str) -> Option<Variant> {
        ModelId::parse(id).map(|m| m.variant)
    }
}

/// Written once every file of a model has passed its SHA-256 check.
const VERIFIED_MARKER: &str = ".verified";

const SHRUTI_NOTICE: &str = "Shruti speech-to-text model by Udgam Labs (https://huggingface.co/udgamlabs/Shruti-ONNX).\n\
Licensed under the Apache License, Version 2.0. A modified version of Cactus Whistle\n\
(https://huggingface.co/Cactus-Compute/whistle), copyright Cactus Compute, Apache-2.0.\n";
