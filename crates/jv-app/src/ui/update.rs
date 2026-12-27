//! The card about a newer version: under the large hologram, or next to the small one. It never
//! takes the keyboard, and it waits while a question is open.

use super::theme::*;
use super::widgets::*;
use super::{App, coloured, text};
use crate::contract::*;
use eframe::egui::{self, Color32, Rect, RichText, Shape, Stroke, Ui, Vec2, pos2, vec2};

/// Its width on the main screen.
pub(super) const WIDE: f32 = 420.0;
const PAD: f32 = 20.0;
/// The round picture, and the room after it.
const ICON: f32 = 40.0;
const AFTER_ICON: f32 = 14.0;

/// The title, the line under it, and the buttons.
fn words(v: &View) -> (String, String, &'static [&'static str]) {
    let version = text::clean(v.update.as_deref().unwrap_or_default(), 20);
    match &v.updating {
        Updating::Downloading(_) => (
            format!("Getting version {version}"),
            "Keep using me. I close and open again by myself.".into(),
            &[],
        ),
        Updating::Installing | Updating::Restart => (
            format!("Installing version {version}"),
            "I close and open again by myself.".into(),
            &[],
        ),
        Updating::Failed(why) => (
            "The update did not work".into(),
            text::clean(why, 240),
            &["Try again", "Later"],
        ),
        _ => (
            format!("Version {version} is ready"),
            "Your settings and my voice stay.".into(),
            &["Update now", "Later"],
        ),
    }
}

/// How big the card is when it is `wide`.
pub(super) fn size(ui: &Ui, v: &View, wide: f32) -> Vec2 {
    let (head, line, buttons) = words(v);
    let w = wide - 2.0 * PAD - ICON - AFTER_ICON;
    let text = text_size(ui, &head, font(19.0), w).y + 2.0 + text_size(ui, &line, font(SMALL), w).y;
    let low = if buttons.is_empty() { 10.0 } else { 44.0 };
    vec2(wide, (text.max(ICON) + 16.0 + low + 2.0 * PAD).ceil())
}

impl App {
    pub(super) fn update_card(&mut self, ui: &mut Ui, r: Rect) {
        let (head, about, buttons) = words(&self.view);
        let failed = matches!(self.view.updating, Updating::Failed(_));
        // It rises a little as it fades in: it comes from outside, not from the hologram.
        let seen = self.fades.first("update");
        let r = r.translate(vec2(0.0, 10.0 * (1.0 - seen)));
        let part = match self.view.updating {
            Updating::Downloading(p) => p,
            _ => 1.0,
        };
        let mut hit = None;
        at(ui, r, "update-card", |ui| {
            ui.multiply_opacity(seen);
            surface(
                ui,
                r,
                if failed {
                    WARN.gamma_multiply(0.7)
                } else {
                    line()
                },
            );
            let mid = pos2(r.min.x + PAD + ICON / 2.0, r.min.y + PAD + ICON / 2.0);
            picture(ui, mid, if failed { WARN } else { ACCENT });
            let words = Rect::from_min_max(
                pos2(mid.x + ICON / 2.0 + AFTER_ICON, r.min.y + PAD),
                r.max - Vec2::splat(PAD),
            );
            at(ui, words, "update-words", |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let l = ui.label(RichText::new(&head).size(19.0).color(WHITE));
                ui.ctx()
                    .accesskit_node_builder(l.id, |n| n.set_live(egui::accesskit::Live::Polite));
                ui.label(coloured(&about, SMALL, SOFT));
            });
            if buttons.is_empty() {
                let bar = Rect::from_min_max(
                    pos2(r.min.x + PAD, r.max.y - PAD - 10.0),
                    r.max - Vec2::splat(PAD),
                );
                at(ui, bar, "update-bar", |ui| progress(ui, part, "Update"));
            } else {
                let row = Rect::from_min_max(
                    pos2(words.min.x, r.max.y - PAD - 44.0),
                    r.max - Vec2::splat(PAD),
                );
                at(ui, row, "update-buttons", |ui| {
                    ui.horizontal(|ui| {
                        for (i, b) in buttons.iter().enumerate() {
                            let look = if i == 0 { Look::Main } else { Look::Ghost };
                            if button(ui, b, look).clicked() {
                                hit = Some(i);
                            }
                        }
                    });
                });
            }
        });
        match hit {
            Some(0) => self.act(Action::InstallUpdate),
            Some(_) => self.act(Action::LaterUpdate),
            None => {}
        }
    }
}

/// A ring like the hologram's dial, with an arrow that comes down into it.
fn picture(ui: &Ui, c: egui::Pos2, ink: Color32) {
    let p = ui.painter();
    p.circle_filled(c, ICON / 2.0, ink.gamma_multiply(0.12));
    let s = Stroke::new(1.6, ink);
    for from in [-0.95f32, 2.19] {
        let arc: Vec<_> = (0..=20)
            .map(|i| c + Vec2::angled(from + i as f32 / 20.0 * 1.9) * (ICON / 2.0 - 1.0))
            .collect();
        p.add(Shape::line(arc, s));
    }
    let s = Stroke::new(2.0, ink);
    p.line_segment([c - vec2(0.0, 8.0), c + vec2(0.0, 7.0)], s);
    let head = [vec2(-5.5, 1.5), vec2(0.0, 7.0), vec2(5.5, 1.5)].map(|v| c + v);
    p.add(Shape::line(head.to_vec(), s));
}
