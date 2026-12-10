//! User settings for Shruti decoding, stored in `<models>/shruti/settings.json`.

use super::model::{DecodeOptions, LoopPolicy};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShrutiSettings {
    /// "auto" detects the model's language or English per segment; "en" forces English
    /// (the model card recommends this for Indian-accented English); a language code forces it.
    pub language_mode: String,
    /// 5 = the engine's beam search, 1 = greedy (faster, slightly less accurate).
    pub beams: usize,
    /// Cut repeated loops ("cut") or keep the output as the model wrote it ("off").
    pub loops: String,
    /// Names and product terms for this workspace (FR-1.7). Shruti has no hotword input, so these
    /// are passed to the summary prompt as correct spellings instead.
    pub keywords: Vec<String>,
}

impl Default for ShrutiSettings {
    fn default() -> Self {
        Self { language_mode: "auto".into(), beams: 5, loops: "off".into(), keywords: vec![] }
    }
}

impl ShrutiSettings {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
            .map(Self::sanitised)
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(".settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, dir.join("settings.json"))
    }

    pub fn sanitised(mut self) -> Self {
        self.language_mode = self.language_mode.trim().to_lowercase();
        if self.language_mode.is_empty() {
            self.language_mode = "auto".into();
        }
        self.beams = self.beams.clamp(1, 8);
        if self.loops != "cut" {
            self.loops = "off".into();
        }
        let mut seen = std::collections::HashSet::new();
        self.keywords = self
            .keywords
            .into_iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty() && k.chars().count() <= 64 && seen.insert(k.to_lowercase()))
            .take(200)
            .collect();
        self
    }

    pub fn decode_options(&self) -> DecodeOptions {
        DecodeOptions {
            language: if self.language_mode == "auto" { None } else { Some(self.language_mode.clone()) },
            beams: self.beams,
            loops: if self.loops == "cut" { LoopPolicy::Cut } else { LoopPolicy::Off },
            ..DecodeOptions::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitise_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let s = ShrutiSettings {
            language_mode: " EN ".into(),
            beams: 0,
            loops: "weird".into(),
            keywords: vec![" Priya ".into(), "priya".into(), "".into(), "Meetily".into()],
        }
        .sanitised();
        assert_eq!(s.language_mode, "en");
        assert_eq!(s.beams, 1);
        assert_eq!(s.loops, "off");
        assert_eq!(s.keywords, vec!["Priya", "Meetily"]);
        s.save(dir.path()).unwrap();
        assert_eq!(ShrutiSettings::load(dir.path()), s);
        assert_eq!(s.decode_options().language.as_deref(), Some("en"));
        assert_eq!(ShrutiSettings::default().decode_options().language, None);
    }

    #[test]
    fn missing_or_bad_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ShrutiSettings::load(dir.path()), ShrutiSettings::default());
        std::fs::write(dir.path().join("settings.json"), "nope").unwrap();
        assert_eq!(ShrutiSettings::load(dir.path()), ShrutiSettings::default());
    }
}
