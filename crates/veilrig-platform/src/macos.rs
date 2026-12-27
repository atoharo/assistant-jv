//! macOS backend: input with Core Graphics events, windows with the window server's list and the
//! Accessibility API, screenshots in memory with the window server's own picture.
//!
//! Coordinates. Veilrig's desktop uses the unit macOS itself uses for the pointer, windows and
//! `CGEvent`: **points**, with the origin at the top-left of the bounding box of all displays.
//! On a Retina screen that is half the physical pixel count in each direction, so screenshots are
//! scaled down to points; the model gets a picture whose coordinates are exactly the ones it
//! should click.
//!
//! Permissions. macOS asks the user for *Screen Recording* (to see other apps' windows) and
//! *Accessibility* (to send clicks and keys and to manage windows). Both are checked up front and
//! a missing one is reported with where to grant it, instead of failing silently.
//!
//! Pictures. `CGWindowListCreateImage` gives the picture in memory and leaves out windows that ask
//! not to be captured (`sharingType = none`, as the assistant's own window does). It is marked as
//! deprecated but still in the system library; it is looked up at run time, so the app starts
//! without it too. Only if it is gone or gives nothing, the `screencapture` tool writes a file
//! into a private folder, which is deleted at once; our own windows are then blacked out here.
//!
//! Nothing here goes through a shell: the programs that are started (`screencapture`, `open`)
//! get their arguments as separate strings.

use crate::keys::{keysym_for_name, mac_keycodes_for_keysym};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayBounds, CGEvent, CGEventField,
    CGEventFlags, CGEventTapLocation, CGEventType, CGGetActiveDisplayList, CGImage,
    CGInterpolationQuality, CGMainDisplayID, CGMouseButton, CGScrollEventUnit,
    CGWindowListCopyWindowInfo, CGWindowListOption,
};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use veilrig_core::action::{MouseButton, WindowOp};
use veilrig_core::frame::Frame;
use veilrig_core::geometry::{Point, Rect, ScreenInfo};
use veilrig_core::monitors::{self, MonitorInfo};
use veilrig_core::platform::{ControlInfo, Platform, ScreenWindow, WindowInfo};
use veilrig_core::{Error, Result};

// Permission and Accessibility entry points that the generated bindings do not cover.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *mut core::ffi::c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut core::ffi::c_void,
        attribute: *const CFString,
        value: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *mut core::ffi::c_void,
        attribute: *const CFString,
        value: *const core::ffi::c_void,
    ) -> i32;
    fn AXUIElementCreateSystemWide() -> *mut core::ffi::c_void;
    fn AXUIElementSetMessagingTimeout(element: *mut core::ffi::c_void, seconds: f32) -> i32;
    fn AXUIElementGetPid(element: *mut core::ffi::c_void, pid: *mut i32) -> i32;
    fn AXUIElementCopyElementAtPosition(
        application: *mut core::ffi::c_void,
        x: f32,
        y: f32,
        element: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn AXUIElementPerformAction(element: *mut core::ffi::c_void, action: *const CFString) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const core::ffi::c_void);
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// On while a password is being typed anywhere (every program's secure fields turn it on).
    fn IsSecureEventInputEnabled() -> u8;
}

unsafe extern "C" {
    fn dlsym(
        handle: *mut core::ffi::c_void,
        name: *const core::ffi::c_char,
    ) -> *mut core::ffi::c_void;
}

/// Is Screen Recording allowed for this program?
pub fn screen_recording_allowed() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Ask the system for Screen Recording. It shows its own dialog once and lists the app in System
/// Settings; the person switches it on there.
pub fn request_screen_recording() {
    unsafe {
        let _ = CGRequestScreenCaptureAccess();
    }
}

/// Is Accessibility (sending input, managing windows) allowed for this program?
pub fn accessibility_allowed() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask the system for Accessibility: it shows its own dialog and lists the app in System
/// Settings; the person switches it on there.
pub fn request_accessibility() {
    use core::ffi::{c_char, c_void};
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            alloc: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
    }
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: plain Core Foundation calls with valid, NUL-terminated and non-null arguments; both
    // created objects are released once.
    unsafe {
        let key = CFStringCreateWithCString(
            core::ptr::null(),
            c"AXTrustedCheckOptionPrompt".as_ptr(),
            UTF8,
        );
        if key.is_null() {
            return;
        }
        let value = kCFBooleanTrue;
        let options = CFDictionaryCreate(
            core::ptr::null(),
            &key,
            &value,
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        if !options.is_null() {
            let _ = AXIsProcessTrustedWithOptions(options);
            CFRelease(options);
        }
        CFRelease(key);
    }
}

