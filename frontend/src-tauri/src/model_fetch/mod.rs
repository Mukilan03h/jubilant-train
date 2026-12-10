//! Verified, resumable, cancellable downloads of model files (FR-1.6).
//!
//! Shared by the Shruti engine and the diarization models. Every file is described by a
//! [`FileSpec`] carrying its exact size and SHA-256, so a file on disk is either verified or
//! treated as missing. Downloads go to `<name>.part`, resume with an HTTP `Range` request, are
//! hashed while streaming and only renamed into place after the hash matches.
//!
//! Network access happens only when a caller invokes [`download_files`], which the UI does on an
//! explicit user action. Nothing in this module runs during recording or transcription.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// One file of a model, with the size and hash the download must match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSpec {
    /// Path relative to the model directory, also appended to the base URL.
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// State of one model's files on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum LocalState {
    /// Every file present with the expected size.
    Available,
    /// No file present.
    Missing,
    /// Some files present, others missing or partial (an interrupted download).
    Partial { present_bytes: u64, total_bytes: u64 },
    /// A file has the wrong size: delete and download again.
    Corrupted { file: String },
}

/// Progress of a running download, summed over all files of the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub speed_mbps: f64,
    pub current_file: String,
}

impl FetchProgress {
    fn new(downloaded: u64, total: u64, speed_mbps: f64, current_file: &str) -> Self {
        let percent = if total == 0 {
            0
        } else {
            ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as u8
        };
        Self {
            downloaded_bytes: downloaded,
            total_bytes: total,
            percent,
            speed_mbps,
            current_file: current_file.to_string(),
        }
    }
}

/// Error returned when the user cancelled the download.
#[derive(Debug, thiserror::Error)]
#[error("Download cancelled")]
pub struct FetchCancelled;

pub fn is_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<FetchCancelled>().is_some()
}

/// Checks file sizes only (fast; used for listing). Hashes are checked when a file is
/// downloaded and by [`verify_files`].
pub fn local_state(dir: &Path, files: &[FileSpec]) -> LocalState {
    let total: u64 = files.iter().map(|f| f.bytes).sum();
    let mut present = 0u64;
    let mut complete = 0usize;
    let mut any = false;
    for file in files {
        let path = dir.join(&file.path);
        if let Ok(meta) = std::fs::metadata(&path) {
            any = true;
            if meta.len() == file.bytes {
                complete += 1;
                present += file.bytes;
            } else {
                return LocalState::Corrupted { file: file.path.clone() };
            }
        } else if let Ok(meta) = std::fs::metadata(part_path(&path)) {
            any = true;
            present += meta.len().min(file.bytes);
        }
    }
    if complete == files.len() {
        LocalState::Available
    } else if any {
        LocalState::Partial { present_bytes: present, total_bytes: total }
    } else {
        LocalState::Missing
    }
}

/// Hashes every file and compares with its spec. Slow for large models; run off the async runtime.
pub fn verify_files(dir: &Path, files: &[FileSpec]) -> Result<()> {
    for file in files {
        let path = dir.join(&file.path);
        let meta = std::fs::metadata(&path)
            .with_context(|| format!("{} is missing", file.path))?;
        if meta.len() != file.bytes {
            bail!("{} has {} bytes, expected {}", file.path, meta.len(), file.bytes);
        }
        let digest = sha256_file_blocking(&path)?;
        if !digest.eq_ignore_ascii_case(&file.sha256) {
            bail!("{} failed its checksum", file.path);
        }
    }
    Ok(())
}

fn sha256_file_blocking(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".part");
    path.with_file_name(name)
}

