//! The one window and its two sizes.
//!
//! One window that changes is used, and not a second one for the small hologram, because eframe
//! stops drawing the first ("root") window's children while the root is hidden, and because a
//! new window takes the keyboard when it appears. Position and size are set in one system call
//! (`os::set_frame`), and only here.

use super::geom::{self, Screen};
use super::{App, os, setup};
use crate::contract::Action;
use eframe::egui::{
    self, CursorIcon, Pos2, Rect, ResizeDirection, Sense, Ui, Vec2, ViewportCommand,
};
use winit::dpi::LogicalSize;
use winit::window::{Window, WindowLevel};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    #[default]
    Large,
    Small,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Drag {
    /// The mouse went down on the hologram and moved.
    Begin,
    Moving {
        grab: Pos2,
        orb: Rect,
    },
    Drop,
}

#[derive(Default)]
pub struct Shell {
    want: Size,
    /// The size that the system window has now.
    applied: Option<Size>,
    /// Blur behind the window works, so the background may be see-through.
    pub glass: bool,
    /// The right-click menu of the small hologram is open.
    pub(super) menu: bool,
    /// Size in points of what is next to the small hologram.
    pub(super) panel: Option<Vec2>,
    /// Where things are inside the small window, in points.
    pub(super) small: Option<geom::Small>,
    pub(super) drag: Option<Drag>,
    /// The hologram on the desktop, once it is known.
    orb: Option<Rect>,
    large: Option<Rect>,
    placed: Option<Rect>,
    hidden_from_captures: Option<bool>,
    other_app: Option<os::App>,
    checked: f64,
    /// Since when the large window has the keyboard.
    focused: Option<f64>,
    fill: bool,
}

impl Shell {
    pub fn go(&mut self, s: Size) {
        if self.want != s {
            self.want = s;
            self.menu = false;
            self.drag = None;
            self.focused = None;
        }
    }

    pub fn size(&self) -> Size {
        self.want
    }

    /// Lets the person move the large window by an empty part of it. The keyboard skips it.
    pub(super) fn drag_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let r = ui.interact(rect, ui.scope_id().with("move"), Sense::CLICK | Sense::DRAG);
        if r.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            self.fill = true;
        }
    }
}

impl App {
    /// Make the system window match what is wanted.
    pub(super) fn move_window(&mut self, ctx: &egui::Context, w: &Window) {
        let screens = os::screens(w);
        let Some(home) = home(w, &screens) else {
            return;
        };
        let now = ctx.input(|i| i.time);
        if now - self.window.checked > 0.5 {
            self.window.checked = now;
            if let Some(a) = os::other_app() {
                self.window.other_app = Some(a);
            }
            if self.window.applied == Some(Size::Small) {
                os::keep_small(w);
            }
        }
        if self.window.applied != Some(self.window.want) {
            self.switch(ctx, w, &screens, home);
        }
        // The assistant looks at the screen: it must not see itself there.
        let hide = self.window.want == Size::Small || self.view.running;
        if self.window.hidden_from_captures != Some(hide) {
            w.set_content_protected(hide);
            self.window.hidden_from_captures = Some(hide);
        }
        match self.window.want {
            Size::Small => self.place_small(ctx, w, &screens, home),
            Size::Large => self.watch_large(ctx, w, home, now),
        }
    }

    fn switch(&mut self, ctx: &egui::Context, w: &Window, screens: &[Screen], home: Screen) {
        let first = self.window.applied.is_none();
        self.window.applied = Some(self.window.want);
        self.window.placed = None;
        match self.window.want {
            Size::Small => {
                if !first {
                    self.window.large = os::frame(w);
                }
                self.window.glass = os::set_glass(w, false);
                w.set_min_inner_size(None::<LogicalSize<f32>>);
                w.set_resizable(false);
                w.set_window_level(WindowLevel::AlwaysOnTop);
                os::set_small(w, true);
                self.window.orb = None;
                // The keyboard goes back to the app that is being worked on, unless the person
                // already chose one by clicking it.
                if w.has_focus()
                    && let Some(a) = self.window.other_app
                {
                    os::give_back(a);
                }
            }
            Size::Large => {
                os::set_small(w, false);
                w.set_window_level(WindowLevel::Normal);
                w.set_resizable(true);
                let r = geom::large(self.window.large, screens, home);
                os::set_frame(w, r);
                let min = geom::min_large().min(home.work.size() / home.scale);
                w.set_min_inner_size(Some(LogicalSize::new(min.x, min.y)));
                self.window.glass = os::set_glass(w, true);
                self.window.small = None;
                if !first {
                    w.focus_window();
                }
            }
        }
        ctx.request_repaint();
    }

