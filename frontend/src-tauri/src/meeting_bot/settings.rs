//! Connection settings for the meeting bot service, kept in `<app data>/meeting_bot/settings.json`.
//! The access token stays in the backend: the UI only learns whether one is available.

use super::client::{is_loopback, normalise_base_url};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, Runtime};

pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8787";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredSettings {
    pub base_url: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default = "yes")]
    pub auto_import: bool,
}

fn yes() -> bool {
    true
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self { base_url: DEFAULT_BASE_URL.to_string(), token: None, auto_import: true }
    }
}

/// What the UI sees.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub base_url: String,
    pub has_token: bool,
    /// "saved", "bot-folder" (read from the bot's own token file on this machine) or "none".
    pub token_source: String,
    pub auto_import: bool,
}

pub fn dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf> {
    let dir = app.path().app_data_dir().context("app data folder unavailable")?.join("meeting_bot");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn load<R: Runtime>(app: &AppHandle<R>) -> Result<StoredSettings> {
    load_from(&dir(app)?.join("settings.json"))
}

pub fn load_from(path: &Path) -> Result<StoredSettings> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text).context("meeting bot settings are unreadable")?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StoredSettings::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save<R: Runtime>(app: &AppHandle<R>, settings: &StoredSettings) -> Result<()> {
    write_private(&dir(app)?.join("settings.json"), serde_json::to_string_pretty(settings)?.as_bytes())
}

/// Atomic write; owner-only on Unix because the file holds the token.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Applies a change from the UI. `token`: None keeps the saved one, Some("") clears it.
pub fn apply(current: &StoredSettings, base_url: &str, token: Option<&str>, auto_import: bool) -> Result<StoredSettings> {
    let token = match token.map(str::trim) {
        None => current.token.clone(),
        Some("") => None,
        Some(t) => {
            if t.len() > 512 || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
                anyhow::bail!("The token should be a single line without spaces");
            }
            Some(t.to_string())
        }
    };
    Ok(StoredSettings { base_url: normalise_base_url(base_url)?, token, auto_import })
}

/// The bot writes its token to `~/.meetily-bot/token`; when it runs on this machine, use that.
fn bot_folder_token<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let path = app.path().home_dir().ok()?.join(".meetily-bot").join("token");
    let token = std::fs::read_to_string(path).ok()?.trim().to_string();
    (!token.is_empty() && token.len() <= 512).then_some(token)
}

pub fn token<R: Runtime>(app: &AppHandle<R>, settings: &StoredSettings) -> (Option<String>, &'static str) {
    if let Some(t) = settings.token.clone().filter(|t| !t.is_empty()) {
        return (Some(t), "saved");
    }
    if is_loopback(&settings.base_url) {
        if let Some(t) = bot_folder_token(app) {
            return (Some(t), "bot-folder");
        }
    }
    (None, "none")
}

pub fn view<R: Runtime>(app: &AppHandle<R>, settings: &StoredSettings) -> SettingsView {
    let (token, source) = token(app, settings);
    SettingsView {
        base_url: settings.base_url.clone(),
        has_token: token.is_some(),
        token_source: source.to_string(),
        auto_import: settings.auto_import,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_keeps_clears_and_checks_the_token() {
        let current = StoredSettings { token: Some("abc".into()), ..Default::default() };
        assert_eq!(apply(&current, "http://127.0.0.1:8787", None, true).unwrap().token.as_deref(), Some("abc"));
        assert_eq!(apply(&current, "http://127.0.0.1:8787", Some(""), true).unwrap().token, None);
        assert_eq!(apply(&current, "http://127.0.0.1:8787", Some(" new "), false).unwrap().token.as_deref(), Some("new"));
        assert!(apply(&current, "http://127.0.0.1:8787", Some("a b"), true).is_err());
        assert!(apply(&current, "not a url", None, true).is_err());
    }

    #[test]
    fn settings_round_trip_and_default_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(load_from(&path).unwrap(), StoredSettings::default());
        let s = StoredSettings { base_url: "http://10.0.0.2:8787".into(), token: Some("t".into()), auto_import: false };
        write_private(&path, serde_json::to_string(&s).unwrap().as_bytes()).unwrap();
        assert_eq!(load_from(&path).unwrap(), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
