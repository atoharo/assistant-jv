//! The hologram: a sphere of light points in tilted rings, with a dial around it. It is the whole
//! main screen, so its shape says what the app is doing, without words:
//!
//! - Idle: a slow breath, dim.
//! - Listening: the rings open and light runs INWARDS along straight rays; the ticks follow the voice.
//! - Thinking: one bright arc sweeps around the dial and the core pulses.
//! - Working: comets race around the sphere on crossed orbits.
//! - Speaking: round waves leave the sphere, each as strong as the voice was when it left.
//! - Asking: two warm brackets hold still and wait.
//! - Muted: dark, the dial broken by a slash.
//!
//! Everything goes into one additive mesh (premultiplied colours with alpha 0), so it is a single
//! draw call and light adds up where it overlaps.

use super::theme;
use crate::contract::Mode;
use eframe::egui::{
    Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, Vec2, epaint::Vertex, pos2, vec2,
};
use std::f32::consts::{PI, TAU};

/// Under this size (points) the simple version is drawn: fewer points and rings.
const TINY: f32 = 150.0;
const MID: Pos2 = pos2(0.5, 0.5);
/// How fast one state turns into the next, per second: half way after a twentieth of a second.
const RATE: f32 = 14.0;
/// Seconds that a wave needs from the sphere to the outside, or from the outside to the sphere.
const TRAVEL: f32 = 0.8;
/// Angles start again after 200 turns. Every speed below is a multiple of 1/200, so that nothing
/// jumps then.
const WRAP: f32 = TAU * 200.0;
/// How often the loudness is noted, per second, and how many notes are kept.
const NOTES: f32 = 60.0;
const KEPT: usize = 64;

/// What makes up a state. All of it is eased, so that a change is never a jump.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    /// How fast it all turns.
    speed: f32,
    bright: f32,
    /// Size of the sphere and of the rings around it.
    ball: f32,
    open: f32,
    /// Strength of the tilted rings, and of the dial.
    rings: f32,
    dial: f32,
    /// How much the ticks follow the sound.
    ticks: f32,
    /// Strength of what only one state has: light inwards, the sweeping arc, the comets, the
    /// waves, the brackets, the slash.
    inwards: f32,
    sweep: f32,
    comets: f32,
    waves: f32,
    hold: f32,
    slash: f32,
    /// From cyan to amber.
    warm: f32,
    /// The glow along the edge of the window.
    edge: f32,
}

const IDLE: Look = Look {
    speed: 0.4,
    bright: 0.74,
    ball: 1.0,
    open: 1.0,
    rings: 0.9,
    dial: 0.8,
    ticks: 0.6,
    inwards: 0.0,
    sweep: 0.0,
    comets: 0.0,
    waves: 0.0,
    hold: 0.0,
    slash: 0.0,
    warm: 0.0,
    edge: 0.14,
};

fn look(mode: Mode) -> Look {
    match mode {
        Mode::Idle => IDLE,
        Mode::Listening => Look {
            speed: 0.55,
            bright: 1.1,
            ball: 0.9,
            open: 1.13,
            rings: 0.4,
            dial: 0.1,
            ticks: 1.0,
            inwards: 1.0,
            edge: 0.6,
            ..IDLE
        },
        Mode::Thinking => Look {
            speed: 0.9,
            bright: 0.95,
            ball: 0.9,
            open: 0.94,
            rings: 0.3,
            dial: 0.12,
            ticks: 0.1,
            sweep: 1.0,
            edge: 0.6,
            ..IDLE
        },
        Mode::Working => Look {
            speed: 2.6,
            bright: 1.0,
            ball: 0.86,
            open: 1.0,
            rings: 0.0,
            dial: 0.4,
            ticks: 0.1,
            comets: 1.0,
            edge: 0.4,
            ..IDLE
        },
        Mode::Speaking => Look {
            speed: 0.9,
            bright: 1.08,
            ball: 1.0,
            rings: 0.3,
            dial: 0.3,
            ticks: 0.35,
            waves: 1.0,
            edge: 0.5,
            ..IDLE
        },
        Mode::Asking => Look {
            speed: 0.25,
            bright: 1.0,
            ball: 0.94,
            rings: 0.35,
            dial: 0.0,
            ticks: 0.0,
            hold: 1.0,
            warm: 1.0,
            edge: 0.6,
            ..IDLE
        },
        Mode::Muted => Look {
            speed: 0.0,
            bright: 0.34,
            ball: 0.9,
            rings: 0.0,
            dial: 0.0,
            ticks: 0.0,
            slash: 1.0,
            edge: 0.0,
            ..IDLE
        },
    }
}

