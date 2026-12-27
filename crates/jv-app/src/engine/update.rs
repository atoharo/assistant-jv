//! Newer versions: asks GitHub's public API, downloads the installer, checks it and puts it in
//! place. Sends nothing about the person.
//!
//! The app can control the whole computer, so an update must be ours: it comes from this
//! repository's releases only, its SHA-256 must be the one in `SHA256SUMS`, and a build that knows
//! the project's public key ([`KEY`]) also wants that list signed. Until everything is checked the
//! installed app is not touched, and it is put back when the new one does not start.

use serde::Deserialize;
use std::path::Path;
use std::time::Duration;
use veilrig_voice::models::sha256_file as sha256_hex;

pub const RELEASES: &str = "https://github.com/atoharo/assistant-jv/releases/latest";
const API: &str = "https://api.github.com/repos/atoharo/assistant-jv/releases/latest";
const FILES: &str = "https://github.com/atoharo/assistant-jv/releases/download/";
const SUMS: &str = "SHA256SUMS";
/// The public key (Ed25519, hex) that signs `SHA256SUMS`, put in by the release build.
const KEY: Option<&str> = option_env!("JV_UPDATE_KEY");
const LARGEST: u64 = 600_000_000;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// A newer version with an installer for this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Newer {
    pub version: String,
    name: String,
    size: u64,
    url: String,
    sums: String,
    signature: Option<String>,
}

fn numbers(v: &str) -> Option<[u64; 3]> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.');
    let n = [
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    ];
    it.next().is_none().then_some(n)
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    matches!((numbers(current), numbers(latest)), (Some(c), Some(l)) if l > c)
}

/// The installer's file name, as the release workflow makes it.
fn installer(version: &str) -> String {
    if cfg!(windows) {
        format!("Assistant-JV-{version}-windows-x64.msi")
    } else {
        format!("Assistant-JV-{version}-macos-universal.dmg")
    }
}

/// `None` when there is nothing newer, or its installers are still being made.
fn pick(r: Release, current: &str) -> Option<Newer> {
    if r.draft || r.prerelease || !is_newer(current, &r.tag_name) {
        return None;
    }
    // Rebuilt from its numbers, so that nothing else from the net gets into names and scripts.
    let [a, b, c] = numbers(&r.tag_name)?;
    let version = format!("{a}.{b}.{c}");
    let find = |name: &str| {
        r.assets
            .iter()
            .find(|x| x.name == name && x.browser_download_url.starts_with(FILES))
    };
    let name = installer(&version);
    let file = find(&name)?;
    Some(Newer {
        size: file.size,
        url: file.browser_download_url.clone(),
        sums: find(SUMS)?.browser_download_url.clone(),
        signature: find("SHA256SUMS.sig").map(|x| x.browser_download_url.clone()),
        version,
        name,
    })
}

fn client(whole: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("assistant-jv/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .timeout(whole)
        .https_only(true)
        .build()
        .map_err(|e| e.to_string())
}

const OFFLINE: &str = "I could not reach GitHub. Check your internet connection, then try again.";

pub async fn check() -> Result<Option<Newer>, String> {
    let r = client(Duration::from_secs(15))?
        .get(API)
        .send()
        .await
        .map_err(|_| OFFLINE.to_string())?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // nothing was published yet
    }
    let r: Release = r
        .error_for_status()
        .map_err(|_| "GitHub does not answer right now. Try again later.".to_string())?
        .json()
        .await
        .map_err(|_| OFFLINE.to_string())?;
    Ok(pick(r, env!("CARGO_PKG_VERSION")))
}

const NOT_OURS: &str =
    "The update could not be proven to be genuine, so it was not installed. Your version stays.";

/// The checksum `sums` gives for `name`, after checking who signed the list.
fn expected(
    sums: &[u8],
    signature: Option<&[u8]>,
    key: Option<&str>,
    name: &str,
) -> Result<String, String> {
    if let Some(key) = key.map(str::trim).filter(|k| !k.is_empty()) {
        let key: Vec<u8> = (0..key.len() / 2)
            .map_while(|i| u8::from_str_radix(key.get(2 * i..2 * i + 2)?, 16).ok())
            .collect();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(sums, signature.ok_or(NOT_OURS)?)
            .map_err(|_| NOT_OURS.to_string())?;
    }
    std::str::from_utf8(sums)
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                let (sum, file) = l.split_once(char::is_whitespace)?;
                let file = file.trim().trim_start_matches('*').trim_start_matches("./");
                (file == name && sum.len() == 64).then(|| sum.to_ascii_lowercase())
            })
        })
        .ok_or(NOT_OURS.into())
}

