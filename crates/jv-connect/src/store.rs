//! Private files: readable by this user only, replaced in one step so a crash never leaves half
//! a file. On Windows they sit in the person's own profile folder.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    /// True after "Delete my data". Held during every write, so none is under way when it changes.
    closed: Arc<Mutex<bool>>,
}

impl Store {
    pub fn open(dir: PathBuf) -> Result<Self> {
        let s = Self {
            dir,
            closed: Arc::default(),
        };
        s.make_dir()?;
        Ok(s)
    }

    fn closed(&self) -> MutexGuard<'_, bool> {
        self.closed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From now on nothing is written, until [`reopen`](Self::reopen).
    pub fn close(&self) {
        *self.closed() = true;
    }

    /// Allow writing again; the folder is made by the next [`save`](Self::save).
    pub fn reopen(&self) {
        *self.closed() = false;
    }

    fn make_dir(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .context("I cannot create my folder on this computer. Please check the free space.")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    /// [`load`](Self::load) for a list of things: when some of it cannot be read (another version
    /// wrote it), the rest is kept, and the file as it was stays next to it.
    pub fn load_list<T: DeserializeOwned + Default>(
        &self,
        name: &str,
        pick: impl Fn(serde_json::Value) -> Option<T>,
    ) -> T {
        let path = self.dir.join(name);
        if let Ok(bytes) = std::fs::read(&path)
            && serde_json::from_slice::<T>(&bytes).is_err()
            && let Some(v) = serde_json::from_slice(&bytes).ok().and_then(pick)
        {
            tracing::warn!("a part of {name} could not be read");
            // The copy keeps the rights of the file: only this person can read it.
            let _ = std::fs::copy(&path, self.dir.join(format!("{name}.damaged")));
            return v;
        }
        self.load(name)
    }

    /// The saved value, or the default when there is none. A damaged file is set aside, not
    /// overwritten.
    pub fn load<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        let path = self.dir.join(name);
        let Ok(bytes) = std::fs::read(&path) else {
            return T::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            tracing::warn!("{name} was damaged and has been set aside");
            let _ = std::fs::rename(&path, self.dir.join(format!("{name}.damaged")));
            T::default()
        })
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        let closed = self.closed();
        if *closed {
            bail!("Your data has just been deleted, so nothing is saved now.");
        }
        self.make_dir()?;
        let bytes = serde_json::to_vec_pretty(value)?;
        let tmp = self
            .dir
            .join(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
        let res =
            write_private(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, self.dir.join(name)));
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res.context("I could not save this on your computer. Please check the free space.")
    }

    pub fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.dir.join(name));
    }

    pub fn delete_all(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context(
                "I could not delete every file. Please close other programs and try again.",
            ),
            _ => Ok(()),
        }
    }
}

/// The entries of a list that can be read.
pub fn readable<T: DeserializeOwned>(list: &serde_json::Value) -> Option<Vec<T>> {
    let one = |v: &serde_json::Value| T::deserialize(v).ok();
    Some(list.as_array()?.iter().filter_map(one).collect())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}
