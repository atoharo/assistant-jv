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

/// The settings as they were when they were last saved or read without a problem.
const PREVIOUS: &str = "settings.previous.json";
/// A file that could not be read, or not completely, kept for the person.
const DAMAGED: &str = "settings.damaged.json";

pub fn load(dir: &Path) -> Settings {
    let bytes = match std::fs::read(file(dir)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        // The file is there but cannot be opened just now: it is left as it is.
        Err(_) => return previous(dir),
    };
    let Some((s, complete)) = read(&bytes) else {
        let _ = std::fs::rename(file(dir), dir.join(DAMAGED));
        let s = previous(dir);
        // Written back at once, or the next start would find no settings at all.
        if s != Settings::default() {
            let _ = save(dir, &s);
        }
        return s;
    };
    if !complete {
        let _ = write_private(dir, DAMAGED, &bytes);
    } else if std::fs::read(dir.join(PREVIOUS)).ok().as_ref() != Some(&bytes) {
        let _ = write_private(dir, PREVIOUS, &bytes);
    }
    s
}

/// The last good copy, for when the file itself is damaged. The terms are then asked again,
/// never assumed.
fn previous(dir: &Path) -> Settings {
    let s = std::fs::read(dir.join(PREVIOUS)).ok();
    let mut s = s
        .and_then(|b| read(&b))
        .map_or_else(Settings::default, |r| r.0);
    s.terms_accepted.clear();
    s
}

/// Read field by field, so that one value from another version does not cost all the others.
/// The second part is false when a value could not be read. `None`: not a settings file at all.
fn read(bytes: &[u8]) -> Option<(Settings, bool)> {
    use serde_json::Value;
    let Ok(Value::Object(found)) = serde_json::from_slice(bytes) else {
        return None;
    };
    let mut good = Settings::default();
    let Ok(Value::Object(mut fields)) = serde_json::to_value(&good) else {
        return None;
    };
    let mut complete = true;
    for (name, value) in found {
        // A setting this version does not have.
        let Some(usual) = fields.get(&name).cloned() else {
            continue;
        };
        fields.insert(name.clone(), value.clone());
        if let Ok(s) = serde_json::from_value(Value::Object(fields.clone())) {
            good = s;
            continue;
        }
        complete = false;
        let instead = match (name.as_str(), value) {
            // Every entry that can be read still protects something.
            ("blocked", Value::Array(list)) if list.iter().any(Value::is_string) => {
                Value::Array(list.into_iter().filter(Value::is_string).collect())
            }
            // When in doubt: ask first, wait for the name, and keep the microphone off.
            ("full_control" | "name_free", _) => false.into(),
            ("muted", _) => true.into(),
            _ => usual,
        };
        fields.insert(name, instead);
        good = serde_json::from_value(Value::Object(fields.clone())).ok()?;
    }
    Some((tidy(good), complete))
}

pub fn save(dir: &Path, s: &Settings) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(s)?;
    write_private(dir, "settings.json", &bytes)?;
    // Only a spare: the settings themselves are safe already.
    let _ = write_private(dir, PREVIOUS, &bytes);
    Ok(())
}

/// Delete the settings and every copy of them.
pub fn forget_settings(dir: &Path) {
    for f in [PREVIOUS, DAMAGED, "settings.json"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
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

    /// Everything set to something else than usual, as version 1.0.6 wrote it.
    const FROM_1_0_6: &str = r#"{
        "assistant_name": "Friday", "user_name": "Sam", "terms_accepted": "2026-12-27.2",
        "setup_done": true, "greet_on_start": false, "start_small": true, "voice_speed": 1.2,
        "voice_volume": 0.4, "glass": 0.8, "name_free": false, "language": "tl",
        "model": "some-model", "blocked": ["My Bank", "Diary"], "full_control": true,
        "check_updates": false, "small_pos": [12.0, 34.5]
    }"#;

    fn from_1_0_6() -> Settings {
        Settings {
            assistant_name: "Friday".into(),
            user_name: "Sam".into(),
            terms_accepted: "2026-12-27.2".into(),
            setup_done: true,
            greet_on_start: false,
            start_small: true,
            voice_speed: 1.2,
            voice_volume: 0.4,
            glass: 0.8,
            name_free: false,
            language: "tl".into(),
            model: "some-model".into(),
            blocked: vec!["My Bank".into(), "Diary".into()],
            full_control: true,
            check_updates: false,
            muted: false,
            small_pos: Some((12.0, 34.5)),
        }
    }

    #[test]
    fn settings_of_1_0_6_survive_an_update() {
        let d = dir();
        std::fs::write(file(&d), FROM_1_0_6).unwrap();
        assert_eq!(load(&d), from_1_0_6());
        assert!(d.join(PREVIOUS).exists());

        let odd = FROM_1_0_6.replace("0.8", r#"{"new": "way"}"#).replacen(
            '{',
            r#"{"from_the_future": [1], "#,
            1,
        );
        std::fs::write(file(&d), &odd).unwrap();
        let expected = Settings {
            glass: 0.5,
            ..from_1_0_6()
        };
        assert_eq!(load(&d), expected);
        assert_eq!(std::fs::read_to_string(d.join(DAMAGED)).unwrap(), odd);
    }

    #[test]
    fn unreadable_safety_settings_become_the_careful_ones() {
        let (s, complete) = read(
            br#"{"full_control": "yes", "name_free": 1, "muted": "no", "user_name": "Sam",
                "blocked": ["My Bank", 7, null, "Diary"]}"#,
        )
        .unwrap();
        assert!(!complete && !s.full_control && !s.name_free && s.muted);
        assert_eq!(s.blocked, ["My Bank", "Diary"]);
        assert_eq!(s.user_name, "Sam");
        for list in ["7", "[7]"] {
            let s = read(format!(r#"{{"blocked": {list}}}"#).as_bytes())
                .unwrap()
                .0;
            assert_eq!(s.blocked, Settings::default().blocked);
        }
    }

    #[test]
    fn a_damaged_file_is_replaced_by_the_last_good_copy_without_the_terms() {
        let d = dir();
        save(&d, &from_1_0_6()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(d.join(PREVIOUS)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(file(&d), &FROM_1_0_6[..200]).unwrap();
        let expected = Settings {
            terms_accepted: String::new(),
            ..from_1_0_6()
        };
        assert_eq!(load(&d), expected);
        assert_eq!(load(&d), expected, "also at the start after that");
        forget_settings(&d);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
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