fn cg_err(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

const SCREEN_RECORDING_HELP: &str = "Veilrig needs Screen Recording permission: open System Settings > Privacy & Security > Screen & System Audio Recording, switch Veilrig (or your terminal) on, then restart it";
const ACCESSIBILITY_HELP: &str = "Veilrig needs Accessibility permission to click and type: open System Settings > Privacy & Security > Accessibility, switch Veilrig (or your terminal) on, then restart it";

/// Modifier flag bits of `CGEventFlags`.
const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_OPTION: u64 = 0x0008_0000;
const FLAG_COMMAND: u64 = 0x0010_0000;

fn modifier_flag(keycode: u16) -> Option<u64> {
    match keycode {
        56 | 60 => Some(FLAG_SHIFT),
        59 | 62 => Some(FLAG_CONTROL),
        58 | 61 => Some(FLAG_OPTION),
        55 | 54 => Some(FLAG_COMMAND),
        _ => None,
    }
}

#[derive(Default)]
struct Input {
    /// Modifier flags held through `key`.
    flags: u64,
    /// Which mouse buttons are down, so moves become drags.
    down: [bool; 3],
    /// The previous press, for the click count that makes a double click.
    last_click: Option<(Instant, MouseButton, i64)>,
}

pub struct MacPlatform {
    input: Mutex<Input>,
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

impl MacPlatform {
    pub fn connect() -> Result<Self> {
        if !accessibility_allowed() {
            // Ask once: this shows the system dialog that leads to the right settings pane.
            tracing::warn!("{ACCESSIBILITY_HELP}");
        }
        if !screen_recording_allowed() {
            unsafe {
                let _ = CGRequestScreenCaptureAccess();
            }
            tracing::warn!("{SCREEN_RECORDING_HELP}");
        }
        clean_shots();
        Ok(Self {
            input: Mutex::new(Input::default()),
            clipboard: Mutex::new(None),
        })
    }

    fn require_accessibility() -> Result<()> {
        if accessibility_allowed() {
            Ok(())
        } else {
            Err(Error::Unsupported(ACCESSIBILITY_HELP.into()))
        }
    }

    /// The bounding box of all displays, in points: where the desktop's (0,0) sits.
    fn desktop() -> Rect {
        let m = display_rects();
        if m.is_empty() {
            return Rect::new(0, 0, 1, 1);
        }
        monitors::bounding(
            &m.iter()
                .enumerate()
                .map(|(i, r)| MonitorInfo {
                    index: i,
                    name: String::new(),
                    rect: *r,
                    primary: i == 0,
                })
                .collect::<Vec<_>>(),
        )
    }

    fn to_global(p: Point) -> CGPoint {
        let d = Self::desktop();
        CGPoint {
            x: f64::from(p.x + d.x),
            y: f64::from(p.y + d.y),
        }
    }

    fn post(event: Option<CFRetained<CGEvent>>) -> Result<()> {
        let ev = event.ok_or_else(|| Error::platform("could not create an input event"))?;
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
        Ok(())
    }

    fn key_event(&self, keycode: u16, down: bool) -> Result<()> {
        Self::require_accessibility()?;
        let mut st = self.input.lock().unwrap();
        if let Some(flag) = modifier_flag(keycode) {
            if down {
                st.flags |= flag;
            } else {
                st.flags &= !flag;
            }
        }
        let ev = CGEvent::new_keyboard_event(None, keycode, down)
            .ok_or_else(|| Error::platform("could not create a key event"))?;
        CGEvent::set_flags(Some(&ev), CGEventFlags(st.flags));
        Self::post(Some(ev))
    }

    /// Type one character through its Unicode value, whatever the keyboard layout is.
    fn type_unicode(&self, c: char) -> Result<()> {
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        for down in [true, false] {
            let ev = CGEvent::new_keyboard_event(None, 0, down)
                .ok_or_else(|| Error::platform("could not create a key event"))?;
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&ev), units.len() as u64, units.as_ptr());
            }
            // The text must not pick up Shift/Command that happen to be held.
            CGEvent::set_flags(Some(&ev), CGEventFlags(0));
            Self::post(Some(ev))?;
        }
        Ok(())
    }

    /// The picture of `rect` (global points) in `rect`'s own size, RGBA. `None` when the system
    /// no longer offers this or gives nothing.
    fn capture_in_memory(rect: Rect) -> Option<Vec<u8>> {
        type CreateImage =
            unsafe extern "C-unwind" fn(CGRect, u32, u32, u32) -> Option<NonNull<CGImage>>;
        /// `RTLD_DEFAULT` of macOS: search every loaded library.
        const EVERYWHERE: *mut core::ffi::c_void = -2isize as *mut core::ffi::c_void;
        const ON_SCREEN_ONLY: u32 = 1;
        // SAFETY: a lookup by a NUL-terminated name.
        let f = unsafe { dlsym(EVERYWHERE, c"CGWindowListCreateImage".as_ptr()) };
        if f.is_null() {
            return None;
        }
        // SAFETY: the documented C signature of CGWindowListCreateImage, whose options are u32.
        let create: CreateImage = unsafe { std::mem::transmute(f) };
        let bounds = CGRect {
            origin: CGPoint {
                x: f64::from(rect.x),
                y: f64::from(rect.y),
            },
            size: CGSize {
                width: f64::from(rect.width),
                height: f64::from(rect.height),
            },
        };
        // SAFETY: plain values; the returned image follows the Create rule and is released once.
        let image = unsafe {
            create(bounds, ON_SCREEN_ONLY, 0, 0).map(|p| CFRetained::<CGImage>::from_raw(p))
        }?;
        if CGImage::width(Some(&image)) < 2 || CGImage::height(Some(&image)) < 2 {
            return None;
        }
        // Drawing into our own bitmap settles pixel format, colours and Retina scale in one step.
        let (w, h) = (rect.width as usize, rect.height as usize);
        let mut px = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
        let space = CGColorSpace::new_device_rgb()?;
        // kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big: R, G, B, A in memory.
        const RGBA: u32 = 1 | (4 << 12);
        // SAFETY: the buffer has h rows of w * 4 bytes and outlives the context.
        let ctx = unsafe {
            CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), RGBA)
        }?;
        CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
        CGContext::draw_image(
            Some(&ctx),
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: bounds.size,
            },
            Some(&image),
        );
        drop(ctx);
        for p in px.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        Some(px)
    }

    /// The fallback: the system tool, through a file only this person can read.
    fn capture_through_file(rect: Rect) -> Result<Vec<u8>> {
        /// Deletes the picture however this ends.
        struct Shot(PathBuf);
        impl Drop for Shot {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let shot = Shot(shots_dir()?.join(format!("{}.png", uuid_like())));
        let region = format!("{},{},{},{}", rect.x, rect.y, rect.width, rect.height);
        let status = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-t", "png", "-R", &region])
            .arg(&shot.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| Error::platform(format!("cannot run screencapture: {e}")))?;
        if !status.success() {
            return Err(Error::platform("screencapture failed"));
        }
        let png = std::fs::read(&shot.0).map_err(cg_err)?;
        drop(shot);
        let img =
            image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(cg_err)?;
        // A Retina screen delivers twice as many pixels as points; bring it back to points.
        let img = if img.width() != rect.width || img.height() != rect.height {
            img.resize_exact(
                rect.width,
                rect.height,
                image::imageops::FilterType::Triangle,
            )
        } else {
            img
        };
        Ok(img.to_rgba8().into_raw())
    }
}