impl Look {
    fn all(&mut self) -> [&mut f32; 15] {
        [
            &mut self.speed,
            &mut self.bright,
            &mut self.ball,
            &mut self.open,
            &mut self.rings,
            &mut self.dial,
            &mut self.ticks,
            &mut self.inwards,
            &mut self.sweep,
            &mut self.comets,
            &mut self.waves,
            &mut self.hold,
            &mut self.slash,
            &mut self.warm,
            &mut self.edge,
        ]
    }

    /// Move the part `k` of the way towards `to`.
    fn ease(&mut self, mut to: Look, k: f32) {
        for (a, b) in self.all().into_iter().zip(to.all()) {
            *a += (*b - *a) * k;
        }
    }

    fn far_from(mut self, mut to: Look) -> bool {
        let to = to.all().map(|v| *v);
        self.all()
            .iter()
            .zip(to)
            .any(|(a, b)| (**a - b).abs() > 0.01)
    }
}

pub struct Holo {
    look: Look,
    level: f32,
    /// How far everything has turned; the arc and the comets have their own pace.
    phase: f32,
    turn: f32,
    race: f32,
    /// The clock of the breath, the rays and the waves, in seconds.
    clock: f32,
    /// How loud it was lately, newest first, for the waves.
    past: std::collections::VecDeque<f32>,
    owed: f32,
    last: Option<f64>,
    many: Vec<[f32; 3]>,
    core: Vec<[f32; 3]>,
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
        Self {
            look: IDLE,
            level: 0.0,
            phase: 0.6,
            turn: 0.0,
            race: 0.0,
            clock: 0.9,
            past: std::iter::repeat_n(0.0, KEPT).collect(),
            owed: 0.0,
            last: None,
            many: ball(1700),
            core: ball(260),
            few: ball(210),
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
        self.look.far_from(look(mode)) || self.level > 0.17
    }

    /// Move everything on to `now`.
    fn step(&mut self, mode: Mode, level: f32, now: f64, still: bool) {
        let dt = self.last.map_or(0.0, |l| (now - l).clamp(0.0, 0.1)) as f32;
        self.last = Some(now);
        let voice = matches!(mode, Mode::Speaking | Mode::Listening);
        if still {
            // Nothing moves, but every state keeps its own shape.
            self.look = look(mode);
            self.level = if voice { 0.6 } else { 0.0 };
            self.past.iter_mut().for_each(|p| *p = 0.6);
            (self.phase, self.clock, self.turn, self.race) = (0.6, 0.9, 0.0, 0.0);
            return;
        }
        let ease = |rate: f32| 1.0 - (-dt * rate).exp();
        self.look.ease(look(mode), ease(RATE));
        // From the start again after a while: big numbers would lose precision.
        self.phase = (self.phase + dt * self.look.speed) % (WRAP);
        self.clock = (self.clock + dt) % (WRAP);
        // The arc always starts at the top, so that the first thing seen is that it starts.
        self.turn = if self.look.sweep < 0.02 {
            0.0
        } else {
            (self.turn + dt * TAU * 0.8) % TAU
        };
        self.race = (self.race + dt * 4.6 * self.look.comets) % (WRAP);
        let level = level.clamp(0.0, 1.0);
        let loud = match mode {
            Mode::Speaking | Mode::Listening => 0.08 + 0.92 * level,
            // It hears you before it knows that you mean it.
            Mode::Idle => 0.5 * level,
            _ => 0.0,
        };
        // Quick to rise, slower to fall: reads as speech and hides uneven measurements.
        self.level += (loud - self.level) * ease(if loud > self.level { 30.0 } else { 9.0 });
        self.owed += dt * NOTES;
        while self.owed >= 1.0 {
            self.owed -= 1.0;
            self.past.rotate_right(1);
            self.past[0] = self.level;
        }
    }

