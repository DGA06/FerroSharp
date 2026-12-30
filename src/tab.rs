//! An open file and its copy on disk. Autosave must never overwrite changes
//! made by someone else, e.g. by switching the Git branch.

use crate::document::Document;
use crate::editor::View;
use crate::encoding;
use crate::lexer::Language;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Autosave waits for a pause in typing.
pub const AUTOSAVE_DELAY: Duration = Duration::from_millis(600);
const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

/// Identifies a version of a file on disk.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// Changed on disk while there are unsaved changes.
    Conflict,
    /// Deleted or moved on disk.
    Deleted,
    WriteFailed(String),
}

pub struct Tab {
    pub path: PathBuf,
    pub document: Document,
    pub view: View,
    pub problem: Option<Problem>,
    stamp: Option<Stamp>,
    seen_version: u64,
    changed_at: Option<Instant>,
}

impl Tab {
    pub fn open(path: &Path) -> Result<Self, String> {
        let error = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let stamp = Stamp::of(path);
        if stamp.is_some_and(|s| s.len > MAX_FILE_SIZE) {
            return Err(error(&"Die Datei ist zu groß zum Bearbeiten."));
        }
        let bytes = std::fs::read(path).map_err(|e| error(&e))?;
        let (text, encoding) = encoding::decode(&bytes).map_err(|e| error(&e))?;
        let document = Document::new(&text, encoding, Language::from_path(path));
        Ok(Self {
            path: path.to_owned(),
            view: View::new(&document),
            document,
            problem: None,
            stamp,
            seen_version: 0,
            changed_at: None,
        })
    }

    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Autosave step. Returns how long to wait until the next one is due.
    pub fn autosave(&mut self, now: Instant) -> Option<Duration> {
        if self.document.version() != self.seen_version {
            self.seen_version = self.document.version();
            self.changed_at = Some(now);
        }
        let elapsed = now.saturating_duration_since(self.changed_at?);
        if elapsed < AUTOSAVE_DELAY {
            return Some(AUTOSAVE_DELAY - elapsed);
        }
        // A failed attempt is repeated after the next change, not in a loop.
        self.save();
        None
    }

    /// Writes unsaved changes. Returns whether everything is on disk now.
    pub fn save(&mut self) -> bool {
        self.changed_at = None;
        self.seen_version = self.document.version();
        if !self.document.is_dirty() {
            return true;
        }
        if matches!(self.problem, Some(Problem::Conflict | Problem::Deleted)) {
            return false;
        }
        match Stamp::of(&self.path) {
            None => self.problem = Some(Problem::Deleted),
            stamp if stamp != self.stamp => self.problem = Some(Problem::Conflict),
            _ => self.overwrite(),
        }
        self.problem.is_none()
    }

    /// Writes the file whatever is on disk.
    pub fn overwrite(&mut self) {
        let (bytes, encoding) = encoding::encode(&self.document.text(), self.document.encoding);
        match std::fs::write(&self.path, bytes) {
            Ok(()) => {
                self.document.encoding = encoding;
                self.document.mark_saved();
                self.stamp = Stamp::of(&self.path);
                self.problem = None;
            }
            Err(e) => self.problem = Some(Problem::WriteFailed(e.to_string())),
        }
    }

    /// Discards unsaved changes and takes over the version on disk.
    pub fn reload(&mut self) -> Result<(), String> {
        let fresh = Self::open(&self.path)?;
        self.document.replace_all_text(&fresh.document.text());
        self.document.encoding = fresh.document.encoding;
        self.document.mark_saved();
        self.stamp = fresh.stamp;
        self.seen_version = self.document.version();
        self.changed_at = None;
        self.problem = None;
        Ok(())
    }

    /// Looks for changes made outside of the IDE.
    pub fn check_disk(&mut self) {
        let stamp = Stamp::of(&self.path);
        if stamp.is_none() {
            self.problem = Some(Problem::Deleted);
        } else if stamp != self.stamp {
            if self.document.is_dirty() || self.reload().is_err() {
                self.problem = Some(Problem::Conflict);
            }
        } else if self.problem == Some(Problem::Deleted) {
            // The file came back unchanged.
            self.problem = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, content: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrosharp-tab-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn autosave_waits_for_a_pause() {
        let path = temp("pause.cs", b"\xEF\xBB\xBFa\r\n");
        let mut tab = Tab::open(&path).unwrap();
        let start = Instant::now();
        assert_eq!(tab.autosave(start), None);
        tab.document.type_text("x");
        assert_eq!(tab.autosave(start), Some(AUTOSAVE_DELAY));
        let later = start + AUTOSAVE_DELAY / 2;
        tab.document.type_text("y");
        assert_eq!(tab.autosave(later), Some(AUTOSAVE_DELAY));
        assert_eq!(std::fs::read(&path).unwrap(), b"\xEF\xBB\xBFa\r\n");
        assert_eq!(tab.autosave(later + AUTOSAVE_DELAY), None);
        assert_eq!(std::fs::read(&path).unwrap(), b"\xEF\xBB\xBFxya\r\n");
        assert!(!tab.document.is_dirty());
    }

    #[test]
    fn foreign_changes_are_never_overwritten() {
        let path = temp("conflict.cs", b"alt");
        let mut tab = Tab::open(&path).unwrap();
        tab.document.type_text("x");
        std::fs::write(&path, "von git").unwrap();
        assert!(!tab.save());
        assert_eq!(tab.problem, Some(Problem::Conflict));
        assert!(!tab.save());
        assert_eq!(std::fs::read(&path).unwrap(), b"von git");

        tab.reload().unwrap();
        assert_eq!(tab.document.text(), "von git");
        assert_eq!(tab.problem, None);
        // The discarded text is still reachable.
        tab.document.undo();
        assert_eq!(tab.document.text(), "xalt");
        tab.overwrite();
        assert_eq!(std::fs::read(&path).unwrap(), b"xalt");
    }

    #[test]
    fn unmodified_files_follow_the_disk() {
        let path = temp("follow.cs", b"alt");
        let mut tab = Tab::open(&path).unwrap();
        std::fs::write(&path, "neu und anders").unwrap();
        tab.check_disk();
        assert_eq!(tab.document.text(), "neu und anders");
        assert!(!tab.document.is_dirty() && tab.problem.is_none());

        std::fs::remove_file(&path).unwrap();
        tab.document.type_text("x");
        assert!(!tab.save());
        assert_eq!(tab.problem, Some(Problem::Deleted));
        assert!(!path.exists());
    }

    #[test]
    fn write_protection_is_reported() {
        let path = temp("readonly.cs", b"a");
        let set_readonly = |value| {
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(value);
            std::fs::set_permissions(&path, permissions).unwrap();
        };
        set_readonly(true);
        let mut tab = Tab::open(&path).unwrap();
        tab.document.type_text("x");
        assert!(!tab.save());
        assert!(matches!(tab.problem, Some(Problem::WriteFailed(_))));
        assert!(tab.document.is_dirty());
        set_readonly(false);
        assert!(tab.save() && tab.problem.is_none());
    }
}
