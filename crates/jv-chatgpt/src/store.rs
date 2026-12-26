//! The private folder: who is registered, their tokens, and the lock shared by running copies.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const ACCOUNT: &str = "chatgpt.json";
const HOST: &str = "host-id";
const LOCK: &str = "chatgpt.lock";

// No `Debug` on purpose: neither type may end up in a log.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    /// The client id OpenAI issued to this installation for this account.
    pub client_id: Option<String>,
    /// The account that client id belongs to.
    pub sub: Option<String>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    pub tokens: Option<Tokens>,
    /// The sign-in stopped working by itself, as opposed to the person signing out.
    #[serde(default)]
    pub ended: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub id: String,
    /// Unix seconds.
    pub expires_at: u64,
    pub scopes: Vec<String>,
}

pub fn prepare(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("cannot make {} private", dir.display()))?;
    }
    Ok(())
}

fn private(opts: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts
}

/// Replace a file in one step, so a crash leaves either the old or the new content.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let write = || {
        let mut f = private(OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // On Windows a virus scanner may hold the old file for a moment.
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, path) {
                Err(_) if cfg!(windows) && tries < 10 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                r => return r,
            }
        }
    };
    let r = write();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// The id of this installation. Made once and kept for ever; it is not a credential.
pub fn host_id(dir: &Path) -> Result<String> {
    let path = dir.join(HOST);
    let read = || {
        let text = std::fs::read_to_string(&path).ok()?;
        uuid::Uuid::parse_str(text.trim()).ok()
    };
    let id = match read() {
        Some(id) => id,
        None => {
            write_atomic(&path, uuid::Uuid::new_v4().to_string().as_bytes())
                .with_context(|| format!("cannot write {}", path.display()))?;
            // Read it back, so two copies starting together agree on the last one written.
            read().with_context(|| format!("cannot read {}", path.display()))?
        }
    };
    Ok(format!("urn:uuid:{id}"))
}

/// `None` when the file is damaged; a missing file is an empty account.
pub fn load(dir: &Path) -> std::io::Result<Option<Saved>> {
    match std::fs::read(dir.join(ACCOUNT)) {
        Ok(b) => Ok(serde_json::from_slice(&b).ok()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Some(Saved::default())),
        Err(e) => Err(e),
    }
}

/// Makes the folder again when it was deleted.
pub fn save(dir: &Path, saved: &Saved) -> Result<()> {
    prepare(dir)?;
    write_atomic(&dir.join(ACCOUNT), &serde_json::to_vec(saved)?)?;
    Ok(())
}

pub fn delete(dir: &Path) -> std::io::Result<()> {
    std::fs::remove_file(dir.join(ACCOUNT))
}

/// Hold the lock shared by every running copy; released when the guard is dropped.
/// `None` if another copy kept it for longer than `patience`.
pub async fn lock(dir: &Path, patience: Duration) -> Option<LockGuard> {
    let started = Instant::now();
    let file = match private(OpenOptions::new().create(true).truncate(false).write(true))
        .open(dir.join(LOCK))
    {
        Ok(f) => f,
        // A folder that cannot hold a lock must not stop the app; one copy is the normal case.
        Err(_) => return Some(LockGuard { _file: None }),
    };
    loop {
        match file.try_lock() {
            Ok(()) => return Some(LockGuard { _file: Some(file) }),
            Err(TryLockError::Error(_)) => return Some(LockGuard { _file: None }),
            Err(TryLockError::WouldBlock) if started.elapsed() > patience => return None,
            Err(TryLockError::WouldBlock) => tokio::time::sleep(Duration::from_millis(40)).await,
        }
    }
}

pub struct LockGuard {
    _file: Option<File>,
}
