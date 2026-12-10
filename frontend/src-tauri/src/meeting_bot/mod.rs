//! Meeting bot integration (FR-11.5, FR-11.6; docs/MEETING_BOT.md).
//!
//! The bot service (`bot/`) joins Google Meet and Teams meetings on a machine the user runs and
//! records them. This module schedules bots through its local HTTP API and imports finished
//! recordings, so transcription and speaker identification stay on this device.

pub mod client;
pub mod commands;
pub mod importer;
pub mod settings;
