//! settings.json（Services/*.cs；spec §14.2）。

mod settings_json;
mod settings_service;

pub use settings_json::{from_json, to_json};
pub use settings_service::SettingsService;
