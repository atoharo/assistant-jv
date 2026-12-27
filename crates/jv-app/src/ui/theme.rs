//! Colours, type and the glass background. The palette is the approved mock-up's.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Mesh,
    Painter, Pos2, Rect, Shape, Stroke, StrokeKind, TextStyle, Vec2, epaint,
};
use std::sync::Arc;

pub const WHITE: Color32 = Color32::WHITE;
pub const TEXT: Color32 = Color32::from_rgb(0xd9, 0xf7, 0xff);
pub const SOFT: Color32 = Color32::from_rgb(0xbd, 0xea, 0xf8);
/// Quiet text. A little lighter than the mock-up's #8fd3ea, to stay readable on glass.
pub const MUTED: Color32 = Color32::from_rgb(0xa6, 0xde, 0xf0);
pub const ACCENT: Color32 = Color32::from_rgb(0x7f, 0xe6, 0xff);
pub const LIGHT: Color32 = Color32::from_rgb(0xa8, 0xef, 0xff);
/// Text on a light button.
pub const INK: Color32 = Color32::from_rgb(0x02, 0x22, 0x3a);
pub const WARN: Color32 = Color32::from_rgb(0xff, 0xd6, 0x8a);
pub const BAD: Color32 = Color32::from_rgb(0xff, 0xcf, 0xc8);
/// Solid dark blue, behind menus and dialogs.
pub const DEEP: Color32 = Color32::from_rgb(0x03, 0x18, 0x2b);

/// Smallest text anywhere in the app.
pub const SMALL: f32 = 14.0;
pub const BODY: f32 = 16.0;

/// The mock-up's `rgba(...)`: straight alpha, 0.0 ..= 1.0.
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn line() -> Color32 {
    rgba(0x7f, 0xe6, 0xff, 0.45)
}

pub fn regular() -> FontFamily {
    FontFamily::Proportional
}

pub fn light() -> FontFamily {
    FontFamily::Name("light".into())
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, regular())
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (name, weight, family) in [
        ("saira", 400.0, regular()),
        ("saira-light", 300.0, light()),
        ("saira-semibold", 600.0, semibold()),
    ] {
        let data = FontData::from_static(include_bytes!("../../assets/fonts/Saira.ttf")).tweak(
            FontTweak {
                coords: epaint::text::VariationCoords::new([(b"wght", weight)]),
                ..Default::default()
            },
        );
        fonts.font_data.insert(name.into(), Arc::new(data));
        let mut list = vec![name.to_owned()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(family, list);
    }
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = DEEP;
    v.window_stroke = Stroke::new(1.0, line());
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = rgba(0, 10, 22, 0.75);
    v.text_edit_bg_color = Some(rgba(0, 10, 22, 0.75));
    v.override_text_color = None;
    v.weak_text_color = Some(MUTED);
    v.selection.bg_fill = rgba(0x2a, 0x9f, 0xd0, 0.55);
    v.selection.stroke = Stroke::new(1.5, WHITE);
    v.hyperlink_color = ACCENT;
    v.disabled_alpha = 0.6;
    let set = |w: &mut egui::style::WidgetVisuals, fill: f32, edge: f32, text: Color32| {
        w.corner_radius = CornerRadius::same(10);
        w.expansion = 0.0;
        w.bg_fill = rgba(95, 224, 255, fill);
        w.weak_bg_fill = rgba(95, 224, 255, fill);
        w.bg_stroke = Stroke::new(1.0, rgba(0x7f, 0xe6, 0xff, edge));
        w.fg_stroke = Stroke::new(1.5, text);
    };
    set(&mut v.widgets.noninteractive, 0.05, 0.25, TEXT);
    set(&mut v.widgets.inactive, 0.09, 0.5, TEXT);
    set(&mut v.widgets.hovered, 0.2, 0.8, WHITE);
    set(&mut v.widgets.active, 0.28, 1.0, WHITE);
    set(&mut v.widgets.open, 0.2, 0.8, WHITE);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(10.0, 8.0);
        s.spacing.button_padding = Vec2::new(16.0, 8.0);
        s.spacing.interact_size = Vec2::new(44.0, 36.0);
        s.spacing.icon_width = 22.0;
        s.spacing.icon_width_inner = 12.0;
        s.spacing.icon_spacing = 10.0;
        s.spacing.slider_width = 220.0;
        s.spacing.combo_width = 220.0;
        s.spacing.scroll.floating = true;
        s.spacing.scroll.bar_width = 8.0;
        s.interaction.selectable_labels = false;
        s.text_styles = [
            (TextStyle::Heading, font(26.0)),
            (TextStyle::Body, font(BODY)),
            (TextStyle::Button, font(BODY)),
            (TextStyle::Small, font(SMALL)),
            (TextStyle::Monospace, FontId::monospace(SMALL)),
        ]
        .into();
    });
}

