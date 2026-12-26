//! The speech pack: everything the listening side downloads, as one thing with one progress bar.
//!
//! * **Full**: Whisper large-v3-turbo for what is asked, Whisper small to listen for the name, and
//!   the Silero voice detector.
//! * **Light**: Whisper small for both, and the detector. For computers where turbo is too slow.
//!
//! Files are pinned by size and SHA-256, resumed after an interruption, and only "installed" once
//! verified (see [`crate::models`]).

use crate::models::{self, ModelSpec, Status, vad_model};
use std::path::Path;
use std::sync::Mutex;
use veilrig_core::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    Light,
    Full,
}

/// One file of a pack, for showing what will be downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFile {
    pub name: String,
    pub bytes: u64,
    pub url: String,
    pub licence: String,
}

/// The models of a pack, the one needed first in front.
pub fn models_of(p: Pack) -> Vec<ModelSpec> {
    let all = models::builtin();
    let find = |id: &str| all.iter().find(|m| m.id == id).cloned();
    let ids: &[&str] = match p {
        Pack::Light => &["whisper-small"],
        Pack::Full => &["whisper-small", "whisper-turbo"],
    };
    std::iter::once(vad_model())
        .chain(ids.iter().filter_map(|id| find(id)))
        .collect()
}

/// Every file of a pack with its size and where it comes from.
pub fn files(p: Pack) -> Vec<PackFile> {
    models_of(p)
        .iter()
        .flat_map(|m| {
            m.files.iter().map(|f| PackFile {
                name: f.name.clone(),
                bytes: f.size,
                url: m.url(f),
                licence: m.licence.clone(),
            })
        })
        .collect()
}

/// The size of the whole download.
pub fn bytes(p: Pack) -> u64 {
    models_of(p).iter().map(ModelSpec::total_bytes).sum()
}

/// Is this pack complete, partly there, or missing?
pub fn status(p: Pack, dir: &Path) -> Status {
    let each: Vec<Status> = models_of(p)
        .iter()
        .map(|m| models::status(m, dir))
        .collect();
    if each.iter().all(|s| *s == Status::Installed) {
        Status::Installed
    } else if each.iter().all(|s| *s == Status::NotInstalled) {
        Status::NotInstalled
    } else {
        Status::Partial
    }
}

/// The best pack that is completely installed.
pub fn installed_pack(dir: &Path) -> Option<Pack> {
    [Pack::Full, Pack::Light]
        .into_iter()
        .find(|p| status(*p, dir) == Status::Installed)
}

/// Is any usable pack installed?
pub fn installed(dir: &Path) -> bool {
    installed_pack(dir).is_some()
}

/// Download what is missing of a pack into `dir`. `progress` gets `(bytes so far, bytes in total)`
/// over all files together. Call it again after an interruption: it continues where it stopped.
/// The person has agreed to the download before this is called.
pub async fn install(
    p: Pack,
    dir: &Path,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<()> {
    install_models(&models_of(p), dir, progress).await
}

/// [`install`] for a given list of models.
pub async fn install_models(
    specs: &[ModelSpec],
    dir: &Path,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<()> {
    let total: u64 = specs.iter().map(ModelSpec::total_bytes).sum();
    let mut before = 0u64;
    progress(0, total);
    for spec in specs {
        if models::status(spec, dir) != Status::Installed {
            // The installer reports per file, and nothing for files it already has.
            let highest = Mutex::new(before);
            let report = |x: models::Progress| {
                let earlier: u64 = spec
                    .files
                    .iter()
                    .take_while(|f| f.name != x.file)
                    .map(|f| f.size)
                    .sum();
                let now = before + earlier + x.done.min(x.total);
                let mut h = highest.lock().unwrap_or_else(|e| e.into_inner());
                if now > *h {
                    *h = now; // never backwards, even when a server restarts a file
                    progress(now, total);
                }
            };
            models::install(spec, dir, &report).await?;
        }
        before += spec.total_bytes();
        progress(before, total);
    }
    Ok(())
}

/// The pack for this computer, by processor and memory.
pub fn recommended() -> Pack {
    // Asked for on every frame of the setup page; worked out once.
    static ANSWER: std::sync::OnceLock<Pack> = std::sync::OnceLock::new();
    *ANSWER.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let apple = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        recommend_for(cores, memory_bytes(), apple)
    })
}

/// Turbo needs about 1.5 GB of memory next to everything else and a fast processor: any Apple
/// chip, or 8 or more threads elsewhere, with 12 GB or more (an "8 GB" machine never qualifies).
fn recommend_for(cores: usize, memory: Option<u64>, apple_chip: bool) -> Pack {
    let roomy = memory.is_some_and(|m| m >= 12_000_000_000);
    if roomy && (apple_chip || cores >= 8) {
        Pack::Full
    } else {
        Pack::Light
    }
}

/// Installed memory, when the system tells.
fn memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = info.lines().find(|l| l.starts_with("MemTotal:"))?;
        line.split_whitespace()
            .nth(1)?
            .parse::<u64>()
            .ok()
            .map(|kb| kb * 1024)
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetPhysicallyInstalledSystemMemory(kilobytes: *mut u64) -> i32;
        }
        let mut kb = 0u64;
        // SAFETY: the function writes one u64 and returns 0 on failure.
        let ok = unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) };
        (ok != 0 && kb > 0).then_some(kb * 1024)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_hold_what_they_promise() {
        let ids = |p| models_of(p).into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(Pack::Light), ["silero-vad", "whisper-small"]);
        assert_eq!(
            ids(Pack::Full),
            ["silero-vad", "whisper-small", "whisper-turbo"]
        );
        assert_eq!(
            bytes(Pack::Light),
            files(Pack::Light).iter().map(|f| f.bytes).sum::<u64>()
        );
        assert!((370_000_000..380_000_000).contains(&bytes(Pack::Light)));
        assert!((1_400_000_000..1_420_000_000).contains(&bytes(Pack::Full)));
        for f in files(Pack::Full) {
            assert!(
                f.url.starts_with("https://huggingface.co/")
                    || f.url.starts_with("https://github.com/"),
                "{}",
                f.url
            );
            assert!(f.url.ends_with(&f.name) && f.licence == "MIT");
        }
        assert_eq!(
            files(Pack::Light)[0].url,
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx"
        );
    }

    #[test]
    fn the_right_pack_for_the_computer() {
        let gb = |n: u64| Some(n * (1 << 30));
        assert_eq!(recommend_for(10, gb(16), true), Pack::Full); // MacBook Air M5
        assert_eq!(recommend_for(8, gb(8), true), Pack::Light); // M1 with 8 GB
        assert_eq!(recommend_for(4, gb(8), false), Pack::Light); // an older PC
        assert_eq!(recommend_for(4, gb(16), false), Pack::Light); // memory alone is not enough
        assert_eq!(recommend_for(16, gb(16), false), Pack::Full);
        assert_eq!(recommend_for(16, None, false), Pack::Light);
        assert!(memory_bytes().is_some_and(|m| m > 100 << 20));
    }
}