    /// How loud it was `age` seconds ago.
    fn before(&self, age: f32) -> f32 {
        self.past[((age * NOTES) as usize).min(KEPT - 1)]
    }

    /// Draw into `rect`. `now` is seconds; with `still` nothing moves (reduced motion). `window`
    /// is the large window with its corner radius: its edge glows with the state too.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        p: &Painter,
        rect: Rect,
        window: Option<(Rect, f32)>,
        mode: Mode,
        level: f32,
        now: f64,
        still: bool,
    ) {
        let size = rect.width().min(rect.height());
        if size < 8.0 || !p.clip_rect().intersects(rect) {
            return;
        }
        self.step(mode, level, now, still);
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
        let mut pen = Pen::new(Mesh::with_texture(dot.id()), self.look.warm);
        if let Some((w, radius)) = window {
            self.edge(&mut pen, w, radius);
        }
        self.draw(&mut pen, rect.center(), size);
        p.add(Shape::mesh(pen.mesh));
    }

    /// A soft glow along the window's edge. While thinking it runs around with the arc.
    fn edge(&self, pen: &mut Pen, w: Rect, radius: f32) {
        let l = &self.look;
        if l.edge < 0.01 {
            return;
        }
        let reach = (w.width().min(w.height()) * 0.16).min(130.0);
        let breath = 0.8 + 0.2 * (self.clock * 1.1).sin();
        let voice = (l.waves + l.inwards).min(1.0);
        let all = l.edge * (breath + (0.45 + 0.9 * self.level - breath) * voice);
        let mut before: Option<Vec<(u32, u32)>> = None;
        const RINGS: usize = 7;
        for k in 0..=RINGS {
            let t = k as f32 / RINGS as f32;
            let line = theme::outline(w.shrink(t * reach), radius + 0.01 + 1.3 * t * reach);
            let fall = (1.0 - t) * (1.0 - t) * (1.0 - t);
            let now: Vec<(u32, u32)> = line
                .iter()
                .map(|q| {
                    let d = *q - w.center();
                    let a = d.y.atan2(d.x) + PI / 2.0;
                    let behind = (self.turn - a).rem_euclid(TAU) / TAU;
                    let ahead = ((behind - 0.8) / 0.2).max(0.0);
                    let run = 0.25 + 1.5 * (1.0 - behind).powi(3).max(ahead * ahead);
                    let k = all * fall * 0.34 * (1.0 + (run - 1.0) * l.sweep);
                    let v = pen.vertex(*q, MID, pen.light(k, false));
                    (v, v)
                })
                .collect();
            if let Some(b) = before {
                for i in 0..now.len() {
                    let j = (i + 1) % now.len();
                    pen.quad([b[i].0, now[i].0, now[j].0, b[j].0]);
                }
            }
            before = Some(now);
        }
    }

    fn draw(&self, pen: &mut Pen, c: Pos2, size: f32) {
        let tiny = size < TINY;
        let l = &self.look;
        let (p, s, talk) = (self.phase, self.clock, self.level);
        let r = size * if tiny { 0.25 } else { 0.236 };
        // Lines grow with the picture, but slower.
        let w = if tiny {
            1.0
        } else {
            (size / 520.0).clamp(0.6, 1.9).sqrt()
        };
        let breath = 0.5 + 0.5 * (s * 1.25).sin();
        let pulse = 0.5 + 0.5 * (s * 9.0).sin();
        let rb = r * l.ball * (1.0 + 0.014 * breath + 0.05 * talk * l.waves);

        // The light behind it, and the core.
        pen.glow = l.bright * (0.93 + 0.07 * breath);
        let wide = 0.10 + 0.10 * talk + 0.08 * (l.sweep * pulse + l.hold * breath);
        pen.soft(c, r * if tiny { 1.98 } else { 2.1 }, wide, false);
        let core = 0.34 + 0.4 * talk + l.sweep * (0.6 * pulse - 0.05) + 0.16 * l.hold * breath;
        pen.soft(c, rb * 0.95, core * 0.75, false);
        pen.soft(
            c,
            rb * (0.34 + 0.12 * l.sweep * pulse + 0.1 * talk),
            core * 1.05,
            true,
        );

        self.sphere(pen, c, rb, tiny, w);

        // The tilted rings.
        let base = Ring {
            r: r * 1.2 * l.open,
            tilt: 1.18,
            roll: -0.42 + (p * 0.2).sin() * 0.08,
            spin: p * 0.7,
            parts: 3,
            gap: 0.16,
            width: if tiny { 1.6 } else { 2.6 * w },
            strength: 0.95 * l.rings,
            hot: true,
        };
        ring(pen, c, base);
        if !tiny {
            for (rr, tilt, roll, spin, parts, gap, width, strength) in [
                (1.3, 1.2, 0.5, -p * 0.5, 5, 0.3, 1.4, 0.9),
                (1.38, 1.36, 0.04, p * 0.9, 24, 0.5, 4.6, 0.5),
            ] {
                ring(
                    pen,
                    c,
                    Ring {
                        r: r * rr * l.open,
                        tilt,
                        roll,
                        spin,
                        parts,
                        gap,
                        width: width * w,
                        strength: strength * l.rings,
                        hot: false,
                    },
                );
            }
        }
        self.dial(pen, c, r, tiny, w);
        if l.inwards > 0.01 {
            self.rays(pen, c, r, tiny, w);
        }
        if l.sweep > 0.01 {
            self.arc(pen, c, r, tiny, w);
        }
        if l.comets > 0.01 {
            self.comets(pen, c, r, tiny, w);
        }
        if l.waves > 0.01 {
            self.waves(pen, c, r, rb, tiny, w);
        }
        if l.hold > 0.01 {
            // Two brackets, upright and still; they brighten and dim slowly.
            pen.glow = l.hold * (0.66 + 0.34 * (s * 3.2).sin());
            for side in [0.0, PI] {
                let half = 0.86;
                arc_of(
                    pen,
                    c,
                    r * 1.66,
                    side - half,
                    side + half,
                    if tiny { 3.4 } else { 7.0 * w },
                    false,
                );
                if !tiny {
                    arc_of(pen, c, r * 1.8, side - 0.5, side + 0.5, 1.6 * w, false);
                }
            }
        }
        if l.slash > 0.01 {
            // The dial in two halves, and the slash between them.
            pen.glow = l.slash;
            pen.grey = l.slash;
            let at = -PI / 4.0;
            let gap = 0.24;
            let wide = if tiny { 3.0 } else { 5.0 * w };
            for from in [at, at + PI] {
                arc_of(pen, c, r * 1.66, from + gap, from + PI - gap, wide, false);
            }
            let d = Vec2::angled(at) * r * 1.8;
            let ink = pen.light(0.95, true);
            pen.stroke(&[(c - d, ink), (c + d, ink)], wide);
            pen.grey = 0.0;
        }
    }

    /// The ball of points, with currents of light that move over it, and its bright rim.
    fn sphere(&self, pen: &mut Pen, c: Pos2, rb: f32, tiny: bool, w: f32) {
        let l = &self.look;
        let (p, s, talk) = (self.phase, self.clock, self.level);
        let shake = talk * l.waves;
        let tilt = 0.38f32.sin_cos();
        let shells: [(&[[f32; 3]], f32, f32); 2] = [
            (if tiny { &self.few } else { &self.many }, 1.0, p * 0.35),
            (if tiny { &[] } else { &self.core }, 0.5, -p * 0.8),
        ];
        for (pts, scale, turn) in shells {
            let (sa, ca) = turn.sin_cos();
            for &[x, y, z] in pts {
                let n = 1.0 + shake * 0.10 * (x * 5.0 + s * 4.0).sin() * (y * 6.0 - s * 3.0).cos();
                let (x1, z0) = (x * ca + z * sa, z * ca - x * sa);
                let (y1, z1) = (y * tilt.1 - z0 * tilt.0, y * tilt.0 + z0 * tilt.1);
                let far = 1.0 / (1.35 - z1 * 0.3) * 1.25 * rb * n * scale;
                let near = (z1 + 1.0) / 2.0;
                // Slow currents: where they meet, the points light up.
                let e = (x * 3.1 + y * 1.7 + s * 0.45).sin() * (z * 2.7 - y * 2.2 - s * 0.31).sin();
                let e = 0.62 + 0.75 * e.max(-0.35);
                let dot = (0.7 + near * 1.5) * if tiny { 0.85 } else { w } * (0.85 + 0.25 * e);
                let light = pen.light((0.10 + near * 0.8) * e, near * e > 0.78);
                pen.point(c + vec2(x1, y1) * far, dot, light);
            }
        }
        if tiny {
            return;
        }
        // The rim: a glass ball is brightest where you look along its surface.
        let rim = [
            (0.0, 0.0),
            (0.62, 0.0),
            (0.82, 0.05),
            (0.92, 0.16),
            (0.955, 0.3),
            (0.985, 0.12),
            (1.06, 0.04),
            (1.2, 0.0),
        ]
        .map(|(at, a)| (at, pen.light(a, false)));
        pen.halo(c, rb, &rim);
        // The moving scan line.
        let y = -rb + (s * 0.11).fract() * rb * 2.0;
        let half = (rb * rb - y * y).max(0.0).sqrt() * 0.98;
        let (dark, hot) = (pen.light(0.0, false), pen.light(0.55 * l.rings, true));
        let mid = c + vec2(0.0, y);
        let ends = [
            (mid - vec2(half, 0.0), dark),
            (mid, hot),
            (mid + vec2(half, 0.0), dark),
        ];
        pen.stroke(&ends, 1.4 * w);
    }

    /// The flat instrument around it: arcs, a fine circle, and ticks that follow the sound.
    fn dial(&self, pen: &mut Pen, c: Pos2, r: f32, tiny: bool, w: f32) {
        let l = &self.look;
        let (p, s, talk) = (self.phase, self.clock, self.level * l.ticks);
        let flat = |r, spin, parts, gap, width, strength| Ring {
            r,
            tilt: 0.0,
            roll: 0.0,
            spin,
            parts,
            gap,
            width,
            strength,
            hot: false,
        };
        if tiny {
            ring(pen, c, flat(r * 1.6, p * 0.1, 2, 0.4, 2.0, l.dial));
        } else {
            ring(
                pen,
                c,
                flat(r * 1.56, -p * 0.16, 4, 0.22, 1.3 * w, l.dial * 1.2),
            );
            ring(pen, c, flat(r * 1.63, p * 0.1, 2, 0.6, 6.0 * w, l.dial));
            ring(
                pen,
                c,
                flat(
                    r * 1.72,
                    0.0,
                    1,
                    0.0,
                    0.8 * w,
                    (0.4 + 0.5 * l.inwards) * (1.0 - l.slash),
                ),
            );
        }
        // Muted and asking have their own dial.
        let quiet = 1.0 - (l.slash + 0.75 * l.hold).min(1.0);
        if quiet < 0.02 {
            return;
        }
        let ticks: u32 = if tiny { 48 } else { 180 };
        for i in 0..ticks {
            // Left and right are alike, as if it had two ears.
            let f = (i as f32).min((ticks - i) as f32) * 144.0 / ticks as f32;
            let v = ((f * 0.41 + s * 3.1).sin() * (f * 0.13 - s * 2.2).sin()).abs() * talk;
            let long = i % 15 == 0;
            let r0 = r * if tiny { 1.7 } else { 1.76 };
            let r1 = r0
                + if tiny {
                    1.5 + v * r * 0.24
                } else {
                    r * (if long { 0.055 } else { 0.026 } + v * 0.26)
                };
            let d = Vec2::angled(i as f32 / ticks as f32 * TAU - PI / 2.0);
            let base = if long { 0.75 } else { 0.42 } + 0.25 * l.inwards;
            let light = pen.light((base + v * 0.8) * quiet, v > 0.4);
            let ends = [(c + d * r0, light), (c + d * r1, light)];
            pen.stroke(&ends, if tiny { 1.1 } else { 1.5 * w });
        }
    }

    /// Listening: light runs along straight rays from the dial into the sphere.
    fn rays(&self, pen: &mut Pen, c: Pos2, r: f32, tiny: bool, w: f32) {
        let l = &self.look;
        let n = if tiny { 20 } else { 150 };
        let (outer, inner) = (r * 1.66, r * 0.98);
        for i in 0..n {
            let f = i as f32;
            // Spread by the golden ratio, so that no pattern shows.
            let t = (f * 0.618_034 + self.clock / TRAVEL * 0.8).fract();
            let loud = self.before(t * TRAVEL);
            // Faster and faster, as if it fell in.
            let at = outer + (inner - outer) * t * (0.4 + 0.6 * t);
            let long = r * (0.1 + 0.3 * t) * (0.6 + 0.9 * loud);
            let d = Vec2::angled((f + 0.5) / n as f32 * TAU);
            let a = l.inwards * (t * PI).sin() * (0.45 + 0.8 * loud);
            let ends = [
                (c + d * (at + long).min(outer), pen.light(0.0, false)),
                (c + d * at, pen.light(a, loud * t > 0.2)),
            ];
            pen.stroke(&ends, if tiny { 2.0 } else { 2.0 * w });
        }
    }

    /// Thinking: one arc with a bright head goes round, and a thinner one the other way.
    fn arc(&self, pen: &mut Pen, c: Pos2, r: f32, tiny: bool, w: f32) {
        let k = self.look.sweep;
        pen.glow = k;
        let head = self.turn - PI / 2.0;
        // The path it runs on.
        let path = if tiny { 0.18 } else { 0.12 };
        let ghost = pen.light(path, false);
        let round: Vec<_> = (0..=72)
            .map(|i| (c + Vec2::angled(i as f32 / 72.0 * TAU) * r * 1.6, ghost))
            .collect();
        pen.stroke(&round, if tiny { 3.6 } else { 8.0 * w });
        comet(pen, c, head, 4.0, if tiny { 4.2 } else { 9.0 * w }, |a| {
            (Vec2::angled(a) * r * 1.6, 1.0)
        });
        if !tiny {
            comet(pen, c, -head * 1.0 + PI, -2.2, 2.4 * w, |a| {
                (Vec2::angled(a) * r * 1.34, 0.75)
            });
            pen.soft(c + Vec2::angled(head) * r * 1.6, r * 0.34, 0.6, false);
        }
        pen.glow = self.look.bright;
    }

    /// Working: comets on crossed orbits around the sphere.
    fn comets(&self, pen: &mut Pen, c: Pos2, r: f32, tiny: bool, w: f32) {
        pen.glow = self.look.comets;
        let orbits = [
            (1.42, 1.22, 0.0, 1.0),
            (1.42, 1.22, PI / 3.0, -1.13),
            (1.42, 1.22, -PI / 3.0, 0.9),
        ];
        for (i, (rr, tilt, roll, pace)) in orbits.into_iter().enumerate() {
            let on = move |a: f32| {
                let (sr, cr) = f32::sin_cos(roll);
                let (st, ct) = f32::sin_cos(tilt);
                let (so, co) = a.sin_cos();
                let (x, y) = (co * r * rr, so * r * rr * ct);
                (
                    vec2(x * cr - y * sr, x * sr + y * cr),
                    0.62 + 0.38 * so * st,
                )
            };
            let track: Vec<_> = (0..=64)
                .map(|j| {
                    let (v, near) = on(j as f32 / 64.0 * TAU);
                    (c + v, pen.light(0.24 * near, false))
                })
                .collect();
            pen.stroke(&track, if tiny { 1.0 } else { 1.2 * w });
            for half in 0..if tiny { 1 } else { 2 } {
                let head = self.race * pace + half as f32 * PI + i as f32 * 1.3;
                let tail = 1.9 * pace.signum();
                comet(pen, c, head, tail, if tiny { 2.6 } else { 4.4 * w }, on);
                let (v, near) = on(head);
                let dot = if tiny { 4.5 } else { 11.0 * w };
                pen.point(c + v, dot * near, pen.light(1.0, true));
            }
        }
        pen.glow = self.look.bright;
    }

    /// Speaking: round waves leave the sphere. Each is as strong as the voice was when it left.
    fn waves(&self, pen: &mut Pen, c: Pos2, r: f32, rb: f32, tiny: bool, w: f32) {
        pen.glow = self.look.waves;
        let n = if tiny { 3 } else { 7 };
        let (inner, outer) = (rb * 1.08, r * if tiny { 1.72 } else { 2.0 });
        for i in 0..n {
            let t = (i as f32 / n as f32 + self.clock / TRAVEL / n as f32 * 2.4).fract();
            let loud = self.before(t * TRAVEL);
            let out = 1.0 - (1.0 - t).powf(1.4);
            let at = inner + (outer - inner) * out;
            let fade = (t * 8.0).min(1.0) * (1.0 - t).powf(0.8);
            let light = pen.light(fade * (0.12 + 0.95 * loud), loud * fade > 0.42);
            let round: Vec<_> = (0..=96)
                .map(|j| (c + Vec2::angled(j as f32 / 96.0 * TAU) * at, light))
                .collect();
            let wide = if tiny {
                1.2 + 2.0 * loud
            } else {
                (1.2 + 6.0 * loud * (1.0 - t)) * w
            };
            pen.stroke(&round, wide);
        }
        pen.glow = self.look.bright;
    }
}