/// The tint at distance `t` from the middle (0.0 centre, 1.0 edge).
///
/// With `glass` at 0.5 this is the mock-up: blurred desktop at brightness .72 under
/// `rgba(0,62,112,.70)` to `rgba(0,20,46,.76)`. A window cannot dim what is behind it, so the
/// dimming is folded into a stronger tint, which gives the same colours. The clear end stops
/// where quiet text is still readable over a white window.
pub fn tint(t: f32, glass: f32, see_through: bool) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    if !see_through {
        // The mock-up's solid ground: #07395c, #041d35 at 46 %, #020a14.
        let stops = [(7.0, 57.0, 92.0), (4.0, 29.0, 53.0), (2.0, 10.0, 20.0)];
        let (a, b, k) = if t < 0.46 {
            (stops[0], stops[1], t / 0.46)
        } else {
            (stops[1], stops[2], (t - 0.46) / 0.54)
        };
        let m = |a: f32, b: f32| (a + (b - a) * k).round() as u8;
        return Color32::from_rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2));
    }
    let g = glass.clamp(0.0, 1.0);
    let alpha = if g < 0.5 {
        let k = g * 2.0;
        0.97 + (mix(0.785, 0.825) - 0.97) * k
    } else {
        let k = g * 2.0 - 1.0;
        let mid = mix(0.785, 0.825);
        mid + (mix(0.785, 0.745) - mid) * k
    };
    rgba(0, mix(52.0, 18.0) as u8, mix(96.0, 43.0) as u8, alpha)
}

/// The window's background: one mesh, so the tint is even and its corners are round.
pub fn paint_glass(p: &Painter, rect: Rect, radius: f32, glass: f32, see_through: bool, t: f64) {
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let mid = rect.min + rect.size() * Vec2::new(0.5, 0.44);
    let reach = rect.size() * Vec2::new(0.6, 0.62);
    let colour = |q: Pos2| tint(((q - mid) / reach).length(), glass, see_through);
    let outline = outline(rect, radius);
    let n = outline.len() as u32;
    let rings = 14u32;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(mid, colour(mid));
    for k in 1..=rings {
        for q in &outline {
            let at = mid + (*q - mid) * (k as f32 / rings as f32);
            mesh.colored_vertex(at, colour(at));
        }
    }
    let at = |k: u32, j: u32| 1 + (k - 1) * n + j % n;
    for j in 0..n {
        mesh.add_triangle(0, at(1, j), at(1, j + 1));
        for k in 1..rings {
            mesh.add_triangle(at(k, j), at(k + 1, j), at(k + 1, j + 1));
            mesh.add_triangle(at(k, j), at(k + 1, j + 1), at(k, j + 1));
        }
    }
    p.add(Shape::mesh(mesh));

    // Faint scan lines, drifting slowly.
    let px = 1.0 / p.pixels_per_point();
    let mut lines = Mesh::default();
    let mut y = rect.top() + (t * 8.0).rem_euclid(4.0) as f32;
    while y < rect.bottom() - 1.0 {
        let edge = (rect.bottom() - y).min(y - rect.top());
        let inset = if edge < radius {
            radius - (radius * radius - (radius - edge).powi(2)).max(0.0).sqrt()
        } else {
            0.0
        };
        let top = (y / px).round() * px;
        lines.add_colored_rect(
            Rect::from_min_max(
                Pos2::new(rect.left() + inset, top),
                Pos2::new(rect.right() - inset, top + 1.0),
            ),
            rgba(0x7f, 0xe6, 0xff, 0.028),
        );
        y += 4.0;
    }
    p.add(Shape::mesh(lines));
    if radius <= 0.0 {
        // The system rounds the corners then, and a square rim would be cut off there.
        return;
    }
    p.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(1.0, rgba(0x7f, 0xe6, 0xff, 0.4)),
        StrokeKind::Inside,
    );
}

/// Points around a rounded rectangle, with points along the straight sides too.
pub fn outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let inner = rect.shrink(r);
    let corners = [
        (inner.right_top(), -90.0f32),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), 90.0),
        (inner.left_top(), 180.0),
    ];
    let mut out: Vec<Pos2> = vec![];
    for (i, (c, from)) in corners.into_iter().enumerate() {
        for s in 0..=8 {
            let a = (from + 90.0 * s as f32 / 8.0).to_radians();
            out.push(c + r * Vec2::angled(a));
        }
        // the straight side to the next corner
        let end = *out.last().unwrap();
        let (nc, na) = corners[(i + 1) % 4];
        let next = nc + r * Vec2::angled(na.to_radians());
        for s in 1..12 {
            out.push(end + (next - end) * (s as f32 / 12.0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: [f32; 3]) -> f32 {
        let f = |v: f32| {
            let v = v / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    }

    fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn rgb(c: Color32) -> [f32; 3] {
        [c.r() as f32, c.g() as f32, c.b() as f32]
    }

    /// `c` over a white desktop.
    fn over_white(c: Color32) -> [f32; 3] {
        rgb(c).map(|v| v + 255.0 - c.a() as f32)
    }

    #[test]
    fn text_is_readable_on_glass_over_a_white_window() {
        for glass in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for step in 0..=10 {
                let bg = over_white(tint(step as f32 / 10.0, glass, true));
                for text in [MUTED, TEXT, SOFT, ACCENT, WARN, BAD, WHITE] {
                    let c = contrast(rgb(text), bg);
                    assert!(c >= 4.5, "{text:?} on glass {glass} at {step}: {c:.2}");
                }
            }
        }
    }

    #[test]
    fn text_is_readable_without_glass_and_on_buttons() {
        for step in 0..=10 {
            let bg = rgb(tint(step as f32 / 10.0, 0.5, false));
            assert!(contrast(rgb(MUTED), bg) >= 4.5);
        }
        assert!(contrast(rgb(INK), rgb(LIGHT)) >= 7.0);
        assert!(contrast(rgb(MUTED), rgb(DEEP)) >= 7.0);
    }

    #[test]
    fn the_slider_makes_the_glass_clearer_all_the_way() {
        let a: Vec<u8> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .map(|g| tint(1.0, g, true).a())
            .to_vec();
        assert!(a.windows(2).all(|w| w[0] > w[1]), "{a:?}");
    }
}
