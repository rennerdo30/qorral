//! Persistent user settings (`settings.json` in Qorral's data folder).

use crate::host::app_data_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Check for Qorral updates automatically (at most once per day in release builds).
    #[serde(default = "default_true")]
    pub update_check: bool,
    /// `"stable"`, `"beta"`, or `None` (follows the running build: beta follows beta, stable follows stable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_channel: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { update_check: true, update_channel: None }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        app_data_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Settings {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, body).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot save {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_default_on_missing() {
        let dir = std::env::temp_dir().join(format!("qorral-settings-test-{}", std::process::id()));
        let p = dir.join("settings.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Settings::load_from(&p), Settings::default());
        let s = Settings { update_check: false, update_channel: Some("beta".into()) };
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
