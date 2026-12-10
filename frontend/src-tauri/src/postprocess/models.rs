//! The punctuation model files (FR-8.1): downloaded only on explicit user action, as the
//! sherpa-onnx release archive (SHA-256 pinned), from which the two needed files are extracted and
//! checked against their own pinned hashes. The archive is deleted afterwards.

use crate::model_fetch::{self, FetchProgress, FileSpec, LocalState};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub const ARCHIVE_URL_BASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/punctuation-models";
const ARCHIVE_DIR: &str = "sherpa-onnx-online-punct-en-2024-08-06";

pub fn archive() -> FileSpec {
    FileSpec {
        path: format!("{ARCHIVE_DIR}.tar.bz2"),
        bytes: 30_667_839,
        sha256: "9f5e5a72c7d2829635bd074fce92b6bbd5b78da8a52e7ad8ed1be933f366b99d".into(),
    }
}

pub fn files() -> [FileSpec; 2] {
    [
        FileSpec {
            path: "model.int8.onnx".into(),
            bytes: 7_490_500,
            sha256: "9d611f445fe4a46186080fe161be6059d87d72eb88d3a8cb00c1a06e83a6067e".into(),
        },
        FileSpec {
            path: "bpe.vocab".into(),
            bytes: 149_430,
            sha256: "e118b7ad88c54db562517df49e1cffd4836d166c34fb190fd311d7f34eb238f5".into(),
        },
    ]
}

pub const NOTICE: &str = "English punctuation and casing model, downloaded on request:\n\
Edge-Punct-Casing CNN-BiLSTM, Apache License 2.0 (https://huggingface.co/frankyoujian/Edge-Punct-Casing)\n\
int8 ONNX export packaged by k2-fsa/sherpa-onnx (Apache License 2.0).\n";

/// `<models>/punctuation-en`
pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join("punctuation-en")
}

pub fn model_path(models_root: &Path) -> PathBuf {
    dir(models_root).join("model.int8.onnx")
}

pub fn vocab_path(models_root: &Path) -> PathBuf {
    dir(models_root).join("bpe.vocab")
}

pub fn state(models_root: &Path) -> LocalState {
    match model_fetch::local_state(&dir(models_root), &files()) {
        // While the archive is downloading the two files do not exist yet: report the archive.
        LocalState::Missing => match model_fetch::local_state(&dir(models_root), &[archive()]) {
            LocalState::Partial { present_bytes, total_bytes } => LocalState::Partial { present_bytes, total_bytes },
            _ => LocalState::Missing,
        },
        other => other,
    }
}

pub fn download_mb() -> u64 {
    archive().bytes.div_ceil(1_000_000)
}

/// Pulls the two files out of the archive and checks them. Blocking.
pub fn extract(archive_path: &Path, out_dir: &Path) -> Result<()> {
    let wanted = files();
    let file = std::fs::File::open(archive_path).with_context(|| format!("opening {}", archive_path.display()))?;
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(file)));
    let mut found = 0;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if path.parent().and_then(|p| p.file_name()).and_then(|p| p.to_str()) != Some(ARCHIVE_DIR) {
            continue;
        }
        if let Some(spec) = wanted.iter().find(|f| f.path == name) {
            let tmp = out_dir.join(format!("{}.extract", spec.path));
            let mut out = std::fs::File::create(&tmp)?;
            std::io::copy(&mut std::io::Read::take(&mut entry, spec.bytes + 1), &mut out)?;
            out.sync_all()?;
            drop(out);
            std::fs::rename(&tmp, out_dir.join(&spec.path))?;
            found += 1;
        }
    }
    if found != wanted.len() {
        bail!("the punctuation archive does not contain the expected files");
    }
    model_fetch::verify_files(out_dir, &wanted).map_err(|e| {
        for f in &wanted {
            let _ = std::fs::remove_file(out_dir.join(&f.path));
        }
        e
    })
}

pub async fn download<F>(models_root: &Path, cancel: &CancellationToken, on_progress: F) -> Result<()>
where
    F: FnMut(FetchProgress) + Send,
{
    let dir = dir(models_root);
    let spec = archive();
    model_fetch::download_files(ARCHIVE_URL_BASE, &dir, std::slice::from_ref(&spec), cancel, on_progress).await?;
    let archive_path = dir.join(&spec.path);
    let out = dir.clone();
    let result = tokio::task::spawn_blocking(move || extract(&archive_path, &out)).await?;
    let _ = tokio::fs::remove_file(dir.join(&spec.path)).await;
    result?;
    let _ = std::fs::write(dir.join("NOTICE.txt"), NOTICE);
    Ok(())
}

pub async fn delete(models_root: &Path) -> Result<()> {
    let dir = dir(models_root);
    let mut all = files().to_vec();
    all.push(archive());
    model_fetch::delete_files(&dir, &all).await?;
    let _ = std::fs::remove_file(dir.join("NOTICE.txt"));
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the release archive: PUNCT_TEST_ARCHIVE=<path to the .tar.bz2>
    #[test]
    #[ignore]
    fn extracts_and_verifies_the_release_archive() {
        let archive = PathBuf::from(std::env::var("PUNCT_TEST_ARCHIVE").expect("set PUNCT_TEST_ARCHIVE"));
        let out = tempfile::tempdir().unwrap();
        extract(&archive, out.path()).unwrap();
        assert_eq!(model_fetch::local_state(out.path(), &files()), LocalState::Available);
        assert!(!out.path().join("model.onnx").exists(), "only the int8 model is kept");
    }
}
