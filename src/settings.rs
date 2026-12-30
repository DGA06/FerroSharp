//! Settings and the last sessions, stored as JSON in the user profile.

use crate::i18n::Choice;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_RECENT: usize = 10;
pub const FONT_SIZES: RangeInclusive<f32> = 8.0..=40.0;
pub const AUTOSAVE_SECONDS: RangeInclusive<f32> = 0.2..=10.0;
pub const ZOOMS: [f32; 6] = [0.9, 1.0, 1.1, 1.25, 1.5, 1.75];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub solution: PathBuf,
    pub files: Vec<PathBuf>,
    pub active: usize,
    pub configuration: String,
    pub expanded: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Choice,
    /// Size of the whole interface, 1 is normal.
    pub zoom: f32,
    pub font_size: f32,
    /// Autosave waits for a pause in typing.
    pub autosave_seconds: f32,
    /// Show the output when a build starts.
    pub show_output: bool,
    /// Whether the user wants the last solution back on start.
    pub reopen_last: bool,
    /// Whether a solution was open at the end.
    pub reopen: bool,
    /// Look for a newer version on start.
    pub check_updates: bool,
    /// Most recent first.
    pub sessions: Vec<Session>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Choice::Automatic,
            zoom: 1.0,
            font_size: 14.0,
            autosave_seconds: 0.6,
            show_output: true,
            reopen_last: true,
            reopen: false,
            check_updates: true,
            sessions: Vec::new(),
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let dir = variable("FERROSHARP_CONFIG_DIR")
            .or_else(|| Some(variable("APPDATA")?.join("FerroSharp")))
            .or_else(|| Some(variable("HOME")?.join(".config/ferrosharp")))?;
        Some(dir.join("settings.json"))
    }

    pub fn load() -> Self {
        let mut settings: Self = Self::path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        settings.limit();
        settings
    }

    /// The file may have been edited by hand.
    fn limit(&mut self) {
        let limit = |value: &mut f32, range: RangeInclusive<f32>| {
            *value = value.clamp(*range.start(), *range.end());
        };
        limit(&mut self.font_size, FONT_SIZES);
        limit(&mut self.autosave_seconds, AUTOSAVE_SECONDS);
        limit(&mut self.zoom, ZOOMS[0]..=ZOOMS[ZOOMS.len() - 1]);
    }

    /// Restores the defaults but keeps the list of solutions.
    pub fn reset(&mut self) {
        *self = Self {
            reopen: self.reopen,
            sessions: std::mem::take(&mut self.sessions),
            ..Self::default()
        };
    }

    pub fn autosave_delay(&self) -> Duration {
        Duration::from_secs_f32(self.autosave_seconds)
    }

    pub fn save(&self) {
        // Losing settings is not worth interrupting the user for.
        if let Some(path) = Self::path()
            && let Some(dir) = path.parent()
            && let Ok(json) = serde_json::to_vec_pretty(self)
        {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(path, json);
        }
    }

    pub fn session(&self, solution: &Path) -> Option<&Session> {
        self.sessions.iter().find(|s| s.solution == solution)
    }

    pub fn remember(&mut self, session: Session) {
        self.sessions.retain(|s| s.solution != session.solution);
        self.sessions.insert(0, session);
        self.sessions.truncate(MAX_RECENT);
    }

    pub fn forget(&mut self, solution: &Path) {
        self.sessions.retain(|s| s.solution != solution);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_edited_files_can_be_read() {
        let old = r#"{"font_size": 99, "reopen": true, "check_updates": false,
            "sessions": [{"solution": "C:\\A.sln"}]}"#;
        let mut settings: Settings = serde_json::from_str(old).unwrap();
        settings.limit();
        assert_eq!(settings.font_size, 40.0);
        assert!(settings.reopen && settings.reopen_last && !settings.check_updates);
        assert_eq!(settings.autosave_delay(), Duration::from_secs_f32(0.6));

        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);

        settings.reset();
        assert!(settings.check_updates && settings.reopen);
        assert_eq!((settings.font_size, settings.sessions.len()), (14.0, 1));
    }
}