/// Download the installer into `dir` (emptied first) and check it.
pub async fn download(
    n: &Newer,
    dir: &Path,
    progress: impl Fn(f32),
) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    let disk = |e: std::io::Error| format!("The update could not be saved: {e}");
    let _ = std::fs::remove_dir_all(dir);
    super::store::private_dir(dir).map_err(disk)?;
    let http = client(Duration::from_secs(3600))?;
    let get = |url: String| {
        let http = http.clone();
        async move {
            http.get(url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|_| OFFLINE.to_string())
        }
    };
    let small = |url: String| async {
        let r = get(url).await?;
        if r.content_length().is_some_and(|n| n > 100_000) {
            return Err(NOT_OURS.to_string());
        }
        r.bytes().await.map_err(|_| OFFLINE.to_string())
    };
    let sums = small(n.sums.clone()).await?;
    let signature = match &n.signature {
        Some(u) => Some(small(u.clone()).await?),
        None => None,
    };
    let want = expected(&sums, signature.as_deref(), KEY, &n.name)?;
    if n.size > LARGEST {
        return Err(NOT_OURS.into());
    }
    let path = dir.join(&n.name);
    let mut file = std::fs::File::create(&path).map_err(disk)?;
    let mut r = get(n.url.clone()).await?;
    let mut have = 0u64;
    while let Some(part) = r.chunk().await.map_err(|_| OFFLINE.to_string())? {
        have += part.len() as u64;
        if have > n.size {
            return Err(NOT_OURS.into());
        }
        file.write_all(&part).map_err(disk)?;
        progress(have as f32 / n.size.max(1) as f32);
    }
    file.sync_all().map_err(disk)?;
    drop(file);
    let p = path.clone();
    let got = tokio::task::spawn_blocking(move || sha256_hex(&p))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    if got != want {
        let _ = std::fs::remove_file(&path);
        return Err(NOT_OURS.into());
    }
    Ok(path)
}

/// Put the checked installer in place. When this returns `Ok`, the app must close: a small helper
/// waits for that and opens the new version. Blocks for a while.
pub fn install(file: &Path, version: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return mac::install(file, &mac::this_app()?, version, std::process::id());
    #[cfg(windows)]
    return windows::install(file, version);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (file, version);
        Err("Updating in the app works on macOS and Windows. Use the download page.".into())
    }
}

/// Open the app again as soon as this one has closed.
pub fn restart() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return mac::this_app().and_then(|app| {
        // Nothing to put back: a path that never exists.
        mac::reopen(&app, Path::new("/nonexistent"), std::process::id(), 0)
    });
    #[cfg(not(target_os = "macos"))]
    Err("Close the app and open it again.".into())
}

