//! The small hologram that floats over other apps. No text: he says what he is doing. The
//! exceptions are the right-click menu, a question that needs a yes or a no, and an update.

use super::theme::*;
use super::widgets::*;
use super::window::{Drag, Size};
use super::{App, Page, geom, name_of, settings::Section, status_word, text, update};
use crate::contract::{Action, Question, Updating};
use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, Frame, Layout, Margin, Mesh, Painter, Rect,
    RichText, ScrollArea, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};

const MENU_W: f32 = 230.0;
const MENU_ROW: f32 = 38.0;
const ASK_W: f32 = 320.0;
const UPDATE_W: f32 = 320.0;
const PAD: f32 = 16.0;

/// The dark glass coin that keeps the light visible over a white page.
fn disc(p: &Painter, r: Rect) {
    let c = r.center();
    let mut m = Mesh::default();
    const N: u32 = 64;
    const STOPS: [(f32, f32); 3] = [(0.6, 0.93), (0.93, 0.86), (1.0, 0.0)];
    let ink = |a: f32| rgba(2, 18, 34, a);
    m.colored_vertex(c, ink(0.95));
    for (at, a) in STOPS {
        for i in 0..N {
            let v = Vec2::angled(i as f32 / N as f32 * std::f32::consts::TAU);
            m.colored_vertex(c + v * r.width() / 2.0 * at, ink(a));
        }
    }
    for i in 0..N {
        let j = (i + 1) % N;
        m.add_triangle(0, 1 + i, 1 + j);
        for k in 0..STOPS.len() as u32 - 1 {
            let (a, b) = (1 + k * N, 1 + (k + 1) * N);
            m.add_triangle(a + i, b + i, b + j);
            m.add_triangle(a + i, b + j, a + j);
        }
    }
    p.add(Shape::mesh(m));
}

impl App {
    pub(super) fn small_window(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let question = self.view.question.clone();
        // Not over the apps that are being used right now.
        let update = self.view.update_due
            && question.is_none()
            && (!self.view.running || self.view.updating != Updating::No);
        let ask_h = question.as_ref().map(|q| ask_height(ui, q));
        let panel = match ask_h {
            Some(h) => Some(vec2(ASK_W, h)),
            None if self.window.menu => Some(vec2(MENU_W, MENU_ROW * 5.0 + 16.0)),
            None if update => Some(update::size(ui, &self.view, UPDATE_W)),
            None => None,
        };
        if self.window.panel != panel {
            self.window.panel = panel;
            ui.ctx().request_repaint();
        }
        // Before the system window exists (and in tests) the hologram is at the bottom right.
        let place = self.window.small.unwrap_or(geom::Small {
            window: full,
            orb: Rect::from_min_size(full.max - Vec2::splat(geom::ORB), Vec2::splat(geom::ORB)),
            panel: panel.map(|s| {
                let max = pos2(full.max.x - geom::ORB - 8.0, full.max.y);
                Rect::from_min_size(max - s, s)
            }),
        });

        self.small_orb(ui, place.orb);
        if let Some(r) = place.panel {
            match question {
                Some(q) => self.small_question(ui, r, &q),
                None if self.window.menu => self.small_menu(ui, r),
                None if update => self.update_card(ui, r),
                None => {}
            }
        }
        if self.window.menu {
            self.close_menu(ui, full);
        }
    }

