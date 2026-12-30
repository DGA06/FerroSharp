//! Settings and the last sessions, stored as JSON in the user profile.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 10;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub solution: PathBuf,
    pub files: Vec<PathBuf>,
    pub active: usize,
    pub configuration: String,
    pub expanded: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub font_size: f32,
    /// Reopen the last solution on start.
    pub reopen: bool,
    /// Look for a newer version on start.
    pub check_updates: bool,
    /// Most recent first.
    pub sessions: Vec<Session>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: 14.0,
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
        settings.font_size = settings.font_size.clamp(8.0, 40.0);
        settings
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