fn shots_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Caches/assistant-jv/screen"))
}

/// The private folder of the fallback, mode 0700.
fn shots_dir() -> Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let dir = shots_path().ok_or_else(|| Error::platform("the home folder is not known"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(cg_err)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(cg_err)?;
    Ok(dir)
}

/// Delete pictures that a crash may have left behind. Fresh ones may be in use.
fn clean_shots() {
    let Some(rd) = shots_path().and_then(|d| std::fs::read_dir(d).ok()) else {
        return;
    };
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age > Duration::from_secs(60));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn uuid_like() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{n}", std::process::id())
}

/// Every active display's rectangle in points, main display first.
fn display_rects() -> Vec<Rect> {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if err.0 != 0 || n == 0 {
        let b = CGDisplayBounds(CGMainDisplayID());
        return vec![Rect::new(
            b.origin.x as i32,
            b.origin.y as i32,
            b.size.width as u32,
            b.size.height as u32,
        )];
    }
    ids[..n as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            Rect::new(
                b.origin.x.round() as i32,
                b.origin.y.round() as i32,
                b.size.width.round() as u32,
                b.size.height.round() as u32,
            )
        })
        .collect()
}

fn dict_str(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<String> {
    d.get(key)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
}

fn dict_i64(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<i64> {
    d.get(key)?.downcast::<CFNumber>().ok()?.as_i64()
}

fn dict_f64(d: &CFDictionary<CFString, CFType>, key: &str) -> Option<f64> {
    d.get(&*CFString::from_str(key))?
        .downcast::<CFNumber>()
        .ok()?
        .as_f64()
}

/// A window as the window server reports it, in desktop points.
struct Win {
    id: u64,
    pid: i32,
    owner: String,
    title: String,
    rect: Rect,
    /// 0 for ordinary windows; menus, the Dock, floating panels and overlays are above it.
    layer: i64,
}

impl Win {
    /// An ordinary window, not a menu extra, a shadow or another sliver.
    fn ordinary(&self) -> bool {
        self.layer == 0 && self.rect.width >= 40 && self.rect.height >= 24
    }

    /// The pointer that the app draws where it is about to act. It lets every click through, so
    /// it is not "the assistant's own window over that spot".
    fn is_own_pointer(&self) -> bool {
        self.pid == std::process::id() as i32 && self.layer == POINTER_LAYER as i64
    }

    fn info(self, active: bool) -> WindowInfo {
        WindowInfo {
            id: self.id,
            title: if self.title.is_empty() {
                self.owner.clone()
            } else {
                self.title
            },
            class: self.owner.to_lowercase(),
            rect: self.rect,
            active,
        }
    }
}

fn front_pid() -> Option<i32> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|a| a.processIdentifier())
}

/// Every visible window, front to back, of any layer. An error when the system gives no list:
/// an empty one would mean "nothing private is open".
fn window_list() -> Result<Vec<Win>> {
    use objc2_core_graphics::{
        kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
        kCGWindowOwnerName, kCGWindowOwnerPID,
    };
    // These keys are constants of the system library.
    let (k_alpha, k_layer, k_number, k_pid, k_owner, k_name, k_bounds) = unsafe {
        (
            kCGWindowAlpha,
            kCGWindowLayer,
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowOwnerName,
            kCGWindowName,
            kCGWindowBounds,
        )
    };
    let desk = MacPlatform::desktop();
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return Err(Error::platform("macOS gave no list of the open windows"));
    };
    let list: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(list) };
    let mut out = vec![];
    for item in list.to_vec() {
        let Ok(d) = item.downcast::<CFDictionary>() else {
            continue;
        };
        let d: &CFDictionary<CFString, CFType> = unsafe { d.cast_unchecked() };
        let layer = dict_i64(d, k_layer).unwrap_or(0);
        let alpha = d
            .get(k_alpha)
            .and_then(|a| a.downcast::<CFNumber>().ok())
            .and_then(|a| a.as_f64());
        if alpha == Some(0.0) {
            continue; // nothing of it can be seen or clicked
        }
        let (Some(id), Some(pid)) = (dict_i64(d, k_number), dict_i64(d, k_pid)) else {
            continue;
        };
        let owner = dict_str(d, k_owner).unwrap_or_default();
        let title = dict_str(d, k_name).unwrap_or_default();
        let Some(bounds) = d
            .get(k_bounds)
            .and_then(|b| b.downcast::<CFDictionary>().ok())
        else {
            continue;
        };
        let bounds: &CFDictionary<CFString, CFType> = unsafe { bounds.cast_unchecked() };
        let (Some(x), Some(y), Some(w), Some(h)) = (
            dict_f64(bounds, "X"),
            dict_f64(bounds, "Y"),
            dict_f64(bounds, "Width"),
            dict_f64(bounds, "Height"),
        ) else {
            continue;
        };
        if w < 1.0 || h < 1.0 {
            continue;
        }
        out.push(Win {
            id: id as u64,
            pid: pid as i32,
            owner,
            title,
            rect: Rect::new(
                x.round() as i32 - desk.x,
                y.round() as i32 - desk.y,
                w.round() as u32,
                h.round() as u32,
            ),
            layer,
        });
    }
    Ok(out)
}

