//! The hologram: a sphere of light points in tilted rings, with a dial whose ticks follow the
//! voice. Everything goes into one additive mesh (premultiplied colours with alpha 0), so it is
//! a single draw call and light adds up where it overlaps, like in the mock-up's canvas.

use crate::contract::Mode;
use eframe::egui::{
    Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, Vec2, epaint::Vertex, pos2, vec2,
};
use std::f32::consts::TAU;

/// Under this size (points) the simple version is drawn: fewer points and rings.
const TINY: f32 = 150.0;
const MID: Pos2 = pos2(0.5, 0.5);

pub struct Holo {
    /// Eased values: liveliness, turning speed, brightness, loudness.
    live: f32,
    speed: f32,
    bright: f32,
    level: f32,
    /// How far everything has turned.
    phase: f32,
    last: Option<f64>,
    many: Vec<[f32; 3]>,
    few: Vec<[f32; 3]>,
    dot: Option<TextureHandle>,
}

/// `n` points spread evenly over a ball (a golden-angle spiral).
fn ball(n: usize) -> Vec<[f32; 3]> {
    (0..n)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).sqrt();
            let a = i as f32 * 2.399_963;
            [a.cos() * r, y, a.sin() * r]
        })
        .collect()
}

/// Liveliness, turning speed and brightness of each mode.
fn mood(mode: Mode) -> [f32; 3] {
    match mode {
        Mode::Speaking => [1.0, 1.0, 1.0],
        Mode::Listening => [0.55, 0.6, 1.1],
        Mode::Thinking => [0.18, 1.7, 1.05],
        Mode::Working => [0.25, 3.2, 1.0],
        Mode::Asking => [0.12, 0.5, 1.15],
        Mode::Idle => [0.08, 0.4, 0.7],
        Mode::Muted => [0.0, 0.12, 0.3],
    }
}

/// A soft white dot. Points use all of it; lines use the strip through its middle.
fn dot_image() -> ColorImage {
    const N: usize = 16;
    let mut px = Vec::with_capacity(N * N);
    for y in 0..N {
        for x in 0..N {
            let d = vec2(x as f32 + 0.5, y as f32 + 0.5) / N as f32 * 2.0 - Vec2::splat(1.0);
            let k = ((0.95 - d.length()) / 0.5).clamp(0.0, 1.0);
            let a = (k * k * (3.0 - 2.0 * k) * 255.0) as u8;
            px.push(Color32::from_rgba_premultiplied(a, a, a, a));
        }
    }
    ColorImage::new([N, N], px)
}

impl Default for Holo {
    fn default() -> Self {
        let m = mood(Mode::Idle);
        Self {
            live: m[0],
            speed: m[1],
            bright: m[2],
            level: 0.0,
            phase: 0.0,
            last: None,
            many: ball(1100),
            few: ball(230),
            dot: None,
        }
    }
}

impl Holo {
    /// Something still moves towards its new state, or follows a sound.
    pub fn busy(&self, mode: Mode, now: f64) -> bool {
        if self.last != Some(now) {
            return false; // another page is shown
        }
        let m = mood(mode);
        (self.bright - m[2]).abs() > 0.01 || (self.speed - m[1]).abs() > 0.02 || self.level > 0.17
    }

