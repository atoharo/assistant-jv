//! The few controls everything is built from. All of them are egui's own widgets underneath, so
//! the keyboard and screen readers work.

use super::theme::*;
use eframe::egui::{
    self, Align, Button, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, vec2,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    /// The one thing to do here.
    Main,
    Ghost,
    /// Deletes something.
    Danger,
    /// Text only.
    Link,
}

/// Room inside a button at the left and right.
fn side_pad(look: Look) -> f32 {
    match look {
        Look::Main => 26.0,
        Look::Link => 6.0,
        _ => 18.0,
    }
}

pub fn button_width(ui: &Ui, text: &str, look: Look) -> f32 {
    text_size(ui, text, button_font(look), f32::INFINITY).x + 2.0 * side_pad(look)
}

fn button_font(look: Look) -> FontId {
    match look {
        Look::Main => FontId::new(BODY, semibold()),
        _ => font(BODY),
    }
}

/// A button. `label` is what a screen reader says when `text` alone is not clear.
pub fn button_as(ui: &mut Ui, text: &str, label: Option<&str>, look: Look, on: bool) -> Response {
    let r = ui
        .scope(|ui| {
            let s = ui.style_mut();
            s.spacing.button_padding = vec2(side_pad(look), 8.0);
            if look == Look::Link {
                s.spacing.button_padding.y = 2.0;
                s.spacing.interact_size.y = 30.0;
            }
            let w = &mut s.visuals.widgets;
            for (i, v) in [&mut w.inactive, &mut w.hovered, &mut w.active]
                .into_iter()
                .enumerate()
            {
                let hot = i > 0;
                let (fill, edge, text) = match look {
                    Look::Main => (if hot { WHITE } else { LIGHT }, WHITE, INK),
                    Look::Ghost => (
                        rgba(95, 224, 255, if hot { 0.2 } else { 0.08 }),
                        rgba(0x7f, 0xe6, 0xff, if hot { 0.9 } else { 0.55 }),
                        if hot { WHITE } else { TEXT },
                    ),
                    Look::Danger => (
                        rgba(255, 130, 110, if hot { 0.28 } else { 0.1 }),
                        rgba(0xff, 0xb3, 0xa8, 0.8),
                        if hot { WHITE } else { BAD },
                    ),
                    Look::Link => (
                        egui::Color32::TRANSPARENT,
                        egui::Color32::TRANSPARENT,
                        if hot { WHITE } else { ACCENT },
                    ),
                };
                v.weak_bg_fill = fill;
                v.bg_fill = fill;
                let wide = if matches!(look, Look::Main | Look::Link) {
                    0.0
                } else {
                    1.0
                };
                v.bg_stroke = Stroke::new(wide, edge);
                v.fg_stroke = Stroke::new(1.5, text);
                v.expansion = 0.0;
            }
            let mut t = RichText::new(text).font(button_font(look));
            if look == Look::Link {
                t = t.underline();
            }
            let high = if look == Look::Link { 30.0 } else { 44.0 };
            let b = Button::new(t)
                .corner_radius(CornerRadius::same(if look == Look::Link { 6 } else { 22 }))
                .min_size(vec2(0.0, high));
            ui.add_enabled(on, b)
        })
        .inner;
    if let Some(l) = label {
        r.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, on, l));
    }
    focus_ring(ui, &r, if look == Look::Link { 6 } else { 24 });
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn button(ui: &mut Ui, text: &str, look: Look) -> Response {
    button_as(ui, text, None, look, true)
}

/// Show which control the keyboard is on.
pub fn focus_ring(ui: &Ui, r: &Response, radius: u8) {
    if r.has_focus() {
        ui.painter().rect_stroke(
            r.rect.expand(3.0),
            CornerRadius::same(radius),
            Stroke::new(2.0, WHITE),
            StrokeKind::Outside,
        );
    }
}

