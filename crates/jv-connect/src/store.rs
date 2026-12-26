//! Private files: readable by this user only, replaced in one step so a crash never leaves half
//! a file. On Windows they sit in the person's own profile folder.

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: PathBuf) -> Result<Self> {
        let s = Self { dir };
        s.make_dir()?;
        Ok(s)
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