    fn small_orb(&mut self, ui: &mut Ui, r: Rect) {
        disc(ui.painter(), r);
        let now = ui.input(|i| i.time);
        self.orb.paint(
            ui.painter(),
            r,
            None,
            self.view.mode,
            self.view.level,
            now,
            self.still,
        );
        let resp = ui.interact(r, ui.scope_id().with("orb"), Sense::click_and_drag());
        let name = format!(
            "{}: {}. Click to open.",
            name_of(&self.view.settings),
            status_word(&self.view)
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &name));
        if resp.has_focus() && ui.input(|i| i.pointer.time_since_last_movement() > 1.0) {
            ui.painter()
                .circle_stroke(r.center(), r.width() / 2.0 - 2.0, Stroke::new(1.5, WHITE));
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.window.drag = Some(Drag::Begin);
        }
        if resp.drag_stopped() && self.window.drag.is_some() {
            self.window.drag = Some(Drag::Drop);
            ui.ctx().request_repaint();
        }
        if resp.clicked() {
            self.window.go(Size::Large);
            ui.ctx().request_repaint();
        }
        if resp.secondary_clicked() {
            self.window.menu = !self.window.menu;
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    fn surface(ui: &mut Ui, r: Rect, pad: Margin, add: impl FnOnce(&mut Ui)) {
        at(ui, r, "panel", |ui| {
            Frame::new()
                .fill(DEEP)
                .stroke(Stroke::new(1.0, line()))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(pad)
                .show(ui, |ui| {
                    ui.set_min_size(r.size() - pad.sum() - Vec2::splat(2.0));
                    add(ui)
                });
        });
    }

    fn small_menu(&mut self, ui: &mut Ui, r: Rect) {
        let muted = self.view.muted;
        let mute = if muted {
            "Unmute microphone"
        } else {
            "Mute microphone"
        };
        let mut hit = None;
        Self::surface(ui, r, Margin::same(8), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().button_padding.y = 0.0;
            for (i, t) in ["Open", mute, "Stop", "Options", "Quit"]
                .into_iter()
                .enumerate()
            {
                let b = Button::new(RichText::new(t).color(TEXT))
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(9))
                    .right_text("")
                    .min_size(vec2(ui.available_width(), MENU_ROW));
                let under = ui.cursor();
                let row = Rect::from_min_size(under.min, vec2(ui.available_width(), MENU_ROW));
                if ui.rect_contains_pointer(row) {
                    ui.painter().rect_filled(row, 9.0, rgba(95, 224, 255, 0.18));
                }
                let b = ui.add(b);
                b.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::MenuItem, true, t)
                });
                focus_ring(ui, &b, 9);
                if b.clicked() {
                    hit = Some(i);
                }
            }
        });
        let Some(i) = hit else { return };
        self.window.menu = false;
        match i {
            0 => self.window.go(Size::Large),
            1 => self.act(Action::Mute(!muted)),
            2 => self.act(Action::Stop),
            3 => {
                self.page = Page::Settings(Section::Now);
                self.window.go(Size::Large);
            }
            _ => self.quit(ui.ctx()),
        }
        ui.ctx().request_repaint();
    }

    /// The window never takes the keyboard, so a click elsewhere is not seen here: the menu
    /// also closes when the mouse has been away for a moment.
    fn close_menu(&mut self, ui: &mut Ui, full: Rect) {
        let id = egui::Id::unique("menu-left");
        let now = ui.input(|i| i.time);
        let inside = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| full.contains(p));
        let since = ui.data(|d| d.get_temp::<f64>(id));
        let away = match (inside, since) {
            (true, _) => {
                ui.data_mut(|d| d.remove::<f64>(id));
                0.0
            }
            (false, None) => {
                ui.data_mut(|d| d.insert_temp(id, now));
                0.0
            }
            (false, Some(t)) => now - t,
        };
        if away > 1.5 || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.window.menu = false;
            ui.data_mut(|d| d.remove::<f64>(id));
        }
    }

    fn small_question(&mut self, ui: &mut Ui, r: Rect, q: &Question) {
        let mut answer = None;
        Self::surface(ui, r, Margin::same(PAD as i8), |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            let h = ui.available_height() - 44.0 - 12.0;
            ScrollArea::vertical()
                .max_height(h)
                .min_scrolled_height(h)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let l = ui.label(RichText::new(text::clean(&q.text, 1200)).color(WHITE));
                    ui.ctx().accesskit_node_builder(l.id, |n| {
                        n.set_live(egui::accesskit::Live::Assertive);
                    });
                });
            ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                if button(ui, &yes_text(ui, q), Look::Main).clicked() {
                    answer = Some(true);
                }
                if button(ui, "No", Look::Ghost).clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(a) = answer {
            self.act(Action::Answer(a));
        }
    }
}

/// The yes button's words, if they fit next to "No".
fn yes_text(ui: &Ui, q: &Question) -> String {
    let y = text::clean(&q.yes, 40);
    let room = ASK_W - 2.0 * PAD - 10.0 - button_width(ui, "No", Look::Ghost);
    if y.is_empty() || button_width(ui, &y, Look::Main) > room {
        "Yes".into()
    } else {
        y
    }
}

fn ask_height(ui: &Ui, q: &Question) -> f32 {
    let t = text::clean(&q.text, 1200);
    let h = text_size(ui, &t, font(BODY), ASK_W - 2.0 * PAD).y;
    (h.min(230.0) + 2.0 * PAD + 12.0 + 44.0 + 2.0).ceil()
}