    fn place_small(&mut self, ctx: &egui::Context, w: &Window, screens: &[Screen], home: Screen) {
        let saved = self.view.settings.small_pos;
        let mut orb = match self.window.orb {
            // follow the Dock, taskbar and monitors as they change
            Some(o) => {
                let s = geom::screen_at(screens, o.center()).unwrap_or(home);
                geom::orb(Some((o.min.x, o.min.y)), &[s], s)
            }
            None => geom::orb(saved, screens, home),
        };
        let cursor = os::cursor(w).or_else(|| {
            let p = ctx.input(|i| i.pointer.latest_pos())?;
            Some(os::frame(w)?.min + p.to_vec2() * w.scale_factor() as f32)
        });
        let held = ctx.input(|i| i.pointer.any_down());
        if matches!(self.window.drag, Some(Drag::Moving { .. })) && !held {
            self.window.drag = Some(Drag::Drop);
        }
        match (self.window.drag, cursor) {
            (Some(Drag::Begin), Some(grab)) => {
                self.window.menu = false;
                self.window.drag = Some(Drag::Moving { grab, orb });
                ctx.request_repaint();
            }
            (Some(Drag::Moving { grab, orb: from }), Some(at)) => {
                orb = from.translate(at - grab);
                ctx.request_repaint();
            }
            (Some(Drag::Drop), _) => {
                self.window.drag = None;
                let mut s = self.view.settings.clone();
                s.small_pos = Some((orb.min.x, orb.min.y));
                self.act(Action::Save(s));
            }
            // the place of the mouse is not known for a moment (Linux only)
            (Some(_), None) | (None, _) => {}
        }
        self.window.orb = Some(orb);
        let screen = geom::screen_at(screens, orb.center()).unwrap_or(home);
        let small = geom::small(orb, self.window.panel, screen);
        self.window.small = Some(small);
        let moved = |p: Rect| {
            (p.min - small.window.min).length() > 0.5 || (p.max - small.window.max).length() > 0.5
        };
        if self.window.placed.is_none_or(moved) {
            os::set_frame(w, small.window);
            self.window.placed = Some(small.window);
            ctx.request_repaint();
        }
    }

    fn watch_large(&mut self, ctx: &egui::Context, w: &Window, home: Screen, now: f64) {
        if std::mem::take(&mut self.window.fill) {
            let full = os::frame(w).is_some_and(|f| f.area() > home.work.area() * 0.97);
            let r = if full {
                geom::large(None, &[home], home)
            } else {
                home.work
            };
            os::set_frame(w, r);
        }
        // A click outside makes it small, but only on the main screen: signing in and giving
        // permissions happen in other windows, and this one has to still be there after them.
        let main = self.page == super::Page::Main
            && self.doc.is_none()
            && self.dialog.is_none()
            && !setup::needed(&self.view);
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        match (focused, self.window.focused) {
            (true, None) => self.window.focused = Some(now),
            (false, Some(since)) => {
                self.window.focused = None;
                if main && now - since > 0.4 {
                    self.window.go(Size::Small);
                    ctx.request_repaint();
                }
            }
            _ => {}
        }
    }
}

/// The screen the window is on.
fn home(w: &Window, screens: &[Screen]) -> Option<Screen> {
    let mid = os::frame(w).map_or(Pos2::ZERO, |f| f.center());
    geom::screen_at(screens, mid)
}

/// How far in from the window's edge a press starts a resize.
const EDGE: f32 = 6.0;

fn edge_at(r: Rect, p: Pos2) -> Option<ResizeDirection> {
    if !r.contains(p) {
        return None;
    }
    let (l, rt) = (p.x - r.left() < EDGE, r.right() - p.x < EDGE);
    let (t, b) = (p.y - r.top() < EDGE, r.bottom() - p.y < EDGE);
    Some(match (l, rt, t, b) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::West,
        (_, true, ..) => ResizeDirection::East,
        (_, _, true, _) => ResizeDirection::North,
        (_, _, _, true) => ResizeDirection::South,
        _ => return None,
    })
}

/// A window without a system frame has no edges to pull, so these are ours.
pub(super) fn resize_edges(ctx: &egui::Context, rect: Rect) {
    let Some(d) = ctx
        .input(|i| i.pointer.hover_pos())
        .and_then(|p| edge_at(rect, p))
    else {
        return;
    };
    ctx.set_cursor_icon(match d {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        ResizeDirection::SouthEast | ResizeDirection::NorthWest => CursorIcon::ResizeNwSe,
    });
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn only_the_edges_resize() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0));
        assert_eq!(edge_at(r, pos2(500.0, 1.0)), Some(ResizeDirection::North));
        assert_eq!(
            edge_at(r, pos2(998.0, 698.0)),
            Some(ResizeDirection::SouthEast)
        );
        assert_eq!(edge_at(r, pos2(500.0, 350.0)), None);
        assert_eq!(edge_at(r, pos2(-3.0, 350.0)), None);
    }
}