/// After a start that worked: the version before is not needed any more.
pub fn tidy(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    #[cfg(target_os = "macos")]
    if let Ok(app) = mac::this_app() {
        mac::tidy(&app);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const ID: &str = "io.github.atoharo.assistant-jv";

    pub fn this_app() -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let app = exe
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or("This is not the installed app, so it cannot update itself.")?;
        // Opened from the disk image, or from a hidden copy macOS made of a downloaded app.
        if app.starts_with("/Volumes") || app.to_string_lossy().contains("/AppTranslocation/") {
            return Err("Move Assistant JV into your Applications folder, open it from there, and try again.".into());
        }
        Ok(app.to_path_buf())
    }

    fn beside(app: &Path, what: &str) -> PathBuf {
        let name = app.file_stem().unwrap_or_default().to_string_lossy();
        app.with_file_name(format!(".{name} {what}.app"))
    }

    fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<String, String> {
        let o = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if o.status.success() {
            return Ok(String::from_utf8_lossy(&o.stdout).trim().to_string());
        }
        let why = String::from_utf8_lossy(&o.stderr).trim().to_string();
        tracing::warn!("{program}: {why}");
        Err(why)
    }

    pub fn tidy(app: &Path) {
        for what in ["old", "new"] {
            let _ = std::fs::remove_dir_all(beside(app, what));
        }
    }

    pub fn install(dmg: &Path, app: &Path, version: &str, pid: u32) -> Result<(), String> {
        let (new, old) = (beside(app, "new"), beside(app, "old"));
        tidy(app);
        let at = dmg.with_extension("mounted");
        std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
        run(
            "/usr/bin/hdiutil",
            &[
                "attach".as_ref(),
                "-nobrowse".as_ref(),
                "-readonly".as_ref(),
                "-noautoopen".as_ref(),
                "-mountpoint".as_ref(),
                at.as_os_str(),
                dmg.as_os_str(),
            ],
        )
        .map_err(|_| "The update could not be opened. Try again.".to_string())?;
        let copied = run(
            "/usr/bin/ditto",
            &[at.join("Assistant JV.app").as_os_str(), new.as_os_str()],
        );
        let _ = run(
            "/usr/bin/hdiutil",
            &["detach".as_ref(), at.as_os_str(), "-force".as_ref()],
        );
        let ready = copied
            .map_err(|_| {
                "The update could not be written into your Applications folder. Use the download page instead."
                    .to_string()
            })
            .and_then(|_| looks_right(&new, version));
        if let Err(e) = ready {
            tidy(app);
            return Err(e);
        }
        let stuck = "macOS did not let me replace the app. Use the download page instead.";
        if std::fs::rename(app, &old).is_err() {
            tidy(app);
            return Err(stuck.into());
        }
        if std::fs::rename(&new, app).is_err() {
            let _ = std::fs::rename(&old, app);
            tidy(app);
            return Err(stuck.into());
        }
        if let Err(e) = reopen(app, &old, pid, 60) {
            let _ = std::fs::rename(app, &new);
            let _ = std::fs::rename(&old, app);
            tidy(app);
            return Err(e);
        }
        Ok(())
    }

    /// It is our app, in this version, and nothing in it was changed after it was signed.
    fn looks_right(app: &Path, version: &str) -> Result<(), String> {
        let plist = app.join("Contents/Info.plist");
        let read = |key: &str| {
            run(
                "/usr/bin/plutil",
                &[
                    "-extract".as_ref(),
                    key.as_ref(),
                    "raw".as_ref(),
                    plist.as_os_str(),
                ],
            )
        };
        let ok = read("CFBundleIdentifier").is_ok_and(|v| v == ID)
            && read("CFBundleShortVersionString").is_ok_and(|v| v == version)
            && run(
                "/usr/bin/codesign",
                &["--verify".as_ref(), "--strict".as_ref(), app.as_os_str()],
            )
            .is_ok();
        ok.then_some(()).ok_or(super::NOT_OURS.into())
    }

    /// Waits until the app has closed and opens the new one. The new one deletes the old version
    /// when it is up ([`tidy`]); if it does not, and is not running, the old one comes back.
    const REOPEN: &str = r#"
pid=$1 app=$2 old=$3 wait=$4
n=0
while kill -0 "$pid" 2>/dev/null && [ "$n" -lt 150 ]; do sleep 0.2; n=$((n+1)); done
/usr/bin/open "$app"
n=0
while [ -d "$old" ] && [ "$n" -lt "$wait" ]; do sleep 1; n=$((n+1)); done
[ -d "$old" ] || exit 0
/usr/bin/pgrep -f "$app/Contents/MacOS/" >/dev/null && exit 0
rm -rf "$app" && mv "$old" "$app" && /usr/bin/open "$app"
"#;

    pub fn reopen(app: &Path, old: &Path, pid: u32, wait: u32) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        Command::new("/bin/sh")
            .args(["-c", REOPEN, "jv-reopen", &pid.to_string()])
            .arg(app)
            .arg(old)
            .arg(wait.to_string())
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0) // it outlives this app
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn app(at: &Path, version: &str, id: &str) {
            let c = at.join("Contents");
            std::fs::create_dir_all(c.join("MacOS")).unwrap();
            std::fs::write(
                c.join("Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string><key>CFBundleExecutable</key><string>x</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"#
                ),
            )
            .unwrap();
            std::fs::copy("/usr/bin/true", c.join("MacOS/x")).unwrap();
            run(
                "/usr/bin/codesign",
                &[
                    "--force".as_ref(),
                    "--sign".as_ref(),
                    "-".as_ref(),
                    at.as_os_str(),
                ],
            )
            .unwrap();
        }

        fn version(at: &Path) -> String {
            std::fs::read_to_string(at.join("Contents/Info.plist"))
                .unwrap()
                .split("<string>")
                .last()
                .unwrap()
                .split('<')
                .next()
                .unwrap()
                .into()
        }

        /// A folder with version 1.0.0 installed and a disk image with `new` in it.
        fn setup(new: &str, id: &str) -> (PathBuf, PathBuf, PathBuf) {
            let d = std::env::temp_dir().join(format!("jv update {}", uuid::Uuid::new_v4()));
            let (installed, stage) = (d.join("apps/Assistant JV.app"), d.join("stage"));
            app(&installed, "1.0.0", ID);
            app(&stage.join("Assistant JV.app"), new, id);
            let dmg = d.join("new.dmg");
            run(
                "/usr/bin/hdiutil",
                &[
                    "create".as_ref(),
                    "-srcfolder".as_ref(),
                    stage.as_os_str(),
                    "-format".as_ref(),
                    "UDZO".as_ref(),
                    dmg.as_os_str(),
                ],
            )
            .unwrap();
            (d, installed, dmg)
        }

        /// This process stays, so the helper does nothing while the test looks.
        #[test]
        fn replaces_the_app_and_keeps_the_old_one_until_the_new_one_runs() {
            let (d, installed, dmg) = setup("1.0.1", ID);
            install(&dmg, &installed, "1.0.1", std::process::id()).unwrap();
            assert_eq!(version(&installed), "1.0.1");
            assert_eq!(version(&beside(&installed, "old")), "1.0.0");
            tidy(&installed);
            assert_eq!(std::fs::read_dir(d.join("apps")).unwrap().count(), 1);
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn another_app_or_version_changes_nothing() {
            for (v, id) in [("1.0.1", "com.example.other"), ("0.9.0", ID)] {
                let (d, installed, dmg) = setup(v, id);
                assert!(install(&dmg, &installed, "1.0.1", std::process::id()).is_err());
                assert_eq!(version(&installed), "1.0.0");
                assert_eq!(std::fs::read_dir(d.join("apps")).unwrap().count(), 1);
                let _ = std::fs::remove_dir_all(d);
            }
        }

        #[test]
        fn a_version_that_does_not_stay_open_is_taken_back() {
            let (d, installed, _) = setup("1.0.1", ID);
            let old = beside(&installed, "old");
            std::fs::rename(&installed, &old).unwrap();
            app(&installed, "1.0.1", ID); // ends at once
            let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
            let pid = gone.id();
            gone.wait().unwrap();
            reopen(&installed, &old, pid, 2).unwrap();
            for _ in 0..150 {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if !old.exists() && installed.exists() {
                    break;
                }
            }
            assert_eq!(version(&installed), "1.0.0");
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// Windows asks for permission before it installs. If the person says no, or it fails, Windows
    /// Installer leaves the old version, which is then opened again.
    const REOPEN: &str = r#"
Wait-Process -Id $env:JV_PID -Timeout 60 -ErrorAction SilentlyContinue
$msi = '"' + $env:JV_MSI + '"'
try { Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -Verb RunAs -Wait -ArgumentList '/i', $msi, '/passive', '/norestart' } catch {}
Start-Process -FilePath $env:JV_EXE
"#;

    pub fn install(msi: &Path, _version: &str) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        Command::new(Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", REOPEN])
            .env("JV_PID", std::process::id().to_string())
            .env("JV_MSI", msi)
            .env("JV_EXE", exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("The installer could not be started: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("1.0.0", "v1.0.1"));
        assert!(is_newer("1.9.0", "1.10.0"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("1.0.0", "latest"));
    }

    fn release(tag: &str, names: &[&str], from: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: names
                .iter()
                .map(|n| Asset {
                    name: n.to_string(),
                    size: 5,
                    browser_download_url: format!("{from}{tag}/{n}"),
                })
                .collect(),
        }
    }

    #[test]
    fn a_release_counts_when_its_installer_is_there_and_comes_from_us() {
        let file = installer("1.2.0");
        let all = [file.as_str(), SUMS];
        assert_eq!(
            pick(release("v1.2.0", &all, FILES), "1.1.0")
                .unwrap()
                .version,
            "1.2.0"
        );
        assert!(pick(release("v1.2.0", &all, FILES), "1.2.0").is_none());
        assert!(
            pick(release("v1.2.0", &[SUMS], FILES), "1.1.0").is_none(),
            "not ready"
        );
        assert!(pick(release("v1.2.0", &all, "https://example.com/"), "1.1.0").is_none());
        let mut r = release("v1.2.0", &all, FILES);
        r.prerelease = true;
        assert!(pick(r, "1.1.0").is_none());
    }

    #[test]
    fn checksums_must_name_the_file_and_be_signed_when_there_is_a_key() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let sum = "ab".repeat(32);
        let sums = format!("{}  ./other.msi\n{sum}  ./app.dmg\n", "cd".repeat(32));
        let sums = sums.as_bytes();
        assert_eq!(expected(sums, None, None, "app.dmg").unwrap(), sum);
        assert!(expected(sums, None, None, "missing.dmg").is_err());
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key: String = pair
            .public_key()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sig = pair.sign(sums);
        let ask = |s: &[u8], sig: Option<&[u8]>| expected(s, sig, Some(&key), "app.dmg");
        assert_eq!(ask(sums, Some(sig.as_ref())).unwrap(), sum);
        assert!(ask(sums, None).is_err(), "not signed");
        let changed = String::from_utf8_lossy(sums).replace("ab", "ac");
        assert!(ask(changed.as_bytes(), Some(sig.as_ref())).is_err());
        assert!(expected(sums, Some(sig.as_ref()), Some("00ff"), "app.dmg").is_err());
    }
}