    /// Draw into `rect`. `now` is seconds; with `still` nothing moves (reduced motion).
    pub fn paint(
        &mut self,
        p: &Painter,
        rect: Rect,
        mode: Mode,
        level: f32,
        now: f64,
        still: bool,
    ) {
        let size = rect.width().min(rect.height());
        if size < 8.0 || !p.clip_rect().intersects(rect) {
            return;
        }
        let dt = self.last.map_or(0.0, |l| (now - l).clamp(0.0, 0.1)) as f32;
        self.last = Some(now);
        let m = mood(mode);
        let ease = |rate: f32| if still { 1.0 } else { 1.0 - (-dt * rate).exp() };
        let k = ease(7.0);
        self.live += (m[0] - self.live) * k;
        self.speed += (m[1] - self.speed) * k;
        self.bright += (m[2] - self.bright) * k;
        let s = if still { 0.9 } else { (now % 3600.0) as f32 };
        if still {
            self.phase = 0.6;
        } else {
            self.phase += dt * self.speed;
        }
        // A voice moves it; without one it breathes a little.
        let voice = matches!(mode, Mode::Speaking | Mode::Listening);
        let breath = 0.45 + 0.55 * ((s * 5.1).sin() * (s * 2.3 + 1.0).sin()).abs();
        let loud = if voice {
            0.1 + 0.9 * level.clamp(0.0, 1.0)
        } else if mode == Mode::Idle {
            // It hears you before it knows that you mean it.
            (breath * self.live).max(0.5 * level.clamp(0.0, 1.0))
        } else {
            breath * self.live
        };
        // Quick to rise, slower to fall: reads as speech and hides uneven measurements.
        self.level += (loud - self.level) * ease(if loud > self.level { 30.0 } else { 9.0 });
        let glow = if mode == Mode::Thinking && !still {
            self.bright * (0.92 + 0.16 * (s * 2.6).sin())
        } else {
            self.bright
        };

        let dot = self.dot.get_or_insert_with(|| {
            p.ctx().load_texture(
                "holo-dot",
                dot_image(),
                TextureOptions {
                    magnification: TextureFilter::Linear,
                    minification: TextureFilter::Linear,
                    wrap_mode: TextureWrapMode::ClampToEdge,
                    mipmap_mode: Some(TextureFilter::Linear),
                },
            )
        });
        let mut pen = Pen {
            mesh: Mesh::with_texture(dot.id()),
            glow,
        };
        let tiny = size < TINY;
        let pts = if tiny { &self.few } else { &self.many };
        draw(
            &mut pen,
            rect.center(),
            size,
            tiny,
            pts,
            self.phase,
            self.level,
            s,
        );
        p.add(Shape::mesh(pen.mesh));
    }
}

struct Pen {
    mesh: Mesh,
    glow: f32,
}

impl Pen {
    /// Blue light, or white-hot light, of strength `a`. Alpha 0 = it only adds.
    fn light(&self, a: f32, hot: bool) -> Color32 {
        let a = (a * self.glow).clamp(0.0, 1.0);
        let c = if hot {
            [225.0, 250.0, 255.0]
        } else {
            [80.0, 210.0, 255.0]
        };
        let [r, g, b] = c.map(|v: f32| (v * a).round() as u8);
        Color32::from_rgba_premultiplied(r, g, b, 0)
    }

    fn vertex(&mut self, pos: Pos2, uv: Pos2, color: Color32) -> u32 {
        self.mesh.vertices.push(Vertex { pos, uv, color });
        self.mesh.vertices.len() as u32 - 1
    }

    fn quad(&mut self, v: [u32; 4]) {
        self.mesh.add_triangle(v[0], v[1], v[2]);
        self.mesh.add_triangle(v[0], v[2], v[3]);
    }

    fn point(&mut self, at: Pos2, size: f32, c: Color32) {
        let h = size * 0.78;
        let v = [(-h, -h), (h, -h), (h, h), (-h, h)].map(|(x, y)| {
            let uv = pos2((x + h) / (2.0 * h), (y + h) / (2.0 * h));
            self.vertex(at + vec2(x, y), uv, c)
        });
        self.quad(v);
    }

    /// A soft-edged line through `pts`, each with its own colour.
    fn stroke(&mut self, pts: &[(Pos2, Color32)], width: f32) {
        let half = (width / 2.0 + 0.4) / 0.72;
        let mut before: Option<(u32, u32)> = None;
        for (i, (at, c)) in pts.iter().enumerate() {
            let a = pts[i.saturating_sub(1)].0;
            let b = pts[(i + 1).min(pts.len() - 1)].0;
            let n = (b - a).normalized().rot90() * half;
            let l = self.vertex(*at + n, pos2(0.5, 0.0), *c);
            let r = self.vertex(*at - n, pos2(0.5, 1.0), *c);
            if let Some((pl, pr)) = before {
                self.quad([pl, l, r, pr]);
            }
            before = Some((l, r));
        }
    }