/// Buttons side by side, together in the middle of the line. Returns the one that was pressed.
pub fn centred_buttons(ui: &mut Ui, items: &[(&str, Look)]) -> Option<usize> {
    let gap = 12.0;
    let widths: Vec<f32> = items.iter().map(|(t, l)| button_width(ui, t, *l)).collect();
    let total = widths.iter().sum::<f32>() + gap * (items.len().max(1) - 1) as f32;
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    let mut x = line.center().x - total / 2.0;
    let mut hit = None;
    for (i, (text, look)) in items.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, line.top()), vec2(widths[i] + 1.0, 44.0));
        if at(ui, r, i, |ui| button(ui, text, *look)).clicked() {
            hit = Some(i);
        }
        x += widths[i] + gap;
    }
    hit
}

/// Put something in `rect`, from its top left corner downwards.
pub fn at<R>(
    ui: &mut Ui,
    rect: Rect,
    id: impl egui::AsIdSalt,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let layout = Layout::top_down(Align::Min);
    let b = UiBuilder::new().max_rect(rect).layout(layout).id_salt(id);
    ui.scope_builder(b, add).inner
}

pub fn text_size(ui: &Ui, text: &str, font: FontId, width: f32) -> Vec2 {
    ui.painter()
        .layout(text.to_owned(), font, WHITE, width)
        .size()
}

pub fn small(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).size(SMALL).color(MUTED))
}

pub fn heading(ui: &mut Ui, text: &str) -> Response {
    let r = ui.label(RichText::new(text).size(28.0).family(light()).color(WHITE));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Heading, true, text));
    r
}

/// The title of a side panel or a group, with the bright line under it.
pub fn title(ui: &mut Ui, text: &str) {
    let r = ui.label(RichText::new(text).size(21.0).color(WHITE));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Heading, true, text));
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(line, 0.0, rgba(0x5f, 0xe0, 0xff, 0.9));
    ui.add_space(8.0);
}

/// A slightly darker surface for forms and long text on the glass.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(rgba(0, 14, 30, 0.45))
        .stroke(Stroke::new(1.0, rgba(0x7f, 0xe6, 0xff, 0.22)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The dark plate behind words that lie over the hologram's light.
pub fn surface(ui: &Ui, r: Rect, edge: egui::Color32) {
    let fill = rgba(2, 20, 38, 0.92);
    let line = Stroke::new(1.0, edge);
    ui.painter().rect(r, 20.0, fill, line, StrokeKind::Inside);
}

/// A setting: name and explanation on the left, its control on the right (or below, when
/// there is no room).
pub fn row<R>(ui: &mut Ui, name: &str, hint: &str, wide: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let full = ui.available_width();
    let text = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(name).color(WHITE));
        if !hint.is_empty() {
            small(ui, hint);
        }
    };
    let out = if full - wide < 210.0 {
        text(ui);
        add(ui)
    } else {
        let w = full - wide - 16.0;
        let mut h = text_size(ui, name, font(BODY), w).y;
        if !hint.is_empty() {
            h += 2.0 + text_size(ui, hint, font(SMALL), w).y;
        }
        split(ui, h, wide, text, add)
    };
    ui.add_space(10.0);
    out
}

/// Something `left_h` high on the left and a control up to `right_w` wide on the right, both in
/// the middle of the line.
pub fn split<R>(
    ui: &mut Ui,
    left_h: f32,
    right_w: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui) -> R,
) -> R {
    let size = vec2(ui.available_width(), left_h.max(44.0));
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let l = Rect::from_min_size(
        Pos2::new(r.min.x, r.center().y - left_h / 2.0),
        vec2(r.width() - right_w - 16.0, left_h),
    );
    let salt = ui.next_auto_id();
    at(ui, l, ("left", salt), left);
    let b = UiBuilder::new()
        .max_rect(Rect::from_min_max(
            Pos2::new(r.max.x - right_w, r.min.y),
            r.max,
        ))
        .layout(Layout::right_to_left(Align::Center))
        .id_salt(("right", salt));
    ui.scope_builder(b, right).inner
}

