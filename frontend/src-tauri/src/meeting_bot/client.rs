//! HTTP client for the local meeting bot service (`bot/`, docs/MEETING_BOT.md).
//! Talks only to the address the user configured; never follows redirects elsewhere.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotRecording {
    pub seconds: f64,
    pub bytes: u64,
    #[serde(default)]
    pub tracks: u32,
}

/// A bot as the service reports it. Unknown fields are ignored so the service can grow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotJob {
    pub id: String,
    pub title: String,
    pub url: String,
    pub platform: String,
    pub bot_name: String,
    pub start_at: String,
    pub status: String,
    pub created_at: String,
    #[serde(default)]
    pub joined_at: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub end_reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub recording: Option<BotRecording>,
    #[serde(default)]
    pub screenshot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NewBotJob {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_minutes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub service: String,
    pub version: String,
}

/// Checks a service address: http(s), a host, no credentials, query or path.
pub fn normalise_base_url(raw: &str) -> Result<String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| anyhow!("Enter an address like http://127.0.0.1:8787"))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("The address must start with http:// or https://");
    }
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        bail!("Enter an address like http://127.0.0.1:8787");
    }
    if url.query().is_some() || url.fragment().is_some() || !(url.path() == "/" || url.path().is_empty()) {
        bail!("Enter only the address and port, without a path");
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// True for addresses on this machine.
pub fn is_loopback(base_url: &str) -> bool {
    reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .is_some_and(|h| h == "localhost" || h == "127.0.0.1" || h == "[::1]" || h == "::1")
}

pub struct BotClient {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl BotClient {
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self { base: normalise_base_url(base_url)?, token: token.trim().to_string(), http })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    async fn check(resp: reqwest::Response) -> Result<reqwest::Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        #[derive(Deserialize)]
        struct ErrorBody {
            error: String,
        }
        let message = resp.json::<ErrorBody>().await.map(|b| b.error).unwrap_or_default();
        match status.as_u16() {
            401 => bail!("The bot service refused the access token. Copy the token it printed at startup."),
            _ if !message.is_empty() => bail!("{}", message),
            code => bail!("The bot service answered with HTTP {}", code),
        }
    }

    fn connect_error(&self, e: reqwest::Error) -> anyhow::Error {
        if e.is_connect() || e.is_timeout() {
            anyhow!("Cannot reach the bot service at {}. Is it running?", self.base)
        } else {
            anyhow!("Bot service request failed: {}", e)
        }
    }

    pub async fn health(&self) -> Result<Health> {
        let resp = self.http.get(self.url("/health")).timeout(Duration::from_secs(10)).send().await.map_err(|e| self.connect_error(e))?;
        let health: Health = Self::check(resp).await?.json().await.context("unexpected reply from /health")?;
        if health.service != "meetily-bot" {
            bail!("{} is not a Meetily bot service", self.base);
        }
        // /health needs no token: confirm the token too.
        self.list().await?;
        Ok(health)
    }

    pub async fn list(&self) -> Result<Vec<BotJob>> {
        #[derive(Deserialize)]
        struct Jobs {
            jobs: Vec<BotJob>,
        }
        let resp = self.http.get(self.url("/jobs")).bearer_auth(&self.token).timeout(Duration::from_secs(15)).send().await.map_err(|e| self.connect_error(e))?;
        Ok(Self::check(resp).await?.json::<Jobs>().await.context("unexpected reply from /jobs")?.jobs)
    }

    pub async fn create(&self, job: &NewBotJob) -> Result<BotJob> {
        let resp = self.http.post(self.url("/jobs")).bearer_auth(&self.token).json(job).timeout(Duration::from_secs(15)).send().await.map_err(|e| self.connect_error(e))?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn stop(&self, id: &str) -> Result<BotJob> {
        let resp = self.http.post(self.url(&format!("/jobs/{}/stop", id_segment(id)?))).bearer_auth(&self.token).timeout(Duration::from_secs(15)).send().await.map_err(|e| self.connect_error(e))?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        let resp = self.http.delete(self.url(&format!("/jobs/{}", id_segment(id)?))).bearer_auth(&self.token).timeout(Duration::from_secs(15)).send().await.map_err(|e| self.connect_error(e))?;
        Self::check(resp).await?;
        Ok(())
    }

    /// Streams the recording to `dest` (written to `dest.part`, renamed when complete) and checks it is a WAV.
    pub async fn download_recording(&self, id: &str, dest: &Path) -> Result<u64> {
        let mut resp = Self::check(
            self.http.get(self.url(&format!("/jobs/{}/recording", id_segment(id)?))).bearer_auth(&self.token).send().await.map_err(|e| self.connect_error(e))?,
        )
        .await?;
        let expected = resp.content_length();
        let part = dest.with_extension("wav.part");
        let mut file = tokio::fs::File::create(&part).await.with_context(|| format!("creating {}", part.display()))?;
        let mut written = 0u64;
        let mut head = Vec::with_capacity(12);
        while let Some(chunk) = resp.chunk().await.context("download interrupted")? {
            if head.len() < 12 {
                head.extend_from_slice(&chunk[..chunk.len().min(12 - head.len())]);
            }
            file.write_all(&chunk).await?;
            written += chunk.len() as u64;
        }
        file.flush().await?;
        drop(file);
        if expected.is_some_and(|n| n != written) || head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("The downloaded recording is incomplete or not a WAV file");
        }
        tokio::fs::rename(&part, dest).await?;
        Ok(written)
    }
}