/// Reading single controls through the Accessibility API. Only names and roles are read, and the
/// value of plain text; never what is in a field.
mod controls {
    use super::*;
    use core::ffi::c_void;
    use std::collections::HashSet;

    type Element = CFRetained<CFType>;

    /// How long one answer of a program may take, and a whole lookup.
    const ONE_ANSWER: f32 = 0.5;
    const BUDGET: Duration = Duration::from_millis(1200);
    const PARENTS: usize = 8;

    // AXError values.
    const CANNOT_COMPLETE: i32 = -25204;
    const NO_VALUE: i32 = -25212;

    fn ptr(e: &Element) -> *mut c_void {
        CFRetained::as_ptr(e).as_ptr().cast()
    }

    /// Takes over a reference that follows the Create/Copy rule.
    fn own(p: *mut c_void) -> Option<Element> {
        // SAFETY: called only with what a Copy/Create function just returned.
        NonNull::new(p.cast::<CFType>()).map(|p| unsafe { CFRetained::from_raw(p) })
    }

    fn slow() -> Error {
        Error::platform("the program did not answer in time about its controls")
    }

    struct Reader {
        end: Instant,
    }

    impl Reader {
        fn new() -> Self {
            Self {
                end: Instant::now() + BUDGET,
            }
        }

        /// `Ok(None)`: the element has no such attribute.
        fn attr(&self, e: &Element, name: &'static str) -> Result<Option<Element>> {
            if Instant::now() > self.end {
                return Err(slow());
            }
            let name = CFString::from_static_str(name);
            let mut v: *mut c_void = std::ptr::null_mut();
            let err = unsafe { AXUIElementCopyAttributeValue(ptr(e), &*name, &mut v) };
            match err {
                0 => Ok(own(v)),
                CANNOT_COMPLETE => Err(slow()),
                _ => Ok(None),
            }
        }

        fn text(&self, e: &Element, name: &'static str) -> Result<String> {
            Ok(self
                .attr(e, name)?
                .and_then(|v| v.downcast::<CFString>().ok())
                .map(|s| s.to_string().trim().to_string())
                .unwrap_or_default())
        }

        fn children(&self, e: &Element) -> Result<Vec<Element>> {
            let Some(list) = self
                .attr(e, "AXChildren")?
                .and_then(|v| v.downcast::<CFArray>().ok())
            else {
                return Ok(vec![]);
            };
            // SAFETY: AXChildren is an array of AXUIElement objects.
            let list: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(list) };
            Ok(list.to_vec())
        }

        fn first_text(&self, e: &Element, names: &[&'static str]) -> Result<String> {
            for n in names {
                let t = self.text(e, n)?;
                if !t.is_empty() {
                    return Ok(t);
                }
            }
            Ok(String::new())
        }

        /// The text inside a control that has no label of its own.
        fn inner_text(&self, e: &Element, depth: usize, left: &mut usize) -> Result<String> {
            for c in self.children(e)? {
                if *left == 0 {
                    break;
                }
                *left -= 1;
                let role = self.text(&c, "AXRole")?;
                let t = match role.as_str() {
                    "AXStaticText" => {
                        self.first_text(&c, &["AXValue", "AXTitle", "AXDescription"])?
                    }
                    "AXTextField" | "AXTextArea" | "AXComboBox" => String::new(),
                    _ => self.first_text(&c, &["AXTitle", "AXDescription"])?,
                };
                if !t.is_empty() {
                    return Ok(t);
                }
                if depth > 0 {
                    let t = self.inner_text(&c, depth - 1, left)?;
                    if !t.is_empty() {
                        return Ok(t);
                    }
                }
            }
            Ok(String::new())
        }

        fn info(&self, e: &Element) -> Result<ControlInfo> {
            let ax = self.text(e, "AXRole")?;
            let sub = self.text(e, "AXSubrole")?;
            let role = role_word(&ax, &sub);
            let editable =
                matches!(role, "text field" | "text area" | "search field") || (ax == "AXComboBox");
            let mut name = self.first_text(e, &["AXTitle", "AXDescription"])?;
            if name.is_empty() && editable {
                name = self.text(e, "AXPlaceholderValue")?;
            }
            if name.is_empty() && ax == "AXStaticText" {
                name = self.text(e, "AXValue")?;
            }
            if name.is_empty() && role == "window close button" {
                name = "close".into();
            }
            if name.is_empty()
                && matches!(
                    sub.as_str(),
                    "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton"
                )
            {
                name = "resize the window".into();
            }
            if name.is_empty()
                && let Some(label) = self.attr(e, "AXTitleUIElement")?
            {
                name = self.first_text(&label, &["AXValue", "AXTitle", "AXDescription"])?;
            }
            if name.is_empty() && (presses(role) || is_row(role)) {
                name = self.inner_text(e, 3, &mut 24)?;
            }
            if name.is_empty() {
                name = self.text(e, "AXHelp")?;
            }
            Ok(ControlInfo {
                name: name.chars().take(300).collect(),
                role: role.into(),
                editable,
                secure: sub == "AXSecureTextField",
            })
        }
    }