/// A one-line text field with a name for screen readers.
pub fn field(ui: &mut Ui, text: &mut String, name: &str, hint: &str, width: f32) -> Response {
    any_field(ui, text, name, hint, width, false)
}

/// Shows dots instead of what is typed.
pub fn secret_field(
    ui: &mut Ui,
    text: &mut String,
    name: &str,
    hint: &str,
    width: f32,
) -> Response {
    any_field(ui, text, name, hint, width, true)
}

fn any_field(
    ui: &mut Ui,
    text: &mut String,
    name: &str,
    hint: &str,
    width: f32,
    secret: bool,
) -> Response {
    let r = ui.add(
        TextEdit::singleline(text)
            .password(secret)
            .hint_text(RichText::new(hint).color(MUTED))
            .font(font(BODY))
            .text_color(WHITE)
            .margin(Margin::symmetric(14, 10))
            .char_limit(400)
            .desired_width(width),
    );
    name_it(&r, name);
    r
}

/// Give a control that has no text of its own a name.
pub fn name_it(r: &Response, name: &str) {
    r.ctx
        .accesskit_node_builder(r.id, |n| n.set_label(name.to_owned()));
}

/// A choice between a few words.
pub fn choice(ui: &mut Ui, now: &mut String, options: &[(&str, &str)]) {
    // left to right, also in a line that is filled from the right
    let wide: f32 = options
        .iter()
        .map(|(_, t)| text_size(ui, t, font(BODY), f32::INFINITY).x + 32.0 + 7.0)
        .sum();
    ui.allocate_ui_with_layout(
        vec2(wide, 36.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (value, text) in options {
                let on = now == value;
                let fill = rgba(95, 224, 255, if on { 0.32 } else { 0.06 });
                let t = RichText::new(*text).color(if on { WHITE } else { TEXT });
                let r = ui.add(
                    Button::new(t)
                        .fill(fill)
                        .corner_radius(CornerRadius::same(18))
                        .min_size(vec2(0.0, 36.0)),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::accesskit::Role::RadioButton, true, on, text)
                });
                focus_ring(ui, &r, 20);
                if r.clicked() {
                    *now = (*value).to_owned();
                }
            }
        },
    );
}

/// The round mark of a step: empty, half lit, ticked or crossed.
pub fn mark(ui: &Ui, mid: Pos2, state: crate::contract::StepState) {
    use crate::contract::StepState::*;
    let p = ui.painter();
    let (fill, edge) = match state {
        Waiting => (egui::Color32::TRANSPARENT, ACCENT),
        Now => (rgba(0x7f, 0xe6, 0xff, 0.4), ACCENT),
        Done => (ACCENT, ACCENT),
        Failed => (BAD, BAD),
    };
    p.circle(mid, 7.5, fill, Stroke::new(1.5, edge));
    let s = Stroke::new(2.0, INK);
    match state {
        Done => {
            let pts = [(-3.5, 0.2), (-1.1, 2.6), (3.5, -2.4)].map(|(x, y)| mid + vec2(x, y));
            p.add(Shape::line(pts.to_vec(), s));
        }
        Failed => {
            for d in [vec2(2.6, 2.6), vec2(2.6, -2.6)] {
                p.line_segment([mid - d, mid + d], s);
            }
        }
        _ => {}
    }
}

/// A thin progress bar with its number for screen readers.
pub fn progress(ui: &mut Ui, part: f32, name: &str) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 5.0, rgba(95, 224, 255, 0.15));
    let part = part.clamp(0.0, 1.0);
    let mut done = r;
    done.set_width((r.width() * part).max(10.0));
    p.rect_filled(done, 5.0, ACCENT);
    resp.widget_info(|| {
        let mut i = egui::WidgetInfo::labeled(egui::accesskit::Role::ProgressIndicator, true, name);
        i.value = Some((part * 100.0) as f64);
        i
    });
}