/// Job ids are UUIDs; anything else is refused before it reaches a URL.
fn id_segment(id: &str) -> Result<&str> {
    if id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        Ok(id)
    } else {
        bail!("Invalid bot id")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_are_checked() {
        assert_eq!(normalise_base_url(" http://127.0.0.1:8787/ ").unwrap(), "http://127.0.0.1:8787");
        assert_eq!(normalise_base_url("https://bot.lan:9000").unwrap(), "https://bot.lan:9000");
        for bad in ["127.0.0.1:8787", "ftp://x", "http://u:p@h:1", "http://h:1/jobs", "http://h:1/?a=1", ""] {
            assert!(normalise_base_url(bad).is_err(), "{bad}");
        }
        assert!(is_loopback("http://127.0.0.1:8787"));
        assert!(is_loopback("http://localhost:8787"));
        assert!(!is_loopback("http://192.168.1.5:8787"));
    }

    #[test]
    fn ids_are_validated() {
        assert!(id_segment("2b1f7c3e-0f4e-4a8e-9a43-6b8c2d1e0f11").is_ok());
        assert!(id_segment("../token").is_err());
        assert!(id_segment("2b1f7c3e-0f4e-4a8e-9a43-6b8c2d1e0f1/").is_err());
    }

    #[test]
    fn job_json_from_the_service_parses() {
        let json = r#"{"id":"2b1f7c3e-0f4e-4a8e-9a43-6b8c2d1e0f11","title":"Standup","url":"https://meet.google.com/abc-defg-hij",
          "platform":"google-meet","botName":"Meetily Notetaker","startAt":"2026-12-10T10:00:00.000Z","status":"finished",
          "createdAt":"2026-12-10T09:00:00.000Z","limits":{"lobbyTimeoutMs":1},"endReason":"alone",
          "recording":{"seconds":1800.5,"bytes":57616044,"tracks":3}}"#;
        let job: BotJob = serde_json::from_str(json).unwrap();
        assert_eq!(job.status, "finished");
        assert_eq!(job.recording.unwrap().tracks, 3);
    }

    /// Runs against a real bot service. Start it with a seeded finished job, then:
    /// MEETING_BOT_TEST_URL=http://127.0.0.1:8799 MEETING_BOT_TEST_TOKEN=... MEETING_BOT_TEST_FINISHED_ID=<uuid>
    /// cargo test -p meetily --lib meeting_bot::client::service_tests -- --ignored
    mod service_tests {
        use super::super::*;

        fn env() -> Option<(String, String, String)> {
            Some((
                std::env::var("MEETING_BOT_TEST_URL").ok()?,
                std::env::var("MEETING_BOT_TEST_TOKEN").ok()?,
                std::env::var("MEETING_BOT_TEST_FINISHED_ID").ok()?,
            ))
        }

        #[tokio::test]
        #[ignore]
        async fn talks_to_a_running_bot_service() {
            let (url, token, finished) = env().expect("set MEETING_BOT_TEST_URL, _TOKEN and _FINISHED_ID");

            let wrong = BotClient::new(&url, "wrong-token").unwrap();
            let refused = wrong.health().await.unwrap_err().to_string();
            assert!(refused.contains("refused the access token"), "{refused}");
            let nobody = BotClient::new("http://127.0.0.1:1", &token).unwrap();
            assert!(nobody.list().await.unwrap_err().to_string().contains("Is it running?"));

            let client = BotClient::new(&url, &token).unwrap();
            assert!(client.health().await.unwrap().ok);

            // Schedule a day ahead so no browser starts, then cancel and delete it.
            let job = client
                .create(&NewBotJob {
                    url: "https://meet.google.com/abc-defg-hij".into(),
                    title: Some("Rust client check".into()),
                    start_at: Some((chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339()),
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(job.status, "scheduled");
            assert_eq!(job.platform, "google-meet");
            assert!(client.list().await.unwrap().iter().any(|j| j.id == job.id));
            assert_eq!(client.stop(&job.id).await.unwrap().status, "cancelled");
            client.delete(&job.id).await.unwrap();
            assert!(!client.list().await.unwrap().iter().any(|j| j.id == job.id));

            let bad = client.create(&NewBotJob { url: "https://example.com/x".into(), ..Default::default() }).await;
            assert!(bad.is_err());

            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("rec.wav");
            let bytes = client.download_recording(&finished, &dest).await.unwrap();
            assert_eq!(std::fs::metadata(&dest).unwrap().len(), bytes);
            assert!(!dir.path().join("rec.wav.part").exists());
            let wav = std::fs::read(&dest).unwrap();
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        }
    }
}
