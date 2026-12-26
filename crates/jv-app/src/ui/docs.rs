//! The full legal texts, inside the app.

use super::text::{Kind, Row, rows};
use super::theme::*;
use super::widgets::*;
use super::{App, padded};
use eframe::egui::{FontId, Label, Rect, RichText, ScrollArea, Sense, Ui, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doc {
    Terms,
    Privacy,
    Disclaimer,
    ThirdParty,
    Font,
}

impl Doc {
    pub fn title(self) -> &'static str {
        match self {
            Doc::Terms => "Terms of use",
            Doc::Privacy => "Privacy notice",
            Doc::Disclaimer => "Disclaimer",
            Doc::ThirdParty => "Open-source software used",
            Doc::Font => "Font licence (Saira)",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Doc::Terms => include_str!("../../../../legal/TERMS.md"),
            Doc::Privacy => include_str!("../../../../legal/PRIVACY.md"),
            Doc::Disclaimer => include_str!("../../../../legal/DISCLAIMER.md"),
            Doc::ThirdParty => include_str!("../../../../legal/THIRD_PARTY.md"),
            Doc::Font => include_str!("../../assets/fonts/OFL.txt"),
        }
    }
}

pub struct Reader {
    doc: Doc,
    /// The document broken into lines for this width.
    ready: Option<(f32, Vec<Row>)>,
}

impl Reader {
    pub fn new(doc: Doc) -> Self {
        Self { doc, ready: None }
    }
}

const ROW: f32 = 25.0;

fn row_font(kind: Kind) -> FontId {
    match kind {
        Kind::Title => FontId::new(18.0, semibold()),
        _ => font(BODY),
    }
}

impl App {
    /// Returns true to close it.
    pub(super) fn reader(&mut self, ui: &mut Ui, rect: Rect) -> bool {
        let Some(mut r) = self.doc.take() else {
            return true;
        };
        let inner = padded(rect);
        let mut bar = inner;
        bar.set_height(44.0);
        let back = self.back_bar(ui, bar, r.doc.title());
        let mut body = inner;
        body.min.y = bar.max.y + 16.0;
        at(ui, body, "reader", |ui| {
            card(ui, |ui| {
                let width = (ui.available_width() - 40.0).min(860.0).round();
                if r.ready.as_ref().is_none_or(|(w, _)| *w != width) {
                    let lines = ui.fonts_mut(|f| {
                        rows(r.doc.text(), width, |k, c| f.glyph_width(&row_font(k), c))
                    });
                    r.ready = Some((width, lines));
                }
                let lines = &r.ready.as_ref().unwrap().1;
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.style_mut().interaction.selectable_labels = true;
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(body.height() - 32.0)
                    .show_rows(ui, ROW, lines.len(), |ui, range| {
                        for l in &lines[range] {
                            reader_row(ui, l);
                        }
                    });
            });
        });
        self.doc = Some(r);
        back
    }
}

fn reader_row(ui: &mut Ui, l: &Row) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let head = l.kind == Kind::Title;
    let r = if head {
        r
    } else {
        r.with_min_x(r.min.x + 14.0)
    };
    if l.kind == Kind::Bullet {
        let dot = r.left_center() - vec2(10.0, -1.0);
        ui.painter().circle_filled(dot, 2.5, ACCENT);
    }
    let c = if head { WHITE } else { TEXT };
    let words = RichText::new(&l.text).font(row_font(l.kind)).color(c);
    let salt = ui.next_auto_id();
    at(ui, r, salt, |ui| ui.add(Label::new(words).extend()));
}