/// An arc of even light from one angle to another.
fn arc_of(pen: &mut Pen, c: Pos2, r: f32, from: f32, to: f32, width: f32, hot: bool) {
    let n = ((to - from).abs() * 24.0).ceil().max(2.0) as usize;
    let light = pen.light(0.95, hot);
    let pts: Vec<_> = (0..=n)
        .map(|i| {
            (
                c + Vec2::angled(from + (to - from) * i as f32 / n as f32) * r,
                light,
            )
        })
        .collect();
    pen.stroke(&pts, width);
}

/// A bright head at angle `head` with a tail `tail` long behind it, on the path `on`, which gives
/// the place and how near it is.
fn comet(
    pen: &mut Pen,
    c: Pos2,
    head: f32,
    tail: f32,
    width: f32,
    on: impl Fn(f32) -> (Vec2, f32),
) {
    const N: usize = 56;
    let pts: Vec<_> = (0..=N)
        .map(|i| {
            let t = i as f32 / N as f32;
            let (v, near) = on(head - tail * (1.0 - t));
            (c + v, pen.light(t * t * near, t > 0.72))
        })
        .collect();
    pen.stroke(&pts, width);
}

struct Pen {
    mesh: Mesh,
    glow: f32,
    warm: f32,
    /// Without colour, for a microphone that is off.
    grey: f32,
}