    /// A round glow: `stops` are (part of the radius, strength, white-hot).
    fn halo(&mut self, mid: Pos2, radius: f32, stops: &[(f32, Color32)]) {
        const N: u32 = 48;
        let centre = self.vertex(mid, MID, stops[0].1);
        let mut inner: Option<u32> = None;
        for (at, c) in &stops[1..] {
            let first = self.mesh.vertices.len() as u32;
            for i in 0..N {
                let q = mid + Vec2::angled(i as f32 / N as f32 * TAU) * radius * *at;
                self.vertex(q, MID, *c);
            }
            for i in 0..N {
                let j = (i + 1) % N;
                match inner {
                    None => self.mesh.add_triangle(centre, first + i, first + j),
                    Some(p) => self.quad([p + i, first + i, first + j, p + j]),
                }
            }
            inner = Some(first);
        }
    }
}

struct Ring {
    r: f32,
    tilt: f32,
    roll: f32,
    spin: f32,
    parts: u32,
    gap: f32,
    width: f32,
    strength: f32,
    hot: bool,
}

fn ring(pen: &mut Pen, c: Pos2, q: Ring) {
    let (sr, cr) = q.roll.sin_cos();
    let (st, ct) = q.tilt.sin_cos();
    let u = TAU / q.parts as f32;
    // enough steps for a round look, few for short pieces
    let steps = ((u * (1.0 - q.gap) * q.r / 7.0).ceil() as u32).clamp(3, 48);
    let mut pts = Vec::with_capacity(steps as usize + 1);
    for i in 0..q.parts {
        pts.clear();
        for j in 0..=steps {
            let o = q.spin + i as f32 * u + u * (1.0 - q.gap) * j as f32 / steps as f32;
            let (so, co) = o.sin_cos();
            let (x, y, z) = (co * q.r, so * q.r * ct, so * st);
            let light = pen.light(q.strength * (0.55 + 0.45 * z), q.hot);
            pts.push((c + vec2(x * cr - y * sr, x * sr + y * cr), light));
        }
        pen.stroke(&pts, q.width);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    pen: &mut Pen,
    c: Pos2,
    size: f32,
    tiny: bool,
    pts: &[[f32; 3]],
    p: f32,
    talk: f32,
    s: f32,
) {
    let r = size * if tiny { 0.262 } else { 0.25 };

    let stops = [
        (0.0, pen.light(0.6 + talk * 0.35, true)),
        (0.16, pen.light(0.42, false)),
        (0.55, pen.light(0.12, false)),
        (1.0, pen.light(0.0, false)),
    ];
    pen.halo(c, r * 1.5, &stops);

    // The sphere.
    let (sa, ca) = (p * 0.35).sin_cos();
    let (st, ct) = 0.38f32.sin_cos();
    for &[x, y, z] in pts {
        let n = 1.0 + talk * 0.13 * (x * 5.0 + s * 4.0).sin() * (y * 6.0 - s * 3.0).cos();
        let (x1, z0) = (x * ca + z * sa, z * ca - x * sa);
        let (y1, z1) = (y * ct - z0 * st, y * st + z0 * ct);
        let far = 1.0 / (1.35 - z1 * 0.3) * 1.12 * 0.92 * r * n;
        let near = (z1 + 1.0) / 2.0;
        let dot = (0.7 + near * 1.5) * if tiny { 0.8 } else { 1.0 };
        let light = pen.light(0.12 + near * 0.8, near > 0.82);
        pen.point(c + vec2(x1, y1) * far, dot, light);
    }

    // The rings.
    let base = Ring {
        r: r * 1.2,
        tilt: 1.18,
        roll: -0.42 + (p * 0.2).sin() * 0.08,
        spin: p * 0.7,
        parts: 3,
        gap: 0.16,
        width: if tiny { 1.6 } else { 3.0 },
        strength: 0.95,
        hot: true,
    };
    ring(pen, c, base);
    if !tiny {
        for (rr, tilt, roll, spin, parts, gap, width, strength) in [
            (1.3, 1.2, 0.5, -p * 0.5, 5, 0.3, 1.6, 0.9),
            (1.38, 1.36, 0.04, p * 0.9, 24, 0.5, 5.0, 0.5),
            (1.56, 0.0, 0.0, -p * 0.16, 4, 0.22, 1.4, 1.0),
        ] {
            let q = Ring {
                r: r * rr,
                tilt,
                roll,
                spin,
                parts,
                gap,
                width,
                strength,
                hot: false,
            };
            ring(pen, c, q);
        }
    }
    let dial = Ring {
        r: r * 1.6,
        tilt: 0.0,
        roll: 0.0,
        spin: p * 0.1,
        parts: 2,
        gap: if tiny { 0.4 } else { 0.58 },
        width: if tiny { 2.0 } else { 6.0 },
        strength: if tiny { 1.0 } else { 0.75 },
        hot: false,
    };
    ring(pen, c, dial);

    // The ticks.
    let ticks = if tiny { 48 } else { 144 };
    for i in 0..ticks {
        let f = i as f32;
        let v = ((f * 0.41 + s * 3.1).sin() * (f * 0.13 - s * 2.2).sin()).abs() * talk;
        let r0 = r * 1.68;
        let r1 = r0
            + if tiny {
                1.5 + v * r * 0.14
            } else {
                4.0 + v * r * 0.24
            };
        let d = Vec2::angled(f / ticks as f32 * TAU);
        let light = pen.light(0.4 + v * 0.8, v > 0.4);
        pen.stroke(
            &[(c + d * r0, light), (c + d * r1, light)],
            if tiny { 1.1 } else { 1.6 },
        );
    }

    // The moving scan line.
    let y = -r + (p * 0.28).fract() * r * 2.0;
    let half = (r * r - y * y).max(0.0).sqrt() * 1.05;
    let (dark, hot) = (pen.light(0.0, false), pen.light(0.8, true));
    let mid = c + vec2(0.0, y);
    let ends = [
        (mid - vec2(half, 0.0), dark),
        (mid, hot),
        (mid + vec2(half, 0.0), dark),
    ];
    pen.stroke(&ends, 1.6);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_are_spread_evenly_on_the_ball() {
        let b = ball(1100);
        assert_eq!(b.len(), 1100);
        assert!(
            b.iter()
                .all(|[x, y, z]| (x * x + y * y + z * z - 1.0).abs() < 1e-3)
        );
        for axis in 0..3 {
            let sum: f32 = b.iter().map(|p| p[axis]).sum();
            assert!((sum / 1100.0).abs() < 0.01);
        }
    }

    #[test]
    fn light_only_adds() {
        let pen = Pen {
            mesh: Mesh::default(),
            glow: 1.0,
        };
        let c = pen.light(0.5, false);
        assert_eq!(c.a(), 0);
        assert!(c.b() > 100);
        assert_eq!(pen.light(5.0, true).b(), 255);
    }

    #[test]
    fn it_stays_inside_its_box() {
        for size in [96.0, 320.0, 520.0] {
            let tiny = size < TINY;
            let mut pen = Pen {
                mesh: Mesh::default(),
                glow: 1.0,
            };
            let c = pos2(size / 2.0, size / 2.0);
            draw(&mut pen, c, size, tiny, &ball(230), 1.3, 1.0, 2.0);
            let b = pen.mesh.calc_bounds();
            assert!(b.min.x >= -1.0 && b.max.x <= size + 1.0, "{size}: {b:?}");
            assert!(b.min.y >= -1.0 && b.max.y <= size + 1.0, "{size}: {b:?}");
        }
    }
}
