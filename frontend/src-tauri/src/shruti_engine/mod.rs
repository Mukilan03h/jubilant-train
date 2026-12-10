//! Shruti speech-to-text engine (FR-1): Tamil, English and Tamil-English code-mixed speech,
//! fully offline on ONNX Runtime.
//!
//! - `catalog`: languages and variants as configuration (FR-1.4)
//! - `model`: inference, a port of the reference `shruti_onnx` decoder (FR-1.2)
//! - `engine`: download, load/unload, thread-safe transcription (FR-1.5, FR-1.6)
//! - `settings`: language mode, beams, loop handling, keywords (FR-1.7)
//! - `commands`: Tauri commands

pub mod catalog;
pub mod commands;
pub mod engine;
pub mod model;
pub mod routing;
pub mod settings;

pub use engine::{ShrutiEngine, ShrutiModelInfo};
pub use model::{DecodeOptions, ShrutiModel, ShrutiOutput};
