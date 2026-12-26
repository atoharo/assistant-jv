//! Everything the window needs that eframe and winit do not offer. Each system has the same
//! functions; whatever is missing on one of them quietly does nothing.
//!
//! All of it runs on the main thread, from inside eframe's event loop.
//!
//! Keeping the window out of screen pictures is not here: winit's `set_content_protected` is
//! `sharingType = none` on macOS and `WDA_EXCLUDEFROMCAPTURE` on Windows.

use super::geom::Screen;
use eframe::egui::{Pos2, Rect, pos2, vec2};
use winit::window::Window;

pub use sys::*;

/// Every monitor as winit sees it (used where the system has no better answer).
#[cfg(not(target_os = "macos"))]
fn winit_screens(w: &Window) -> Vec<Screen> {
    w.available_monitors()
        .map(|m| {
            let (p, s) = (m.position(), m.size());
            Screen {
                work: Rect::from_min_size(
                    pos2(p.x as f32, p.y as f32),
                    vec2(s.width as f32, s.height as f32),
                ),
                scale: m.scale_factor() as f32,
            }
        })
        .filter(|s| s.work.is_positive())
        .collect()
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplicationActivationOptions, NSEvent, NSRunningApplication, NSScreen, NSView, NSWindow,
        NSWindowCollectionBehavior, NSWorkspace,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// Corner radius of the large window, in points.
    pub const RADIUS: f32 = 22.0;
    /// winit cannot start a resize on macOS, but a borderless resizable window has real edges.
    pub const OWN_EDGES: bool = false;

    /// Another app, by process id.
    pub type App = i32;

    fn ns_window(w: &Window) -> Option<Retained<NSWindow>> {
        let RawWindowHandle::AppKit(h) = w.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: winit promises that `ns_view` is its live NSView for as long as `w` is
        // borrowed, and this runs on the main thread, where AppKit may be used.
        let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
        view.window()
    }

    /// AppKit measures upwards from the bottom of the first screen; we measure downwards from
    /// its top.
    fn height0(mtm: MainThreadMarker) -> f64 {
        NSScreen::screens(mtm)
            .firstObject()
            .map_or(0.0, |s| s.frame().size.height)
    }

    fn down(r: NSRect, h: f64) -> Rect {
        Rect::from_min_size(
            pos2(r.origin.x as f32, (h - r.origin.y - r.size.height) as f32),
            vec2(r.size.width as f32, r.size.height as f32),
        )
    }

    pub fn screens(_w: &Window) -> Vec<Screen> {
        let Some(mtm) = MainThreadMarker::new() else {
            return vec![];
        };
        let h = height0(mtm);
        NSScreen::screens(mtm)
            .iter()
            .map(|s| Screen {
                work: down(s.visibleFrame(), h),
                scale: 1.0,
            })
            .collect()
    }

    pub fn frame(w: &Window) -> Option<Rect> {
        let mtm = MainThreadMarker::new()?;
        Some(down(ns_window(w)?.frame(), height0(mtm)))
    }

    /// Move and resize in one step, so the hologram does not jump.
    pub fn set_frame(w: &Window, r: Rect) {
        let (Some(mtm), Some(win)) = (MainThreadMarker::new(), ns_window(w)) else {
            return;
        };
        let y = height0(mtm) - r.max.y as f64;
        let rect = NSRect::new(
            NSPoint::new(r.min.x as f64, y),
            NSSize::new(r.width() as f64, r.height() as f64),
        );
        win.setFrame_display(rect, true);
    }

    pub fn cursor(_w: &Window) -> Option<Pos2> {
        let p = NSEvent::mouseLocation();
        Some(pos2(
            p.x as f32,
            (height0(MainThreadMarker::new()?) - p.y) as f32,
        ))
    }

    /// What winit has no switch for. Small: on every Space and over full-screen apps, without
    /// the system's shadow (it would be drawn around the moving light).
    pub fn set_small(w: &Window, small: bool) {
        let Some(win) = ns_window(w) else { return };
        win.setHasShadow(!small);
        win.setCollectionBehavior(if small {
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
        } else {
            NSWindowCollectionBehavior::MoveToActiveSpace
        });
    }

    pub fn keep_small(_w: &Window) {}

    /// Blur what is behind the window. winit's blur is the window server's own background
    /// blur (as terminals use): it follows our rounded, tinted shape exactly, while an
    /// NSVisualEffectView added to winit's view would lie on top of what egui draws.
    pub fn set_glass(w: &Window, on: bool) -> bool {
        let on =
            on && !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency();
        w.set_blur(on);
        on
    }

    pub fn reduce_motion() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }

    /// The app the person is using, unless it is this one.
    pub fn other_app() -> Option<App> {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let pid = app.processIdentifier();
        (pid > 0 && pid as u32 != std::process::id()).then_some(pid)
    }

    /// Give the keyboard back to `app`.
    pub fn give_back(app: App) {
        if let Some(a) = NSRunningApplication::runningApplicationWithProcessIdentifier(app) {
            a.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, IsWindow, SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE,
        SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW,
        WS_EX_NOACTIVATE,
    };

    /// Windows 11 rounds the window itself; drawing our own corners would show acrylic outside
    /// them.
    pub const RADIUS: f32 = 0.0;
    pub const OWN_EDGES: bool = true;

    /// Another app's window, as a number so it can be kept.
    pub type App = isize;

    fn hwnd(w: &Window) -> Option<HWND> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        }
    }

    pub fn screens(w: &Window) -> Vec<Screen> {
        let mut all = winit_screens(w);
        for s in &mut all {
            let r = RECT {
                left: s.work.min.x as i32,
                top: s.work.min.y as i32,
                right: s.work.max.x as i32,
                bottom: s.work.max.y as i32,
            };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: both structs are ours, live across the calls, and `cbSize` is set as
            // GetMonitorInfoW asks. A null monitor is not passed on.
            let ok = unsafe {
                let m = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
                !m.is_null() && GetMonitorInfoW(m, &mut info) != 0
            };
            if ok {
                s.work = rect(info.rcWork);
            }
        }
        all
    }

    fn rect(r: RECT) -> Rect {
        Rect::from_min_max(
            pos2(r.left as f32, r.top as f32),
            pos2(r.right as f32, r.bottom as f32),
        )
    }

    pub fn frame(w: &Window) -> Option<Rect> {
        let h = hwnd(w)?;
        let mut r = RECT::default();
        // SAFETY: `h` is winit's live window and `r` is ours to write to.
        (unsafe { GetWindowRect(h, &mut r) } != 0).then(|| rect(r))
    }

    /// Move and resize in one step, so the hologram does not jump, without taking the keyboard.
    pub fn set_frame(w: &Window, r: Rect) {
        let Some(h) = hwnd(w) else { return };
        let (x, y) = (r.min.x.round() as i32, r.min.y.round() as i32);
        let (cx, cy) = (r.width().round() as i32, r.height().round() as i32);
        // SAFETY: `h` is winit's live window on this thread; the "insert after" window is
        // ignored because of SWP_NOZORDER.
        unsafe {
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                x,
                y,
                cx,
                cy,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    pub fn cursor(_w: &Window) -> Option<Pos2> {
        let mut p = POINT::default();
        // SAFETY: `p` is ours to write to.
        (unsafe { GetCursorPos(&mut p) } != 0).then(|| pos2(p.x as f32, p.y as f32))
    }

    fn set_no_activate(h: HWND, on: bool) {
        // SAFETY: `h` is winit's live window on this thread, and only the one style bit that
        // keeps clicks from activating it is changed.
        unsafe {
            let now = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let bit = WS_EX_NOACTIVATE as isize;
            let want = if on { now | bit } else { now & !bit };
            if want != now {
                SetWindowLongPtrW(h, GWL_EXSTYLE, want);
            }
        }
    }

    /// Small: clicking it leaves the keyboard with the app that is being worked on.
    pub fn set_small(w: &Window, small: bool) {
        let Some(h) = hwnd(w) else { return };
        set_no_activate(h, small);
        let corner = if small { DWMWCP_DEFAULT } else { DWMWCP_ROUND };
        // SAFETY: the pointer and size describe one local DWM_WINDOW_CORNER_PREFERENCE.
        // Windows 10 does not know this attribute and returns an error, which is fine.
        unsafe {
            DwmSetWindowAttribute(
                h,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&raw const corner).cast(),
                size_of_val(&corner) as u32,
            );
        }
    }

    /// winit writes the window styles again when it changes one of its own, so ours is checked
    /// while the window is small.
    pub fn keep_small(w: &Window) {
        if let Some(h) = hwnd(w) {
            set_no_activate(h, true);
        }
    }

    /// Acrylic (Windows 10 1809 and later). Nothing to undo when it was never available.
    pub fn set_glass(w: &Window, on: bool) -> bool {
        if on {
            window_vibrancy::apply_acrylic(w, Some((0, 20, 46, 60))).is_ok()
        } else {
            let _ = window_vibrancy::clear_acrylic(w);
            false
        }
    }

    pub fn reduce_motion() -> bool {
        let mut on: i32 = 1;
        // SAFETY: for SPI_GETCLIENTAREAANIMATION the pointer is to one BOOL, which `on` is.
        let ok = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0)
        };
        ok != 0 && on == 0
    }

    /// The window the person is using, unless it is one of ours.
    pub fn other_app() -> Option<App> {
        // SAFETY: neither call keeps a pointer; a null window is not passed on.
        unsafe {
            let h = GetForegroundWindow();
            if h.is_null() {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            (pid != GetCurrentProcessId()).then_some(h as isize)
        }
    }

    /// Give the keyboard back to `app`.
    pub fn give_back(app: App) {
        let h = app as HWND;
        // SAFETY: IsWindow accepts any value, so a window closed meanwhile is skipped.
        unsafe {
            if IsWindow(h) != 0 {
                SetForegroundWindow(h);
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod sys {
    use super::*;
    use winit::dpi::{PhysicalPosition, PhysicalSize};

    pub const RADIUS: f32 = 0.0;
    pub const OWN_EDGES: bool = true;
    pub type App = u32;

    pub fn screens(w: &Window) -> Vec<Screen> {
        winit_screens(w)
    }

    pub fn frame(w: &Window) -> Option<Rect> {
        let p = w.outer_position().ok()?;
        let s = w.outer_size();
        Some(Rect::from_min_size(
            pos2(p.x as f32, p.y as f32),
            vec2(s.width as f32, s.height as f32),
        ))
    }

    pub fn set_frame(w: &Window, r: Rect) {
        let _ = w.request_inner_size(PhysicalSize::new(r.width() as u32, r.height() as u32));
        w.set_outer_position(PhysicalPosition::new(r.min.x as i32, r.min.y as i32));
    }

    pub fn cursor(_w: &Window) -> Option<Pos2> {
        None
    }

    pub fn set_small(_w: &Window, _small: bool) {}
    pub fn keep_small(_w: &Window) {}
    pub fn set_glass(_w: &Window, _on: bool) -> bool {
        false
    }
    pub fn reduce_motion() -> bool {
        false
    }
    pub fn other_app() -> Option<App> {
        None
    }
    pub fn give_back(_app: App) {}
}
