//! Asking the system: permissions, the time of day, opening the browser.

use super::Engine;
use crate::contract::Permission;
use std::sync::Weak;

#[cfg(target_os = "macos")]
const SCREEN_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
#[cfg(target_os = "macos")]
const CONTROL_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
#[cfg(target_os = "macos")]
const MIC_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

/// Open a web address in the person's own browser, without a shell in between.
pub fn open_url(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") && !url.starts_with("mailto:") {
        return Err(std::io::Error::other(
            "only secure web addresses are opened",
        ));
    }
    webbrowser::open(url)
}

#[cfg(target_os = "macos")]
fn open_pane(pane: &str) {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg(pane)
        .spawn();
}

pub fn local_hour() -> u32 {
    use chrono::Timelike;
    chrono::Local::now().hour()
}

pub fn microphone() -> Permission {
    match veilrig_voice::mic_permission::status() {
        veilrig_voice::mic_permission::MicPermission::Granted => Permission::Allowed,
        veilrig_voice::mic_permission::MicPermission::Denied => Permission::Missing,
        veilrig_voice::mic_permission::MicPermission::Unknown => Permission::Unknown,
    }
}

pub fn screen() -> Permission {
    #[cfg(target_os = "macos")]
    if !veilrig_platform::macos::screen_recording_allowed() {
        return Permission::Missing;
    }
    Permission::Allowed
}

pub fn control() -> Permission {
    #[cfg(target_os = "macos")]
    if !veilrig_platform::macos::accessibility_allowed() {
        return Permission::Missing;
    }
    Permission::Allowed
}

pub fn ask_microphone(engine: Weak<Engine>) {
    #[cfg(target_os = "macos")]
    if microphone() == Permission::Missing {
        // The system asks only once; after a "no" only its settings can change it.
        open_pane(MIC_PANE);
        return;
    }
    veilrig_voice::mic_permission::request(move |_| {
        if let Some(e) = engine.upgrade() {
            e.changed();
        }
    });
}

#[cfg(target_os = "macos")]
static SCREEN_CLEARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "macos")]
static CONTROL_CLEARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// macOS ties a permission to one exact build when the app has no Developer ID. After an update the
/// switch in System Settings still looks on, but it belongs to the version before, and turning it off
/// and on does not help. So the app's own old entry is removed before asking again.
///
/// Once per start only: a new screen permission counts after a restart, and must not be removed by a
/// second press.
#[cfg(target_os = "macos")]
fn forget_old_grant(service: &str, cleared: &std::sync::atomic::AtomicBool, now: Permission) {
    if now != Permission::Missing || cleared.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let done = std::process::Command::new("/usr/bin/tccutil")
        .args(["reset", service, "io.github.atoharo.assistant-jv"])
        .stdin(std::process::Stdio::null())
        .output();
    if !done.as_ref().is_ok_and(|o| o.status.success()) {
        tracing::warn!("the old {service} permission could not be cleared: {done:?}");
    }
}

pub fn ask_screen() {
    #[cfg(target_os = "macos")]
    {
        forget_old_grant("ScreenCapture", &SCREEN_CLEARED, screen());
        // Puts the app in the list; the switch itself is in the settings.
        veilrig_platform::macos::request_screen_recording();
        open_pane(SCREEN_PANE);
    }
}

pub fn ask_control() {
    #[cfg(target_os = "macos")]
    {
        forget_old_grant("Accessibility", &CONTROL_CLEARED, control());
        veilrig_platform::macos::request_accessibility();
        open_pane(CONTROL_PANE);
    }
}

/// Everything listening depends on, to notice a change.
pub fn all() -> (Permission, Permission, Permission) {
    (microphone(), screen(), control())
}