    fn presses(role: &str) -> bool {
        matches!(
            role,
            "button"
                | "window close button"
                | "link"
                | "menu item"
                | "menu button"
                | "pop up button"
                | "tab"
                | "check box"
                | "radio button"
                | "dock item"
        )
    }

    fn is_row(role: &str) -> bool {
        matches!(role, "row" | "cell")
    }

    fn role_word(ax: &str, sub: &str) -> &'static str {
        match (ax, sub) {
            (_, "AXCloseButton") => "window close button",
            (_, "AXSearchField") => "search field",
            (_, "AXTabButton") => "tab",
            ("AXButton", _) => "button",
            ("AXLink", _) => "link",
            ("AXMenuItem", _) => "menu item",
            ("AXMenuButton", _) => "menu button",
            ("AXMenuBarItem", _) => "menu",
            ("AXPopUpButton", _) => "pop up button",
            ("AXCheckBox", _) => "check box",
            ("AXRadioButton", _) => "radio button",
            ("AXDockItem", _) => "dock item",
            ("AXTextField", _) => "text field",
            ("AXTextArea", _) => "text area",
            ("AXComboBox", _) => "combo box",
            ("AXStaticText" | "AXHeading", _) => "text",
            ("AXImage", _) => "image",
            ("AXRow", _) => "row",
            ("AXCell", _) => "cell",
            ("AXWebArea", _) => "web area",
            ("AXWindow" | "AXSheet" | "AXApplication", _) => "window",
            ("AXScrollArea", _) => "scroll area",
            ("AXScrollBar", _) => "scroll bar",
            ("AXSlider", _) => "slider",
            ("AXCanvas", _) => "canvas",
            _ => "group",
        }
    }

    fn system() -> Result<Element> {
        MacPlatform::require_accessibility()?;
        let e = own(unsafe { AXUIElementCreateSystemWide() })
            .ok_or_else(|| Error::platform("cannot read the controls on the screen"))?;
        // On the system-wide element this is the limit for every question of this program.
        unsafe { AXUIElementSetMessagingTimeout(ptr(&e), ONE_ANSWER) };
        Ok(e)
    }

    /// Browsers and programs made with web technology build their list of controls only when a
    /// helper asks for it. Returns whether this was the first time for this program.
    fn wake(e: &Element) -> bool {
        static AWAKE: Mutex<Option<HashSet<i32>>> = Mutex::new(None);
        let Some(pid) = pid_of(e) else {
            return false;
        };
        if !AWAKE
            .lock()
            .unwrap()
            .get_or_insert_with(HashSet::new)
            .insert(pid)
        {
            return false;
        }
        let Some(app) = own(unsafe { AXUIElementCreateApplication(pid) }) else {
            return false;
        };
        let yes = CFBoolean::new(true) as *const CFBoolean as *const c_void;
        let set = |name: &'static str| {
            let name = CFString::from_static_str(name);
            unsafe { AXUIElementSetAttributeValue(ptr(&app), &*name, yes) == 0 }
        };
        set("AXManualAccessibility") || set("AXEnhancedUserInterface")
    }

    /// The program an element belongs to.
    fn pid_of(e: &Element) -> Option<i32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(ptr(e), &mut pid) } == 0 && pid > 0).then_some(pid)
    }

    fn hit(sys: &Element, p: CGPoint) -> Result<Option<Element>> {
        let mut e: *mut c_void = std::ptr::null_mut();
        match unsafe { AXUIElementCopyElementAtPosition(ptr(sys), p.x as f32, p.y as f32, &mut e) }
        {
            0 => Ok(own(e)),
            NO_VALUE => Ok(None),
            CANNOT_COMPLETE => Err(slow()),
            n => Err(Error::platform(format!(
                "the program does not tell what is at that place ({n})"
            ))),
        }
    }

    /// The control at a global point; `browser` = the window there belongs to a web browser.
    /// `below` is the program whose ordinary window is there. The pointer that the app draws may
    /// float over the spot, and is looked through by asking that program itself.
    pub fn at(p: CGPoint, browser: bool, below: Option<i32>) -> Result<Option<ControlInfo>> {
        let mut sys = system()?;
        let me = std::process::id() as i32;
        if let Some(pid) = below.filter(|pid| *pid != me)
            && hit(&sys, p)?.is_some_and(|e| pid_of(&e) == Some(me))
            && let Some(app) = own(unsafe { AXUIElementCreateApplication(pid) })
        {
            sys = app;
        }
        let Some(mut e) = hit(&sys, p)? else {
            return Ok(None);
        };
        if wake(&e) {
            std::thread::sleep(Duration::from_millis(300));
            match hit(&sys, p)? {
                Some(again) => e = again,
                None => return Ok(None),
            }
        }
        let r = Reader::new();
        let first = r.info(&e)?;
        if presses(&first.role) || first.editable {
            return Ok(Some(first));
        }
        // Text, a picture or a box inside a button: the button is what gets the click.
        let mut row: Option<ControlInfo> = None;
        let mut in_page = first.role == "web area";
        if in_page && r.children(&e)?.is_empty() {
            return Err(Error::platform("the page does not tell its controls yet"));
        }
        let mut up = r.attr(&e, "AXParent")?;
        for _ in 0..PARENTS {
            let Some(parent) = up else { break };
            let role = role_word(&r.text(&parent, "AXRole")?, &r.text(&parent, "AXSubrole")?);
            if presses(role) || matches!(role, "text field" | "text area" | "search field") {
                let mut c = r.info(&parent)?;
                if c.name.is_empty() && first.role == "text" {
                    c.name = first.name.clone();
                }
                return Ok(Some(c));
            }
            if is_row(role) && row.is_none() {
                let mut c = r.info(&parent)?;
                if first.role == "text" {
                    c.name = first.name.clone();
                }
                row = Some(c);
            }
            in_page |= role == "web area";
            if matches!(role, "window" | "web area") {
                break;
            }
            up = r.attr(&parent, "AXParent")?;
        }
        if let Some(row) = row {
            return Ok(Some(row));
        }
        // A browser that shows only one big box has not built its list of controls.
        if browser
            && !in_page
            && matches!(first.role.as_str(), "group" | "window" | "scroll area")
            && r.children(&e)?.is_empty()
        {
            return Err(Error::platform("the browser does not tell its controls"));
        }
        Ok(Some(first))
    }

    pub fn focused() -> Result<Option<ControlInfo>> {
        let secret = unsafe { IsSecureEventInputEnabled() } != 0;
        let secret_only = || {
            secret.then(|| ControlInfo {
                role: "text field".into(),
                editable: true,
                secure: true,
                ..Default::default()
            })
        };
        let read = || -> Result<Option<ControlInfo>> {
            let sys = system()?;
            let r = Reader::new();
            let mut e = r.attr(&sys, "AXFocusedUIElement")?;
            if e.is_none()
                && let Some(pid) = front_pid()
                && let Some(app) = own(unsafe { AXUIElementCreateApplication(pid) })
            {
                wake(&app);
                e = r.attr(&app, "AXFocusedUIElement")?;
            }
            e.map(|e| r.info(&e)).transpose()
        };
        match read() {
            Ok(Some(mut c)) => {
                c.secure |= secret;
                Ok(Some(c))
            }
            Ok(None) => Ok(secret_only()),
            Err(e) => secret_only().map(Some).ok_or(e),
        }
    }
}

