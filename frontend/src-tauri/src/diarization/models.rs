//! Diarization model files (FR-5): downloaded only on explicit user action, pinned to a Hugging
//! Face revision, size- and SHA-256-checked by the shared downloader.
//!
//! Both files are byte-identical to the ones measured in docs/ARCHITECTURE_NOTES.md §7.

use crate::model_fetch::{self, FetchProgress, FileSpec, LocalState};
use anyhow::Result;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub struct ModelFile {
    /// Base URL at a pinned revision; the file name is appended.
    pub base_url: &'static str,
    pub path: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// pyannote segmentation-3.0 (MIT, CNRS), ONNX export by k2-fsa/sherpa-onnx.
pub const SEGMENTATION: ModelFile = ModelFile {
    base_url: "https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0/resolve/9403a6902bb58e3d5ae8c7e77c3422de279db2e0",
    path: "model.onnx",
    bytes: 5_992_913,
    sha256: "220ad67ca923bef2fa91f2390c786097bf305bceb5e261d4af67b38e938e1079",
};

/// 3D-Speaker CAM++ trained on VoxCeleb (Apache-2.0), ONNX export by k2-fsa/sherpa-onnx.
pub const EMBEDDING: ModelFile = ModelFile {
    base_url: "https://huggingface.co/csukuangfj/speaker-embedding-models/resolve/7829dca2f727a909e19d85983779c16db91a8f98",
    path: "3dspeaker_speech_campplus_sv_en_voxceleb_16k.onnx",
    bytes: 29_596_979,
    sha256: "98daf9bcf1c8abf3db374fec4c27a5eda7c58705bb3f180d057b085a72a88bb5",
};

/// Stored with saved voices so they are only compared with embeddings of the same model (FR-7).
pub const EMBEDDING_MODEL_ID: &str = "3dspeaker-campplus-voxceleb-16k";

pub const NOTICE: &str = "Speaker identification models, downloaded on request:\n\
- pyannote segmentation-3.0, Copyright (c) 2022 CNRS, MIT License (https://huggingface.co/pyannote/segmentation-3.0)\n\
- 3D-Speaker CAM++ (VoxCeleb), Apache License 2.0 (https://github.com/modelscope/3D-Speaker)\n\
ONNX exports by k2-fsa/sherpa-onnx (Apache License 2.0).\n";

const FILES: [&ModelFile; 2] = [&SEGMENTATION, &EMBEDDING];

impl ModelFile {
    fn spec(&self) -> FileSpec {
        FileSpec { path: self.path.into(), bytes: self.bytes, sha256: self.sha256.into() }
    }
}

/// `<models>/diarization`
pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join("diarization")
}

pub fn path(models_root: &Path, file: &ModelFile) -> PathBuf {
    dir(models_root).join(file.path)
}

pub fn total_bytes() -> u64 {
    FILES.iter().map(|f| f.bytes).sum()
}

/// Combined state of both files.
pub fn state(models_root: &Path) -> LocalState {
    let dir = dir(models_root);
    let specs: Vec<FileSpec> = FILES.iter().map(|f| f.spec()).collect();
    model_fetch::local_state(&dir, &specs)
}

/// Downloads whatever is missing, reporting progress over both files.
pub async fn download<F>(models_root: &Path, cancel: &CancellationToken, mut on_progress: F) -> Result<()>
where
    F: FnMut(FetchProgress) + Send,
{
    let dir = dir(models_root);
    let total = total_bytes();
    let mut done = 0u64;
    for file in FILES {
        let offset = done;
        model_fetch::download_files(file.base_url, &dir, &[file.spec()], cancel, |p| {
            let downloaded = offset + p.downloaded_bytes;
            on_progress(FetchProgress {
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: (downloaded * 100 / total.max(1)).min(100) as u8,
                speed_mbps: p.speed_mbps,
                current_file: p.current_file,
            });
        })
        .await?;
        done += file.bytes;
    }
    let _ = std::fs::write(dir.join("NOTICE.txt"), NOTICE);
    Ok(())
}

pub async fn delete(models_root: &Path) -> Result<()> {
    let dir = dir(models_root);
    let specs: Vec<FileSpec> = FILES.iter().map(|f| f.spec()).collect();
    model_fetch::delete_files(&dir, &specs).await?;
    let _ = std::fs::remove_file(dir.join("NOTICE.txt"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_pinned_and_hashes_well_formed() {
        for f in FILES {
            assert!(f.base_url.starts_with("https://huggingface.co/"));
            let rev = f.base_url.rsplit('/').next().unwrap();
            assert_eq!(rev.len(), 40, "pinned to a full commit sha");
            assert_eq!(f.sha256.len(), 64);
            assert!(f.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn missing_until_downloaded() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(state(root.path()), LocalState::Missing);
    }
}