/// Downloads every missing file of a model from `base_url/<file.path>` into `dir`.
///
/// `on_progress` is called at most every 250 ms. Files already present with the right size are
/// skipped (they were hash-checked when downloaded). On a hash mismatch the partial file is deleted
/// and the error names the file.
pub async fn download_files<F>(
    base_url: &str,
    dir: &Path,
    files: &[FileSpec],
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(FetchProgress) + Send,
{
    tokio::fs::create_dir_all(dir)
        .await
        .with_context(|| format!("cannot create {}", dir.display()))?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(60 * 60))
        .user_agent("meetily-model-fetch")
        .build()?;

    let total: u64 = files.iter().map(|f| f.bytes).sum();
    let mut done_before: u64 = 0;
    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    for file in files {
        let target = dir.join(&file.path);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if tokio::fs::metadata(&target).await.map(|m| m.len() == file.bytes).unwrap_or(false) {
            done_before += file.bytes;
            continue;
        }
        let url = format!("{}/{}", base_url.trim_end_matches('/'), file.path);
        let part = part_path(&target);

        let mut attempts = 0;
        loop {
            attempts += 1;
            let result = fetch_one(
                &client,
                &url,
                &part,
                file,
                cancel,
                |file_bytes| {
                    let downloaded = done_before + file_bytes;
                    if last_emit.elapsed() >= Duration::from_millis(250) {
                        last_emit = Instant::now();
                        let secs = started.elapsed().as_secs_f64().max(0.001);
                        on_progress(FetchProgress::new(
                            downloaded,
                            total,
                            downloaded as f64 / secs / (1024.0 * 1024.0),
                            &file.path,
                        ));
                    }
                },
            )
            .await;
            match result {
                Ok(()) => break,
                Err(e) if is_cancelled(&e) => return Err(e),
                Err(e) if attempts < 3 && is_retryable(&e) => {
                    log::warn!("model download of {} failed (attempt {}): {}", file.path, attempts, e);
                    tokio::time::sleep(Duration::from_secs(2 * attempts as u64)).await;
                }
                Err(e) => return Err(e.context(format!("downloading {}", file.path))),
            }
        }

        tokio::fs::rename(&part, &target)
            .await
            .with_context(|| format!("cannot move {} into place", file.path))?;
        done_before += file.bytes;
    }

    let secs = started.elapsed().as_secs_f64().max(0.001);
    on_progress(FetchProgress::new(total, total, total as f64 / secs / (1024.0 * 1024.0), ""));
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("checksum mismatch for {0}")]
struct ChecksumMismatch(String);

fn is_retryable(error: &anyhow::Error) -> bool {
    if error.downcast_ref::<ChecksumMismatch>().is_some() {
        return true; // the bad part file was deleted; a fresh download may succeed
    }
    error
        .downcast_ref::<reqwest::Error>()
        .map(|e| e.is_timeout() || e.is_connect() || e.is_body() || e.status().map(|s| s.is_server_error()).unwrap_or(false))
        .unwrap_or(false)
}

async fn fetch_one<P: FnMut(u64)>(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    spec: &FileSpec,
    cancel: &CancellationToken,
    mut progress: P,
) -> Result<()> {
    // Hash what an earlier attempt already wrote so the final digest covers the whole file.
    let mut hasher = Sha256::new();
    let mut have: u64 = 0;
    if let Ok(mut f) = tokio::fs::File::open(part).await {
        let len = f.metadata().await?.len();
        if len > spec.bytes {
            drop(f);
            tokio::fs::remove_file(part).await.ok();
        } else {
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = f.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                have += n as u64;
            }
        }
    }

    if have < spec.bytes {
        let mut request = client.get(url);
        if have > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={}-", have));
        }
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(FetchCancelled.into()),
            r = request.send() => r?,
        };
        let status = response.status();
        if have > 0 && status == reqwest::StatusCode::OK {
            // Server ignored the range: start over.
            hasher = Sha256::new();
            have = 0;
        } else if !(status.is_success()) {
            return Err(anyhow!("server returned {}", status));
        }

        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(have > 0)
            .truncate(have == 0)
            .open(part)
            .await?;
        let mut stream = response.bytes_stream();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    out.flush().await.ok();
                    return Err(FetchCancelled.into());
                }
                n = stream.next() => n,
            };
            let Some(chunk) = next else { break };
            let chunk = chunk?;
            if have + chunk.len() as u64 > spec.bytes {
                drop(out);
                tokio::fs::remove_file(part).await.ok();
                bail!("{} is larger than expected", spec.path);
            }
            out.write_all(&chunk).await?;
            hasher.update(&chunk);
            have += chunk.len() as u64;
            progress(have);
        }
        out.flush().await?;
        out.sync_all().await.ok();
    }

    if have != spec.bytes {
        return Err(anyhow!("{}: received {} of {} bytes", spec.path, have, spec.bytes));
    }
    let digest = hex(&hasher.finalize());
    if !digest.eq_ignore_ascii_case(&spec.sha256) {
        tokio::fs::remove_file(part).await.ok();
        return Err(ChecksumMismatch(spec.path.clone()).into());
    }
    Ok(())
}