impl Pen {
    fn new(mesh: Mesh, warm: f32) -> Self {
        Self {
            mesh,
            glow: 1.0,
            warm,
            grey: 0.0,
        }
    }

    /// Coloured light, or white-hot light, of strength `a`. Alpha 0 = it only adds.
    fn light(&self, a: f32, hot: bool) -> Color32 {
        let a = (a * self.glow).clamp(0.0, 1.0);
        let (cool, warm) = if hot {
            ([225.0, 250.0, 255.0], [255.0, 236.0, 196.0])
        } else {
            ([72.0, 204.0, 255.0], [255.0, 168.0, 56.0])
        };
        const GREY: [f32; 3] = [176.0, 196.0, 210.0];
        let [r, g, b] = [0, 1, 2].map(|i| {
            let v = cool[i] + (warm[i] - cool[i]) * self.warm;
            let v = v + (GREY[i] - v) * self.grey;
            (v * a).round() as u8
        });
        Color32::from_rgba_premultiplied(r, g, b, 0)
    }

    /// A glow that is strongest in the middle and has no visible end.
    fn soft(&mut self, mid: Pos2, radius: f32, a: f32, hot: bool) {
        let stops: [(f32, Color32); 10] = std::array::from_fn(|i| {
            let t = i as f32 / 9.0;
            let k = (1.0 - t * t).powi(3);
            (t, self.light(a * k, hot))
        });
        self.halo(mid, radius, &stops);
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

    /// A round glow: `stops` are (part of the radius, light).
    fn halo(&mut self, mid: Pos2, radius: f32, stops: &[(f32, Color32)]) {
        const N: u32 = 64;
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
    if q.strength < 0.01 {
        return;
    }
    let (sr, cr) = q.roll.sin_cos();
    let (st, ct) = q.tilt.sin_cos();
    let u = TAU / q.parts as f32;
    // enough steps for a round look, few for short pieces
    let steps = ((u * (1.0 - q.gap) * q.r / 7.0).ceil() as u32).clamp(3, 120);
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

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [Mode; 7] = [
        Mode::Idle,
        Mode::Listening,
        Mode::Thinking,
        Mode::Working,
        Mode::Speaking,
        Mode::Asking,
        Mode::Muted,
    ];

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
        for warm in [0.0, 1.0] {
            let pen = Pen::new(Mesh::default(), warm);
            let c = pen.light(0.5, false);
            assert_eq!(c.a(), 0);
            assert!(c.r().max(c.b()) > 100);
            assert_eq!(pen.light(5.0, true).g(), if warm > 0.0 { 236 } else { 250 });
        }
    }

    /// A hologram that has been in `mode` for a second, with a loud voice.
    fn after_a_second(mode: Mode, still: bool) -> Holo {
        let mut h = Holo::default();
        for i in 0..=60 {
            h.step(mode, 1.0, i as f64 / 60.0, still);
        }
        h
    }

    #[test]
    fn it_stays_inside_its_box_in_every_state() {
        for mode in MODES {
            for still in [false, true] {
                let h = after_a_second(mode, still);
                for size in [96.0, 320.0, 520.0, 1000.0] {
                    let mut pen = Pen::new(Mesh::default(), 0.0);
                    h.draw(&mut pen, pos2(size / 2.0, size / 2.0), size);
                    let b = pen.mesh.calc_bounds();
                    let room = Rect::from_min_size(Pos2::ZERO, Vec2::splat(size)).expand(1.0);
                    assert!(room.contains_rect(b), "{mode:?} {size}: {b:?}");
                }
            }
        }
    }

    #[test]
    fn a_change_is_seen_at_once_and_ends() {
        let mut h = after_a_second(Mode::Idle, false);
        h.step(Mode::Thinking, 0.0, 1.0 + 0.1, false);
        assert!(h.look.sweep > 0.6, "{}", h.look.sweep);
        assert!(h.busy(Mode::Thinking, 1.1));
        for i in 0..60 {
            h.step(Mode::Thinking, 0.0, 1.1 + i as f64 / 60.0, false);
        }
        assert!(!h.busy(Mode::Thinking, 1.1 + 59.0 / 60.0));
    }

    #[test]
    fn every_state_has_its_own_shape_without_motion() {
        let shape = |mode| {
            let l = after_a_second(mode, true).look;
            [l.inwards, l.sweep, l.comets, l.waves, l.hold, l.slash]
        };
        for (i, a) in MODES.iter().enumerate() {
            for b in &MODES[i + 1..] {
                assert_ne!(shape(*a), shape(*b), "{a:?} {b:?}");
            }
        }
    }
}
