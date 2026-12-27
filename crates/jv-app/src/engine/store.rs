//! Settings on disk: one private JSON file, written atomically, that survives being damaged.

use crate::contract::Settings;
use std::io::Write;
use std::path::{Path, PathBuf};
use veilrig_voice::VoicePrint;

/// Every file of the app lives here.
pub fn app_dir() -> PathBuf {
    // On Windows the usual settings folder is copied to a company server; this one stays here.
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = veilrig_core::paths::config_base();
    base.unwrap_or_else(std::env::temp_dir).join("assistant-jv")
}

/// Create a folder only this person can read.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Remove everything in the folder except the lock that keeps a second copy from starting.
pub fn empty_dir(dir: &Path) -> std::io::Result<()> {
    let mut problem = None;
    for e in std::fs::read_dir(dir)?.flatten() {
        if e.file_name() == "running.lock" {
            continue;
        }
        let p = e.path();
        let r = if e.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        if let Err(x) = r {
            problem = Some(x);
        }
    }
    problem.map_or(Ok(()), Err)
}

fn file(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

pub fn load(dir: &Path) -> Settings {
    let Ok(text) = std::fs::read_to_string(file(dir)) else {
        return Settings::default();
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(s) => tidy(s),
        Err(_) => {
            // Keep the damaged file for the person, and start with fresh settings (which also
            // means the terms are asked again, never assumed).
            let _ = std::fs::rename(file(dir), dir.join("settings.damaged.json"));
            Settings::default()
        }
    }
}

pub fn save(dir: &Path, s: &Settings) -> std::io::Result<()> {
    write_private(dir, "settings.json", &serde_json::to_vec_pretty(s)?)
}

const VOICE: &str = "my-voice.json";

pub fn load_voice(dir: &Path) -> Option<VoicePrint> {
    serde_json::from_slice(&std::fs::read(dir.join(VOICE)).ok()?).ok()
}

pub fn save_voice(dir: &Path, v: &VoicePrint) -> std::io::Result<()> {
    write_private(dir, VOICE, &serde_json::to_vec(v)?)
}

pub fn forget_voice(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(dir.join(VOICE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Written whole or not at all, and only this person can read it.
fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    private_dir(dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, dir.join(name))
}

/// Bring values a person (or an older version) may have written into their allowed ranges.
pub fn tidy(mut s: Settings) -> Settings {
    let clean = |t: &str, max: usize| -> String {
        t.chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(max)
            .collect()
    };
    s.assistant_name = clean(&s.assistant_name, 24);
    if s.assistant_name.is_empty() {
        s.assistant_name = "JV".into();
    }
    s.user_name = clean(&s.user_name, 40);
    let num = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
    s.voice_speed = num(s.voice_speed, 0.8, 1.4, 1.0);
    s.voice_volume = num(s.voice_volume, 0.0, 1.0, 1.0);
    s.glass = num(s.glass, 0.0, 1.0, 0.5);
    if !["auto", "en", "tl"].contains(&s.language.as_str()) {
        s.language = "auto".into();
    }
    s.blocked = s
        .blocked
        .iter()
        .map(|b| clean(b, 80))
        // A one-letter entry would match nearly every window.
        .filter(|b| b.chars().count() >= 2)
        .collect();
    s.blocked.dedup();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_print_is_private_and_can_be_forgotten() {
        let d = dir();
        assert!(load_voice(&d).is_none());
        let v = VoicePrint::new(&[vec![1.0, 2.0]]).unwrap();
        save_voice(&d, &v).unwrap();
        assert_eq!(load_voice(&d), Some(v));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join(VOICE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        forget_voice(&d).unwrap();
        forget_voice(&d).unwrap();
        assert!(load_voice(&d).is_none());
    }

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("jv-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn settings_come_back_the_same() {
        let d = dir();
        let s = Settings {
            user_name: "Sam".into(),
            voice_speed: 1.2,
            ..Default::default()
        };
        save(&d, &s).unwrap();
        assert_eq!(load(&d), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file(&d)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_damaged_file_never_counts_as_accepted_terms() {
        let d = dir();
        std::fs::write(file(&d), "{\"terms_accepted\": \"2026").unwrap();
        assert!(load(&d).terms_accepted.is_empty());
        assert!(d.join("settings.damaged.json").exists());
    }

    #[test]
    fn values_are_kept_in_range() {
        let s = tidy(Settings {
            assistant_name: "  \n ".into(),
            user_name: "S\u{7}am   B".into(),
            voice_speed: f32::NAN,
            voice_volume: 9.0,
            language: "xx".into(),
            blocked: vec!["a".into(), " My  Bank ".into(), "My Bank".into()],
            ..Default::default()
        });
        assert_eq!(s.assistant_name, "JV");
        assert_eq!(s.user_name, "Sam B");
        assert_eq!((s.voice_speed, s.voice_volume), (1.0, 1.0));
        assert_eq!(s.language, "auto");
        assert_eq!(s.blocked, ["My Bank"]);
    }
}