/// Run `f` with the Accessibility element of the frontmost application, released afterwards.
fn with_front_app<T>(f: impl FnOnce(*mut core::ffi::c_void) -> Result<T>) -> Result<T> {
    MacPlatform::require_accessibility()?;
    let app = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .ok_or_else(|| Error::InvalidAction("there is no active window".into()))?;
    let el = unsafe { AXUIElementCreateApplication(app.processIdentifier()) };
    if el.is_null() {
        return Err(Error::platform("cannot reach the application's windows"));
    }
    let r = f(el);
    unsafe { CFRelease(el) };
    r
}

/// The focused window's Accessibility element of `app`, or an error. The caller releases it.
fn focused_window(app: *mut core::ffi::c_void) -> Result<*mut core::ffi::c_void> {
    let attr = CFString::from_static_str("AXFocusedWindow");
    let mut win: *mut core::ffi::c_void = std::ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(app, &*attr, &mut win) };
    if err != 0 || win.is_null() {
        return Err(Error::InvalidAction("there is no active window".into()));
    }
    Ok(win)
}

/// Press the window's close / zoom button by its attribute name.
fn press_window_button(win: *mut core::ffi::c_void, button_attr: &'static str) -> Result<()> {
    let attr = CFString::from_static_str(button_attr);
    let mut button: *mut core::ffi::c_void = std::ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(win, &*attr, &mut button) };
    if err != 0 || button.is_null() {
        return Err(Error::Unsupported("this window has no such button".into()));
    }
    let press = CFString::from_static_str("AXPress");
    let r = unsafe { AXUIElementPerformAction(button, &*press) };
    unsafe { CFRelease(button) };
    if r == 0 {
        Ok(())
    } else {
        Err(Error::platform("the application refused the window action"))
    }
}

impl Platform for MacPlatform {
    fn name(&self) -> &str {
        "macos"
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        let d = Self::desktop();
        Ok(ScreenInfo {
            width: d.width,
            height: d.height,
        })
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let d = Self::desktop();
        let list: Vec<MonitorInfo> = display_rects()
            .into_iter()
            .enumerate()
            .map(|(i, r)| MonitorInfo {
                index: 0,
                name: format!("display {}", i + 1),
                rect: Rect::new(r.x - d.x, r.y - d.y, r.width, r.height),
                primary: i == 0,
            })
            .collect();
        Ok(monitors::normalize(list))
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        if !screen_recording_allowed() {
            return Err(Error::Unsupported(SCREEN_RECORDING_HELP.into()));
        }
        let desk = Self::desktop();
        let full = Rect::new(0, 0, desk.width, desk.height);
        let r = match region {
            Some(r) => full
                .intersect(&r)
                .ok_or_else(|| Error::InvalidAction("region outside screen".into()))?,
            None => full,
        };
        let global = Rect::new(r.x + desk.x, r.y + desk.y, r.width, r.height);
        if let Some(px) = Self::capture_in_memory(global) {
            return Frame::new(r.width, r.height, px);
        }
        let me = std::process::id() as i32;
        let own: Vec<Rect> = window_list()?
            .into_iter()
            .filter(|w| w.pid == me && !w.is_own_pointer())
            .map(|w| w.rect)
            .collect();
        let mut frame = Frame::new(r.width, r.height, Self::capture_through_file(global)?)?;
        frame.redact(&own, (r.x, r.y));
        Ok(frame)
    }

