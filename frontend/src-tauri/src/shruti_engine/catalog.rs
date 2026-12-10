//! Shruti model catalog (FR-1.4): which languages and variants exist and where to fetch them.
//!
//! The default catalog is `resources/shruti_models.json`, compiled in. A user or deployment can
//! add languages without a rebuild by placing a catalog with the same schema at
//! `<models dir>/shruti/catalog.json`; its languages replace or extend the built-in ones.
//! `scripts/gen_shruti_catalog.py` writes entries from the Hugging Face `MANIFEST.json`.

use crate::model_fetch::FileSpec;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const BUILTIN: &str = include_str!("../../resources/shruti_models.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Variant {
    /// 4-bit weights: smallest download, ~1 GB RAM once loaded. Default on machines with 8 GB+.
    #[serde(rename = "4bit")]
    FourBit,
    /// int8 weights: 53 MB download, ~120 MB RAM.
    #[serde(rename = "int8")]
    Int8,
}

impl Variant {
    pub fn as_str(self) -> &'static str {
        match self {
            Variant::FourBit => "4bit",
            Variant::Int8 => "int8",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "4bit" | "fp32" | "onnx" => Some(Variant::FourBit),
            "int8" | "onnx-int8" => Some(Variant::Int8),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantSpec {
    /// Directory in the repository, e.g. `ta/onnx`.
    pub dir: String,
    #[serde(default)]
    pub approx_ram_mb: u32,
    pub files: Vec<FileSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageSpec {
    pub code: String,
    pub name: String,
    pub display_name: String,
    pub variants: BTreeMap<Variant, VariantSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub schema: u32,
    pub repository: String,
    pub revision: String,
    pub base_url: String,
    #[serde(default)]
    pub license: String,
    pub languages: Vec<LanguageSpec>,
}

/// A downloadable model: one language in one variant. Its id is `shruti-<code>-<variant>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelId {
    pub language: String,
    pub variant: Variant,
}

impl ModelId {
    pub fn parse(id: &str) -> Option<Self> {
        let rest = id.strip_prefix("shruti-")?;
        let (language, variant) = rest.rsplit_once('-')?;
        if language.is_empty() {
            return None;
        }
        Some(Self { language: language.to_string(), variant: Variant::parse(variant)? })
    }

    pub fn to_id(&self) -> String {
        format!("shruti-{}-{}", self.language, self.variant.as_str())
    }
}

impl Catalog {
    pub fn builtin() -> Self {
        serde_json::from_str(BUILTIN).expect("built-in Shruti catalog is valid JSON")
    }

    /// Built-in catalog merged with `<shruti_dir>/catalog.json` if present and valid.
    pub fn load(shruti_dir: &Path) -> Self {
        let mut catalog = Self::builtin();
        let path = shruti_dir.join("catalog.json");
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Catalog>(&bytes) {
                Ok(extra) => catalog.merge(extra),
                Err(e) => log::warn!("ignoring {}: {}", path.display(), e),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("cannot read {}: {}", path.display(), e),
        }
        catalog
    }

    fn merge(&mut self, extra: Catalog) {
        for lang in extra.languages {
            // Extra languages keep their own source: rewrite their dirs relative to the base URL.
            let lang = if extra.base_url != self.base_url {
                LanguageSpec {
                    variants: lang
                        .variants
                        .into_iter()
                        .map(|(v, mut spec)| {
                            spec.dir = format!("{}/{}", extra.base_url.trim_end_matches('/'), spec.dir);
                            (v, spec)
                        })
                        .collect(),
                    ..lang
                }
            } else {
                lang
            };
            match self.languages.iter_mut().find(|l| l.code == lang.code) {
                Some(existing) => *existing = lang,
                None => self.languages.push(lang),
            }
        }
    }

    pub fn language(&self, code: &str) -> Option<&LanguageSpec> {
        self.languages.iter().find(|l| l.code == code)
    }

    pub fn variant(&self, id: &ModelId) -> Option<&VariantSpec> {
        self.language(&id.language)?.variants.get(&id.variant)
    }

    /// URL that a variant's files are fetched from (each file's `path` is appended).
    pub fn url_for(&self, spec: &VariantSpec) -> String {
        if spec.dir.starts_with("https://") {
            spec.dir.clone()
        } else {
            format!("{}/{}", self.base_url.trim_end_matches('/'), spec.dir)
        }
    }

    pub fn model_ids(&self) -> Vec<ModelId> {
        self.languages
            .iter()
            .flat_map(|l| l.variants.keys().map(|v| ModelId { language: l.code.clone(), variant: *v }))
            .collect()
    }
}

/// FR-1.5: int8 on machines with under 8 GB of RAM, otherwise the 4-bit build.
pub fn default_variant_for_ram(total_ram_bytes: u64) -> Variant {
    const EIGHT_GB: u64 = 8 * 1024 * 1024 * 1024;
    // Machines sold as "8 GB" report slightly less; treat anything under 7.5 GiB as low memory.
    if total_ram_bytes < EIGHT_GB - EIGHT_GB / 16 {
        Variant::Int8
    } else {
        Variant::FourBit
    }
}

pub fn default_variant() -> Variant {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    default_variant_for_ram(sys.total_memory())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_has_tamil_in_both_variants() {
        let c = Catalog::builtin();
        let ta = c.language("ta").unwrap();
        assert_eq!(ta.variants.len(), 2);
        for (variant, spec) in &ta.variants {
            assert_eq!(spec.files.len(), 4, "{variant:?}");
            assert!(spec.files.iter().all(|f| f.sha256.len() == 64 && f.bytes > 0));
            assert!(spec.files.iter().any(|f| f.path == "shruti.json"));
        }
        assert!(c.base_url.contains(&c.revision), "downloads must pin a revision");
    }

    #[test]
    fn model_ids_round_trip() {
        let id = ModelId::parse("shruti-ta-int8").unwrap();
        assert_eq!(id, ModelId { language: "ta".into(), variant: Variant::Int8 });
        assert_eq!(id.to_id(), "shruti-ta-int8");
        assert_eq!(ModelId::parse("shruti-kok-4bit").unwrap().language, "kok");
        assert!(ModelId::parse("parakeet-tdt").is_none());
        assert!(ModelId::parse("shruti--int8").is_none());
        assert!(ModelId::parse("shruti-ta-fp16").is_none());
    }

    #[test]
    fn ram_threshold() {
        let gb = 1024u64 * 1024 * 1024;
        assert_eq!(default_variant_for_ram(4 * gb), Variant::Int8);
        assert_eq!(default_variant_for_ram(7 * gb), Variant::Int8);
        assert_eq!(default_variant_for_ram(8 * gb), Variant::FourBit);
        assert_eq!(default_variant_for_ram(7 * gb + 900 * 1024 * 1024), Variant::FourBit);
        assert_eq!(default_variant_for_ram(16 * gb), Variant::FourBit);
    }

    #[test]
    fn user_catalog_extends_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let extra = serde_json::json!({
            "schema": 1, "repository": "x/y", "revision": "abc",
            "baseUrl": "https://example.invalid/resolve/abc",
            "languages": [{"code": "hi", "name": "Hindi", "displayName": "Shruti (Hindi + English)",
                "variants": {"int8": {"dir": "hi/onnx-int8", "files": []}}}]
        });
        std::fs::write(dir.path().join("catalog.json"), extra.to_string()).unwrap();
        let c = Catalog::load(dir.path());
        assert!(c.language("ta").is_some());
        let hi = ModelId::parse("shruti-hi-int8").unwrap();
        assert_eq!(c.url_for(c.variant(&hi).unwrap()), "https://example.invalid/resolve/abc/hi/onnx-int8");

        std::fs::write(dir.path().join("catalog.json"), "{not json").unwrap();
        assert_eq!(Catalog::load(dir.path()).languages.len(), Catalog::builtin().languages.len());
    }
}
