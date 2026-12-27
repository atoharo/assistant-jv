//! The picture of the assistant's pointer: a slim arrow of light in the colours of the hologram.
//! It is drawn here, pixel by pixel, because the systems' small see-through windows take a
//! finished picture, and because it has to be readable over any app: light with a dark edge.

use super::motion::Art;
use eframe::egui::{Pos2, Vec2, pos2, vec2};

/// The square around the pointer, in points.
pub const SIDE: f32 = 128.0;
/// The tip of the arrow in that square.
pub const HOT: Vec2 = vec2(44.0, 44.0);

const LIGHT: [f32; 3] = [0.92, 1.0, 1.0];
const CYAN: [f32; 3] = [0.22, 0.83, 1.0];
const INK: [f32; 3] = [0.008, 0.13, 0.23];

/// Tip, right wing, notch, left wing.
const ARROW: [Pos2; 4] = [
    pos2(0.0, 0.0),
    pos2(22.4, 21.7),
    pos2(11.0, 19.0),
    pos2(7.6, 30.2),
];

/// Colours with their transparency already in them (premultiplied), rows from the top.
pub struct Picture {
    /// Width and height in pixels.
    pub side: u32,
    pub rgba: Vec<u8>,
}

/// Distance to the piece of line from `a` to `b`.
fn to_line(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let (ab, ap) = (b - a, p - a);
    let t = (ap.dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (ap - ab * t).length()
}

/// Distance to the edge of a shape, negative inside.
fn to_shape(p: Pos2, shape: &[Pos2]) -> f32 {
    let (mut near, mut inside) = (f32::MAX, false);
    for (i, &a) in shape.iter().enumerate() {
        let b = shape[(i + 1) % shape.len()];
        near = near.min(to_line(p, a, b));
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    if inside { -near } else { near }
}

/// One pixel that is painted over, layer by layer.
#[derive(Default)]
struct Pixel([f32; 4]);

impl Pixel {
    fn over(&mut self, c: [f32; 3], a: f32) {
        let a = a.clamp(0.0, 1.0);
        for (mine, new) in self.0.iter_mut().zip([c[0], c[1], c[2], 1.0]) {
            *mine = new * a + *mine * (1.0 - a);
        }
    }

    /// A line of light: a dark edge under a bright middle. `d` is the distance to its middle.
    fn stroke(&mut self, d: f32, half: f32, px: f32, a: f32) {
        self.over(INK, cover(d - half - 1.0, px) * 0.6 * a);
        self.over(CYAN, cover(d - half, px) * a);
    }
}

/// How much of a pixel of size `px` is inside, when its middle is `d` outside of an edge.
fn cover(d: f32, px: f32) -> f32 {
    (0.5 - d / px).clamp(0.0, 1.0)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

/// Draw it at `scale` pixels per point.
pub fn draw(art: &Art, scale: f32) -> Picture {
    let side = (SIDE * scale).round().max(1.0) as u32;
    let px = 1.0 / scale;
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            // from the tip of the arrow, in points
            let p = pos2((x as f32 + 0.5) * px, (y as f32 + 0.5) * px) - HOT;
            let c = pixel(art, p, px);
            rgba.extend(c.0.map(|v| (v * art.alpha * 255.0).round() as u8));
        }
    }
    Picture { side, rgba }
}

fn pixel(art: &Art, p: Pos2, px: f32) -> Pixel {
    let mut c = Pixel::default();
    for (mid, age) in &art.ripples {
        // The pointer has left: the ring stays behind and is gone before the edge cuts it.
        let here = 1.0 - mid.length() / 24.0;
        let radius = 6.0 + 28.0 * (1.0 - (1.0 - age).powi(3));
        let d = ((p - *mid).to_vec2().length() - radius).abs();
        if here > 0.0 && d < 6.0 {
            c.stroke(d, 1.1, px, (1.0 - age) * here);
        }
    }
    let d = to_shape(p, &ARROW);
    if d < 13.0 {
        let glow = (1.0 - d.max(0.0) / 13.0).powi(2);
        c.over(CYAN, glow * 0.55);
        c.over(INK, cover(d - 1.5, px) * 0.85);
        // bright at the tip, deeper towards the wings
        let along = p.to_vec2().length() / 32.0;
        let body = mix(LIGHT, CYAN, along * 1.15);
        // a line of light along its edge
        c.over(mix(body, LIGHT, 1.0 - (-d - 0.6) / 1.4), cover(d, px));
    }
    if let Some(light) = art.caret {
        let d = to_line(p, pos2(33.0, 10.0), pos2(33.0, 27.0));
        c.over(CYAN, (1.0 - d / 7.0).max(0.0).powi(2) * 0.4 * light);
        c.stroke(d, 1.2, px, light);
    }
    if let Some((way, age)) = art.scroll {
        let side = way.rot90();
        for (i, lag) in [0.0, 0.25].into_iter().enumerate() {
            // Two chevrons that move the way the page is scrolled, one after the other.
            let t = ((age - lag) / 0.75).clamp(0.0, 1.0);
            let a = (t * std::f32::consts::PI).sin();
            let tip = pos2(40.0, 12.0) + way * (12.0 * t - 7.0 * i as f32);
            let d = to_line(p, tip, tip - way * 5.5 + side * 6.5).min(to_line(
                p,
                tip,
                tip - way * 5.5 - side * 6.5,
            ));
            if d < 5.0 {
                c.stroke(d, 1.2, px, a);
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(p: &Picture, x: f32, y: f32) -> [u8; 4] {
        let s = p.side as f32 / SIDE;
        let i = (((y + HOT.y) * s) as usize * p.side as usize + ((x + HOT.x) * s) as usize) * 4;
        p.rgba[i..i + 4].try_into().unwrap()
    }

    fn plain() -> Art {
        Art {
            alpha: 1.0,
            ..Default::default()
        }
    }

    fn everything() -> Art {
        Art {
            alpha: 1.0,
            ripples: vec![(Vec2::ZERO, 0.9), (vec2(-30.0, 0.0), 0.9)],
            scroll: Some((vec2(0.0, 1.0), 0.6)),
            caret: Some(1.0),
        }
    }

    #[test]
    fn the_arrow_is_light_with_a_dark_edge_at_every_scale() {
        for scale in [1.0, 1.5, 2.0] {
            let p = draw(&plain(), scale);
            assert_eq!(p.side, (SIDE * scale) as u32);
            let body = at(&p, 8.0, 13.0);
            assert!(body[2] > 230 && body[3] == 255, "{body:?}");
            let edge = at(&p, 2.7, 14.0);
            assert!(edge[0] < 140 && edge[3] > 200, "{edge:?}");
            assert_eq!(at(&p, 60.0, 60.0), [0; 4], "see-through around it");
        }
    }

    #[test]
    fn colours_are_premultiplied_and_nothing_is_cut_off() {
        for scroll in [
            vec2(0.0, 1.0),
            vec2(0.0, -1.0),
            vec2(1.0, 0.0),
            vec2(-1.0, 0.0),
        ] {
            for age in [0.1, 0.4, 0.8, 0.95] {
                let mut art = everything();
                art.scroll = Some((scroll, age));
                art.ripples.iter_mut().for_each(|r| r.1 = age);
                let p = draw(&art, 1.0);
                let n = p.side as usize;
                for (i, c) in p.rgba.chunks(4).enumerate() {
                    assert!(c[..3].iter().all(|v| *v <= c[3]));
                    let (x, y) = (i % n, i / n);
                    if x == 0 || y == 0 || x == n - 1 || y == n - 1 {
                        assert!(c[3] < 6, "{x},{y}: {c:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn it_fades_as_a_whole() {
        let mut art = everything();
        art.alpha = 0.0;
        assert!(draw(&art, 1.0).rgba.iter().all(|v| *v == 0));
    }

    /// `JV_POINTER_SHOTS=dir cargo test -p jv-app pointer_shots` writes pictures to look at.
    #[test]
    fn pointer_shots() {
        let Some(dir) = std::env::var_os("JV_POINTER_SHOTS") else {
            return;
        };
        let mut arts = [plain(), plain(), plain(), everything()];
        arts[1].ripples = vec![(Vec2::ZERO, 0.35)];
        arts[2].caret = Some(1.0);
        arts[3].ripples.clear();
        arts[3].caret = None;
        let (scale, n) = (3.0, (SIDE * 3.0) as u32);
        let grounds = [[255u8; 3], [24, 26, 30], [120, 150, 90]];
        let mut out = image::RgbImage::new(n * 4, n * 3);
        for (col, art) in arts.iter().enumerate() {
            let p = draw(art, scale);
            for (row, back) in grounds.iter().enumerate() {
                for (i, c) in p.rgba.chunks(4).enumerate() {
                    let (x, y) = (i as u32 % n, i as u32 / n);
                    let v = std::array::from_fn(|k| {
                        c[k] + (back[k] as u32 * (255 - c[3] as u32) / 255) as u8
                    });
                    out.put_pixel(col as u32 * n + x, row as u32 * n + y, image::Rgb(v));
                }
            }
        }
        out.save(std::path::Path::new(&dir).join("pointer.png"))
            .unwrap();
    }
}