/// Deletes a model's files (and partial downloads). Leaves unrelated files in `dir` alone.
pub async fn delete_files(dir: &Path, files: &[FileSpec]) -> Result<()> {
    for file in files {
        let path = dir.join(&file.path);
        for p in [path.clone(), part_path(&path)] {
            match tokio::fs::remove_file(&p).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("cannot delete {}", p.display())),
            }
        }
    }
    // Remove the directory if it is now empty; ignore failures (it may hold other files).
    let _ = tokio::fs::remove_dir(dir).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_state_json_matches_frontend_contract() {
        let partial = LocalState::Partial { present_bytes: 1, total_bytes: 2 };
        assert_eq!(
            serde_json::to_value(&partial).unwrap(),
            serde_json::json!({"state": "partial", "presentBytes": 1, "totalBytes": 2})
        );
        assert_eq!(serde_json::to_value(&LocalState::Available).unwrap(), serde_json::json!({"state": "available"}));
    }

    fn spec(path: &str, content: &[u8]) -> FileSpec {
        FileSpec {
            path: path.into(),
            bytes: content.len() as u64,
            sha256: hex(&Sha256::digest(content)),
        }
    }

    #[test]
    fn local_state_reports_each_case() {
        let dir = tempfile::tempdir().unwrap();
        let a = spec("a.bin", b"hello");
        let b = spec("sub/b.bin", b"world!");
        let files = vec![a.clone(), b.clone()];
        assert_eq!(local_state(dir.path(), &files), LocalState::Missing);

        std::fs::write(dir.path().join("a.bin"), b"hello").unwrap();
        assert!(matches!(local_state(dir.path(), &files), LocalState::Partial { present_bytes: 5, total_bytes: 11 }));

        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/b.bin.part"), b"wor").unwrap();
        assert!(matches!(local_state(dir.path(), &files), LocalState::Partial { present_bytes: 8, .. }));

        std::fs::write(dir.path().join("sub/b.bin"), b"world!").unwrap();
        assert_eq!(local_state(dir.path(), &files), LocalState::Available);
        verify_files(dir.path(), &files).unwrap();

        std::fs::write(dir.path().join("sub/b.bin"), b"worl").unwrap();
        assert_eq!(local_state(dir.path(), &files), LocalState::Corrupted { file: "sub/b.bin".into() });
    }

    #[test]
    fn verify_detects_same_size_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let a = spec("a.bin", b"hello");
        std::fs::write(dir.path().join("a.bin"), b"jello").unwrap();
        assert!(verify_files(dir.path(), &[a]).is_err());
    }

    #[test]
    fn progress_percent_is_clamped() {
        assert_eq!(FetchProgress::new(5, 10, 0.0, "").percent, 50);
        assert_eq!(FetchProgress::new(0, 0, 0.0, "").percent, 0);
        assert_eq!(FetchProgress::new(20, 10, 0.0, "").percent, 100);
    }

    #[tokio::test]
    async fn delete_files_removes_parts_and_ignores_missing() {
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("m");
        std::fs::create_dir_all(&model_dir).unwrap();
        let a = spec("a.bin", b"hello");
        std::fs::write(model_dir.join("a.bin.part"), b"he").unwrap();
        delete_files(&model_dir, &[a, spec("b.bin", b"x")]).await.unwrap();
        assert!(!model_dir.exists());
    }
}
