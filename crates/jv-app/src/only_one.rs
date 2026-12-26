//! One running copy per person: a locked file. A second start leaves a note for the first one,
//! which then shows its window.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

pub struct Only {
    /// Kept open: the system frees the lock when the app ends, also after a crash.
    _lock: Option<File>,
    note: PathBuf,
}

impl Only {
    /// `None` when the app is already running. If the file cannot be used at all, the app
    /// starts anyway.
    pub fn claim() -> Option<Self> {
        let dir = veilrig_core::paths::state_base()
            .unwrap_or_else(std::env::temp_dir)
            .join("assistant-jv");
        Self::claim_in(&dir)
    }

    fn claim_in(dir: &Path) -> Option<Self> {
        let _ = std::fs::create_dir_all(dir);
        let note = dir.join("show");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("running.lock"))
            .ok();
        if let Some(f) = &lock
            && matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))
        {
            let _ = File::create(&note);
            return None;
        }
        let _ = std::fs::remove_file(&note);
        Some(Self { _lock: lock, note })
    }

    /// True once after someone started the app again.
    pub fn asked_to_show(&self) -> bool {
        self.note.exists() && std::fs::remove_file(&self.note).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_one_asks_the_first_to_show_itself() {
        let dir = std::env::temp_dir().join(format!("jv-only-{}", std::process::id()));
        let first = Only::claim_in(&dir).unwrap();
        assert!(!first.asked_to_show());
        assert!(Only::claim_in(&dir).is_none());
        assert!(first.asked_to_show());
        assert!(!first.asked_to_show());
        drop(first);
        assert!(Only::claim_in(&dir).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