    fn cursor_position(&self) -> Result<Point> {
        let ev = CGEvent::new(None).ok_or_else(|| Error::platform("cannot read the pointer"))?;
        let p = CGEvent::location(Some(&ev));
        let d = Self::desktop();
        Ok(Point::new(
            p.x.round() as i32 - d.x,
            p.y.round() as i32 - d.y,
        ))
    }

    fn mouse_move(&self, to: Point) -> Result<()> {
        Self::require_accessibility()?;
        let st = self.input.lock().unwrap();
        let (kind, button) = if st.down[0] {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if st.down[1] {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else if st.down[2] {
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left)
        };
        Self::post(CGEvent::new_mouse_event(
            None,
            kind,
            Self::to_global(to),
            button,
        ))
    }

    fn mouse_button(&self, button: MouseButton, down: bool) -> Result<()> {
        Self::require_accessibility()?;
        let at = Self::to_global(self.cursor_position()?);
        let mut st = self.input.lock().unwrap();
        let idx = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
        };
        let (kind, cg) = match (button, down) {
            (MouseButton::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
            (MouseButton::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
            (MouseButton::Right, true) => (CGEventType::RightMouseDown, CGMouseButton::Right),
            (MouseButton::Right, false) => (CGEventType::RightMouseUp, CGMouseButton::Right),
            (MouseButton::Middle, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
            (MouseButton::Middle, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
        };
        // macOS only recognises a double click when the second press says it is the second.
        let count = if down {
            let n = match st.last_click {
                Some((t, b, n)) if b == button && t.elapsed() < Duration::from_millis(450) => n + 1,
                _ => 1,
            };
            st.last_click = Some((Instant::now(), button, n));
            n
        } else {
            st.last_click.map_or(1, |(_, _, n)| n)
        };
        st.down[idx] = down;
        let ev = CGEvent::new_mouse_event(None, kind, at, cg)
            .ok_or_else(|| Error::platform("could not create a mouse event"))?;
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventClickState, count);
        Self::post(Some(ev))
    }

    /// Post the click's mouse events to the application that owns the window under the point
    /// (`CGEventPostToPid`). The system pointer does not move and the front application does not
    /// change. Needs the same Accessibility permission as normal input. Applications that only
    /// react to clicks while frontmost will ignore it; that shows up as "nothing changed" on the
    /// next screenshot.
    fn background_click(&self, at: Point, button: MouseButton, count: u32) -> Result<bool> {
        Self::require_accessibility()?;
        let windows: Vec<(i32, Rect)> = window_list()?
            .into_iter()
            .filter(Win::ordinary)
            .map(|w| (w.pid, w.rect))
            .collect();
        let Some(pid) = crate::bgclick::owner_at(&windows, at, std::process::id() as i32) else {
            return Ok(false);
        };
        let global = Self::to_global(at);
        let (down, up, cg) = match button {
            MouseButton::Left => (
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGMouseButton::Left,
            ),
            MouseButton::Right => (
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGMouseButton::Right,
            ),
            MouseButton::Middle => (
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
                CGMouseButton::Center,
            ),
        };
        for i in 0..count.clamp(1, 3) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(40));
            }
            for kind in [down, up] {
                let ev = CGEvent::new_mouse_event(None, kind, global, cg)
                    .ok_or_else(|| Error::platform("could not create a mouse event"))?;
                // The click count is how macOS tells a double click from two single ones.
                CGEvent::set_integer_value_field(
                    Some(&ev),
                    CGEventField::MouseEventClickState,
                    i64::from(i + 1),
                );
                CGEvent::post_to_pid(pid, Some(&ev));
            }
        }
        Ok(true)
    }

    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        Self::require_accessibility()?;
        // Positive dy scrolls down; Core Graphics counts positive as up (and positive horizontal
        // as left), so both are negated.
        for _ in 0..dy.unsigned_abs().max(dx.unsigned_abs()).min(100) {
            let (sy, sx) = (-dy.signum(), -dx.signum());
            Self::post(CGEvent::new_scroll_wheel_event2(
                None,
                CGScrollEventUnit::Line,
                2,
                sy,
                sx,
                0,
            ))?;
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let mut chars = key.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let held = self.input.lock().unwrap().flags;
            let chord_modifier = held & (FLAG_CONTROL | FLAG_OPTION | FLAG_COMMAND) != 0;
            // Plain characters are typed by value so every layout works; with Ctrl/Option/Command
            // held it is a shortcut, which is addressed by key position.
            if !chord_modifier && !c.is_ascii_control() {
                return if down { self.type_unicode(c) } else { Ok(()) };
            }
        }
        let sym = keysym_for_name(key)
            .ok_or_else(|| Error::InvalidAction(format!("unknown key '{key}'")))?;
        let code = mac_keycodes_for_keysym(sym)
            .first()
            .copied()
            .ok_or_else(|| {
                Error::InvalidAction(format!("key '{key}' is not available on macOS"))
            })?;
        self.key_event(code, down)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => {
                    self.key_event(36, true)?;
                    self.key_event(36, false)?;
                }
                '\t' => {
                    self.key_event(48, true)?;
                    self.key_event(48, false)?;
                }
                c => self.type_unicode(c)?,
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let front = front_pid();
        let mut first_of_front = true;
        Ok(window_list()?
            .into_iter()
            .filter(Win::ordinary)
            .map(|w| {
                let active = Some(w.pid) == front && std::mem::take(&mut first_of_front);
                w.info(active)
            })
            .collect())
    }

    fn screen_windows(&self) -> Result<Vec<ScreenWindow>> {
        let front = front_pid();
        let me = std::process::id() as i32;
        let mut first_of_front = true;
        Ok(window_list()?
            .into_iter()
            .filter(|w| !w.is_own_pointer())
            .map(|w| {
                let (own, solid) = (w.pid == me, w.ordinary());
                // Our own small window floats above layer 0 and can still have the keyboard.
                let active =
                    Some(w.pid) == front && (solid || own) && std::mem::take(&mut first_of_front);
                ScreenWindow {
                    window: w.info(active),
                    own,
                    solid,
                }
            })
            .collect())
    }

    fn reads_controls(&self) -> bool {
        true
    }

    fn control_at(&self, at: Point) -> Result<Option<ControlInfo>> {
        let below = window_list()?
            .into_iter()
            .find(|w| w.ordinary() && w.rect.contains(at));
        let browser = below
            .as_ref()
            .is_some_and(|w| veilrig_core::safety::is_browser(&w.owner));
        controls::at(Self::to_global(at), browser, below.map(|w| w.pid))
    }

    fn focused_control(&self) -> Result<Option<ControlInfo>> {
        controls::focused()
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.list_windows()?.into_iter().find(|w| w.active))
    }

    fn focus_window(&self, id: u64) -> Result<()> {
        let pid = window_list()?
            .into_iter()
            .find(|w| w.id == id)
            .map(|w| w.pid)
            .ok_or_else(|| Error::InvalidAction("that window no longer exists".into()))?;
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| Error::InvalidAction("that application is no longer running".into()))?;
        if app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows) {
            Ok(())
        } else {
            Err(Error::platform(
                "macOS would not bring that application forward",
            ))
        }
    }

    fn clipboard_get(&self) -> Result<String> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(cg_err)?);
        }
        match g.as_mut().unwrap().get_text() {
            Ok(t) => Ok(t),
            Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
            Err(e) => Err(cg_err(e)),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<()> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(cg_err)?);
        }
        g.as_mut()
            .unwrap()
            .set_text(text.to_string())
            .map_err(cg_err)
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(Error::Denied("only http(s) URLs can be opened".into()));
        }
        Command::new("/usr/bin/open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| Error::platform(format!("open failed: {e}")))
    }

    fn window_op(&self, op: WindowOp) -> Result<()> {
        match op {
            WindowOp::Fullscreen | WindowOp::ExitFullscreen => {
                // Control+Command+F toggles full screen in macOS apps.
                for (code, down) in [
                    (59, true),
                    (55, true),
                    (3, true),
                    (3, false),
                    (55, false),
                    (59, false),
                ] {
                    self.key_event(code, down)?;
                }
                Ok(())
            }
            WindowOp::ShowDesktop => Err(Error::Unsupported(
                "showing the desktop is not supported on macOS".into(),
            )),
            WindowOp::Focus => Ok(()),
            WindowOp::Minimize | WindowOp::Maximize | WindowOp::Restore | WindowOp::Close => {
                with_front_app(|app| {
                    let win = focused_window(app)?;
                    let r = match op {
                        WindowOp::Close => press_window_button(win, "AXCloseButton"),
                        WindowOp::Maximize | WindowOp::Restore => {
                            press_window_button(win, "AXZoomButton")
                        }
                        _ => {
                            let attr = CFString::from_static_str("AXMinimized");
                            let yes = CFBoolean::new(true);
                            let err = unsafe {
                                AXUIElementSetAttributeValue(
                                    win,
                                    &*attr,
                                    yes as *const CFBoolean as *const core::ffi::c_void,
                                )
                            };
                            if err == 0 {
                                Ok(())
                            } else {
                                Err(Error::platform("the application refused to minimize"))
                            }
                        }
                    };
                    unsafe { CFRelease(win) };
                    r
                })
            }
        }
    }

    fn launch_app(&self, name: &str) -> Result<()> {
        // `open -a` finds applications by name; the name is its own argument, never a shell word.
        let status = Command::new("/usr/bin/open")
            .args(["-a", name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| Error::platform(format!("open failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::platform(format!("no application named '{name}'")))
        }
    }
}

/// Used by `doctor`: how many applications `open -a` can find by name.
pub fn count_apps() -> usize {
    let mut n = 0;
    let mut dirs = vec![
        std::path::PathBuf::from("/Applications"),
        std::path::PathBuf::from("/System/Applications"),
    ];
    if let Some(h) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(h).join("Applications"));
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            n += rd
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "app"))
                .count();
        }
    }
    n
}

/// The window level of the pointer that the app draws for itself: above menus. No other window of
/// the app may use it, because windows on it do not count as something that can be clicked.
pub const POINTER_LAYER: isize = 102;

/// The desktop's bounding box in points, as `(x, y, width, height)` in Core Graphics' global
/// coordinates (origin at the top-left of the main display): where Veilrig's `(0, 0)` sits.
pub fn desktop_bounds() -> (i32, i32, u32, u32) {
    let d = MacPlatform::desktop();
    (d.x, d.y, d.width, d.height)
}

/// The monitors right now, for the overlay.
pub fn monitors_now() -> Vec<MonitorInfo> {
    MacPlatform::connect()
        .and_then(|p| p.monitors())
        .unwrap_or_default()
}
