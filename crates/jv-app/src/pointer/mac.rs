//! macOS: a borderless panel. AppKit may only be used on the main thread, so the pointer's thread
//! leaves the newest picture here and asks the main thread to put it on the screen. If the main
//! thread is busy, older pictures are skipped.

use super::draw::{HOT, Picture, SIDE};
use super::motion::{corner, from_below};
use dispatch2::DispatchQueue;
use eframe::egui::Pos2;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSImage, NSImageView,
    NSPanel, NSScreen, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use veilrig_platform::macos::{POINTER_LAYER, desktop_bounds};

enum Next {
    /// The top left corner, measured downwards from the top left of the main screen.
    Show(Pos2, Arc<Picture>),
    Hide,
}

#[derive(Default)]
pub struct Mac {
    next: Arc<Mutex<Option<Next>>>,
}

impl Mac {
    fn put(&self, new: Next) {
        let before = self.next.lock().unwrap().replace(new);
        if before.is_some() {
            return; // the main thread has been asked already
        }
        let next = self.next.clone();
        DispatchQueue::main().exec_async(move || {
            let newest = next.lock().unwrap().take();
            if let (Some(n), Some(mtm)) = (newest, MainThreadMarker::new()) {
                apply(n, mtm);
            }
        });
    }
}

impl super::Glass for Mac {
    /// Places are in points on macOS. The picture is made for Retina screens; others make it
    /// smaller.
    fn scale(&self, _: Pos2) -> f32 {
        2.0
    }

    fn show(&mut self, at: Pos2, picture: &Arc<Picture>) {
        let (x, y, ..) = desktop_bounds();
        self.put(Next::Show(corner(at, (x, y), HOT), picture.clone()));
    }

    fn hide(&mut self) {
        self.put(Next::Hide);
    }
}

struct Panel {
    panel: Retained<NSPanel>,
    view: Retained<NSImageView>,
    picture: Option<Arc<Picture>>,
    shown: bool,
}

thread_local! {
    /// Only used on the main thread.
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

fn apply(next: Next, mtm: MainThreadMarker) {
    PANEL.with_borrow_mut(|slot| match next {
        Next::Hide => {
            if let Some(p) = slot {
                p.panel.orderOut(None);
                p.shown = false;
            }
        }
        Next::Show(corner, picture) => {
            let p = slot.get_or_insert_with(|| Panel::new(mtm));
            if !p.picture.as_ref().is_some_and(|q| Arc::ptr_eq(q, &picture)) {
                p.view.setImage(image(&picture).as_deref());
                p.picture = Some(picture);
            }
            let main = NSScreen::screens(mtm)
                .firstObject()
                .map_or(0.0, |s| s.frame().size.height);
            p.panel.setFrameOrigin(NSPoint::new(
                corner.x as f64,
                from_below(corner.y, SIDE, main),
            ));
            if !p.shown {
                p.panel.orderFrontRegardless();
                p.shown = true;
            }
        }
    });
}

impl Panel {
    fn new(mtm: MainThreadMarker) -> Self {
        let size = NSSize::new(SIDE as f64, SIDE as f64);
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), size);
        // A panel that does not activate its app can lie over the full-screen window of another.
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: we keep the panel ourselves, so closing it must not release it once more.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        panel.setHidesOnDeactivate(false);
        panel.setCanHide(false);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setSharingType(NSWindowSharingType::None);
        // The executor knows by this level that it is not something that could be clicked.
        panel.setLevel(POINTER_LAYER);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect);
        panel.setContentView(Some(&view));
        Self {
            panel,
            view,
            picture: None,
            shown: false,
        }
    }
}

fn image(p: &Picture) -> Option<Retained<NSImage>> {
    let side = p.side as isize;
    // SAFETY: no planes are given, so the representation allocates its own memory for the size
    // and format described: 8 bits each of red, green, blue and premultiplied alpha.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            side,
            side,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            side * 4,
            32,
        )
    }?;
    let data = rep.bitmapData();
    if data.is_null() || p.rgba.len() != (side * side * 4) as usize {
        return None;
    }
    // SAFETY: that memory is `side` rows of `side * 4` bytes, which is the length checked above.
    unsafe { std::ptr::copy_nonoverlapping(p.rgba.as_ptr(), data, p.rgba.len()) };
    let size = NSSize::new(SIDE as f64, SIDE as f64);
    let img = NSImage::initWithSize(NSImage::alloc(), size);
    rep.setSize(size);
    img.addRepresentation(&rep);
    Some(img)
}
