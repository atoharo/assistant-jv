//! Windows: a layered window. It exists only while the pointer is shown, so a hidden pointer has
//! no window that would have to answer the system.

use super::draw::{HOT, Picture};
use super::motion::corner;
use eframe::egui::Pos2;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use veilrig_platform::win32::virtual_screen;
use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, SelectObject,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    SW_SHOWNOACTIVATE, SetWindowDisplayAffinity, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Default)]
pub struct Win {
    window: Option<HWND>,
    in_pictures: bool,
}

impl super::Glass for Win {
    fn scale(&self, at: Pos2) -> f32 {
        let (x, y, ..) = virtual_screen();
        let p = POINT {
            x: at.x as i32 + x,
            y: at.y as i32 + y,
        };
        let (mut dx, mut dy) = (96, 96);
        // SAFETY: with "nearest" there is always a monitor, and both numbers are ours.
        unsafe {
            let m = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
            GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        }
        dx as f32 / 96.0
    }

    fn show(&mut self, at: Pos2, picture: &Arc<Picture>) {
        let new = self.window.is_none();
        let Some(h) = self.window.or_else(create) else {
            return;
        };
        self.window = Some(h);
        let (x, y, ..) = virtual_screen();
        let scale = picture.side as f32 / super::draw::SIDE;
        paint(h, corner(at, (x, y), HOT * scale), picture);
        // SAFETY: `h` is our live window, made by this thread.
        unsafe {
            if new {
                // Windows 10 before 2004 does not know this; then it is hidden for each picture.
                self.in_pictures = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) == 0;
                ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            let mut m = MSG::default();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
        }
    }

    fn hide(&mut self) {
        if let Some(h) = self.window.take() {
            // SAFETY: made by this thread and not destroyed before. The flush waits until the
            // screen has been put together without it.
            unsafe {
                DestroyWindow(h);
                DwmFlush();
            }
        }
    }

    fn in_pictures(&self) -> bool {
        self.in_pictures
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        super::Glass::hide(self);
    }
}

fn create() -> Option<HWND> {
    // The system's own class for windows that only show something.
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // Clicks go through (layered and transparent), it never becomes the active window, and it is
    // neither in the taskbar nor in Alt+Tab (tool window).
    let ex =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    // SAFETY: the class name ends with a zero and outlives the call; everything else may be null.
    let h = unsafe {
        CreateWindowExW(
            ex,
            class.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    (!h.is_null()).then_some(h)
}

/// Give the window its picture, size and place in one step.
fn paint(h: HWND, corner: Pos2, p: &Picture) {
    let side = p.side as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side, // rows from the top
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `bits` is the memory of a bitmap of side * side pixels of four bytes, and only as
    // many are written. Each object made here is released here, the bitmap after it was taken out
    // of the device context. All structs live across the calls.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !bitmap.is_null() && !bits.is_null() {
            let to = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (side * side * 4) as usize);
            for (to, c) in to
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(p.rgba.as_chunks::<4>().0)
            {
                *to = [c[2], c[1], c[0], c[3]];
            }
            let old = SelectObject(dc, bitmap);
            let at = POINT {
                x: corner.x as i32,
                y: corner.y as i32,
            };
            let size = SIZE { cx: side, cy: side };
            let from = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(h, null_mut(), &at, &size, dc, &from, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Glass;
    use super::super::{draw, motion::Art};
    use super::*;
    use eframe::egui::pos2;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowDisplayAffinity, GetWindowRect, WindowFromPoint,
    };

    #[test]
    fn a_real_window_that_takes_no_clicks_and_no_keyboard() {
        let mut w = Win::default();
        let at = pos2(200.0, 150.0);
        let scale = w.scale(at);
        assert!((1.0..=5.0).contains(&scale));
        let art = Art {
            alpha: 1.0,
            ..Default::default()
        };
        w.show(at, &Arc::new(draw::draw(&art, scale)));
        let h = w.window.expect("a window");
        let (x, y, ..) = virtual_screen();
        let mut r = RECT::default();
        let mut hidden = 0;
        // SAFETY: `h` is alive, and the results are ours to write to.
        unsafe {
            GetWindowRect(h, &mut r);
            GetWindowDisplayAffinity(h, &mut hidden);
            let tip = POINT {
                x: 200 + x + 4,
                y: 150 + y + 6,
            };
            assert_ne!(WindowFromPoint(tip), h, "clicks go through");
            assert_ne!(GetForegroundWindow(), h);
        }
        let want = corner(at, (x, y), HOT * scale);
        assert_eq!((r.left, r.top), (want.x as i32, want.y as i32));
        assert_eq!(r.right - r.left, (draw::SIDE * scale).round() as i32);
        assert_eq!(w.in_pictures(), hidden != WDA_EXCLUDEFROMCAPTURE);
        w.hide();
        assert!(w.window.is_none());
    }
}
