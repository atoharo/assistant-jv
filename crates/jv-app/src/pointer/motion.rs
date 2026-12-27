//! How the assistant's pointer moves: where it is and what it shows at any moment. Only
//! arithmetic; time comes in from outside, in seconds.

use eframe::egui::{Pos2, Vec2, pos2, vec2};
use std::collections::VecDeque;

/// It fades this long after the last thing he did.
const REST: f64 = 1.5;
const FADE_IN: f64 = 0.10;
const FADE_OUT: f64 = 0.25;
/// The fade when a task ends or is stopped.
const VANISH: f64 = 0.12;
const RIPPLE: f64 = 0.42;
const SCROLL: f64 = 0.55;
/// One key press is over at once; the caret is shown at least this long.
const CARET: f64 = 0.6;
/// With more than this many things waiting, glides are short, so that it never falls behind.
const BUSY: usize = 3;

/// Something he does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cue {
    To(Pos2),
    Click(Pos2),
    /// The direction the wheel turns.
    Scroll(Pos2, Vec2),
    Typing(bool),
    /// The task is over.
    Gone,
}

/// What is drawn around the pointer, apart from its place.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Art {
    /// 0 to 1.
    pub alpha: f32,
    /// Rings: their middle from the tip of the pointer, and their age from 0 to 1.
    pub ripples: Vec<(Vec2, f32)>,
    /// Direction, and age from 0 to 1.
    pub scroll: Option<(Vec2, f32)>,
    /// Brightness of the caret.
    pub caret: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
struct Glide {
    from: Pos2,
    to: Pos2,
    start: f64,
    long: f64,
}

/// How long a glide over `distance` takes.
fn glide_time(distance: f32, busy: bool) -> f64 {
    if busy {
        0.06
    } else {
        0.12 + 0.08 * (distance as f64 / 1200.0).min(1.0)
    }
}

/// Fast at first, slow at the end: most of the way is done when the click happens.
fn ease(t: f64) -> f32 {
    (1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)) as f32
}

#[derive(Default)]
pub struct Motion {
    at: Option<Pos2>,
    glide: Option<Glide>,
    waiting: VecDeque<Cue>,
    ripples: Vec<(Pos2, f64)>,
    scroll: Option<(Vec2, f64)>,
    /// Since when keys are pressed, and when the caret goes away.
    caret: Option<(f64, Option<f64>)>,
    /// When it appeared; `None` = it is not on the screen.
    shown: Option<f64>,
    /// The last moment he did something; `None` = not since it was hidden.
    active: Option<f64>,
    gone: Option<f64>,
}

impl Motion {
    /// `start` gives the place of the real mouse pointer. It is only asked the first time, so
    /// that his own pointer comes from there.
    pub fn push(&mut self, cue: Cue, start: impl FnOnce() -> Option<Pos2>) {
        if cue == Cue::Gone {
            self.waiting.clear();
        } else if self.at.is_none() {
            self.at = start().or(match cue {
                Cue::To(p) | Cue::Click(p) | Cue::Scroll(p, _) => Some(p),
                _ => None,
            });
        }
        self.waiting.push_back(cue);
    }

    /// There is something to draw, now or soon.
    pub fn awake(&self) -> bool {
        self.shown.is_some() || !self.waiting.is_empty()
    }

    /// Off the screen at once. The place is kept: next time it comes from there.
    pub fn hide(&mut self) {
        *self = Self {
            at: self.at,
            ..Default::default()
        };
    }

    /// Start a glide to `p`. False if it is there already.
    fn go(&mut self, p: Pos2, now: f64) -> bool {
        let from = *self.at.get_or_insert(p);
        if (p - from).length() < 0.5 {
            return false;
        }
        self.glide = Some(Glide {
            from,
            to: p,
            start: now,
            long: glide_time((p - from).length(), self.waiting.len() > BUSY),
        });
        true
    }

    fn take(&mut self, cue: Cue, now: f64) {
        if cue == Cue::Gone {
            if self.shown.is_some() {
                self.gone.get_or_insert(now);
            }
            return;
        }
        self.gone = None;
        self.active = Some(now);
        match cue {
            Cue::To(p) => {
                self.go(p, now);
            }
            Cue::Click(p) | Cue::Scroll(p, _) if self.go(p, now) => {
                self.waiting.push_front(cue); // when it has arrived
            }
            Cue::Click(p) => self.ripples.push((p, now)),
            Cue::Scroll(_, way) => {
                self.scroll = (way != Vec2::ZERO).then(|| (way.normalized(), now));
            }
            Cue::Typing(true) => self.caret = Some((now, None)),
            Cue::Typing(false) => {
                if let Some((since, end)) = &mut self.caret {
                    *end = Some(now.max(*since + CARET));
                }
            }
            Cue::Gone => {}
        }
    }

    /// Where it is and what it shows at `now`. `None` = nothing is on the screen.
    pub fn frame(&mut self, now: f64) -> Option<(Pos2, Art)> {
        loop {
            if let Some(g) = self.glide {
                let t = (now - g.start) / g.long;
                self.at = Some(g.from + (g.to - g.from) * ease(t));
                if t < 1.0 && !self.waiting.contains(&Cue::Gone) {
                    self.active = Some(now);
                    break;
                }
                self.glide = None;
            }
            let Some(cue) = self.waiting.pop_front() else {
                break;
            };
            self.take(cue, now);
        }
        self.ripples.retain(|(_, s)| now - s < RIPPLE);
        self.scroll = self.scroll.filter(|(_, s)| now - s < SCROLL);
        self.caret = self
            .caret
            .filter(|(_, end)| end.is_none_or(|end| now < end));
        if self.caret.is_some() {
            self.active = Some(now);
        }

        let left = match (self.gone, self.active) {
            (Some(t), _) => 1.0 - (now - t) / VANISH,
            (None, Some(t)) => 1.0 - (now - t - REST) / FADE_OUT,
            (None, None) => 0.0,
        };
        let (Some(at), true) = (self.at, left > 0.0) else {
            self.hide();
            return None;
        };
        let shown = *self.shown.get_or_insert(now);
        let alpha = ((now - shown) / FADE_IN).min(left).clamp(0.05, 1.0) as f32;
        let art = Art {
            alpha,
            ripples: self
                .ripples
                .iter()
                .map(|(p, s)| (*p - at, ((now - s) / RIPPLE) as f32))
                .collect(),
            scroll: self.scroll.map(|(w, s)| (w, ((now - s) / SCROLL) as f32)),
            caret: self
                .caret
                .map(|(s, _)| (0.65 + 0.35 * ((now - s) * 9.0).cos()) as f32),
        };
        Some((at, art))
    }
}

/// The pointer's window is a small square that goes with it. Its top left corner in the system's
/// own coordinates, when the tip of the pointer is at `tip` on the desktop that begins at
/// `origin`, and `hot` is the place of the tip inside the square.
pub fn corner(tip: Pos2, origin: (i32, i32), hot: Vec2) -> Pos2 {
    let p = tip + vec2(origin.0 as f32, origin.1 as f32) - hot;
    pos2(p.x.round(), p.y.round())
}

/// AppKit measures upwards from the bottom of the main screen: the lower edge of something of
/// the given height whose upper edge is `top` below the top of that screen.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn from_below(top: f32, height: f32, main_screen: f64) -> f64 {
    main_screen - (top + height) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Pos2 {
        pos2(x, y)
    }

    fn shown(m: &mut Motion, now: f64) -> (Pos2, Art) {
        m.frame(now).expect("it is on the screen")
    }

    #[test]
    fn glides_from_the_mouse_to_the_target_and_stays() {
        let mut m = Motion::default();
        m.push(Cue::To(at(400.0, 300.0)), || Some(at(0.0, 0.0)));
        assert_eq!(shown(&mut m, 10.0).0, at(0.0, 0.0));
        let mut last = 0.0;
        for i in 1..=20 {
            let (p, _) = shown(&mut m, 10.0 + i as f64 * 0.01);
            assert!(p.x >= last && p.x <= 400.0, "no way back, no overshoot");
            last = p.x;
        }
        assert_eq!(shown(&mut m, 10.2).0, at(400.0, 300.0));
        assert_eq!(shown(&mut m, 11.0).0, at(400.0, 300.0));
    }

    #[test]
    fn glides_are_quick() {
        assert!(glide_time(5.0, false) >= 0.12);
        assert!(glide_time(9000.0, false) <= 0.2);
        assert!(glide_time(9000.0, true) < 0.08);
        // most of the way is behind it after 80 ms, when a click has just been sent
        assert!(ease(0.08 / glide_time(500.0, false)) > 0.85);
    }

    #[test]
    fn a_click_ripples_where_it_was_and_only_on_arrival() {
        let mut m = Motion::default();
        m.push(Cue::Click(at(100.0, 0.0)), || Some(at(0.0, 0.0)));
        assert!(shown(&mut m, 0.0).1.ripples.is_empty());
        let (p, art) = shown(&mut m, 0.25);
        assert_eq!((p, art.ripples.len()), (at(100.0, 0.0), 1));
        assert_eq!(art.ripples[0].0, Vec2::ZERO);
        // The pointer goes on, the ring does not go with it.
        m.push(Cue::To(at(140.0, 0.0)), || None);
        shown(&mut m, 0.26);
        assert_eq!(shown(&mut m, 0.5).1.ripples[0].0, vec2(-40.0, 0.0));
        assert!(shown(&mut m, 0.8).1.ripples.is_empty());
    }

    #[test]
    fn a_drag_goes_through_its_start() {
        let mut m = Motion::default();
        m.push(Cue::To(at(100.0, 0.0)), || Some(at(0.0, 0.0)));
        shown(&mut m, 0.0);
        m.push(Cue::To(at(100.0, 100.0)), || None);
        assert_eq!(shown(&mut m, 0.05).0.y, 0.0);
        shown(&mut m, 0.2);
        assert_eq!(shown(&mut m, 0.5).0, at(100.0, 100.0));
    }

    #[test]
    fn fades_a_moment_after_the_last_action() {
        let mut m = Motion::default();
        m.push(Cue::To(at(9.0, 9.0)), || Some(at(9.0, 9.0)));
        shown(&mut m, 0.0);
        assert_eq!(shown(&mut m, 1.4).1.alpha, 1.0);
        assert!(shown(&mut m, 1.6).1.alpha < 0.8);
        assert!(m.awake());
        assert!(m.frame(1.8).is_none());
        assert!(!m.awake(), "nothing is drawn while it is hidden");
        // and comes back from the same place
        m.push(Cue::To(at(500.0, 9.0)), || panic!("only asked once"));
        assert_eq!(shown(&mut m, 60.0).0, at(9.0, 9.0));
    }

    #[test]
    fn goes_at_once_when_the_task_ends_even_on_the_way() {
        let mut m = Motion::default();
        m.push(Cue::Typing(true), || Some(at(0.0, 0.0)));
        m.push(Cue::To(at(900.0, 0.0)), || None);
        m.push(Cue::Click(at(900.0, 0.0)), || None);
        shown(&mut m, 0.0);
        m.push(Cue::Gone, || None);
        shown(&mut m, 0.01);
        assert!(m.frame(0.14).is_none());
        assert!(!m.awake());
        // Told again while hidden: still nothing.
        m.push(Cue::Gone, || None);
        assert!(m.frame(1.0).is_none() && !m.awake());
    }

    #[test]
    fn the_caret_pulses_as_long_as_he_types() {
        let mut m = Motion::default();
        m.push(Cue::Typing(true), || Some(at(5.0, 5.0)));
        shown(&mut m, 0.0);
        let light: Vec<f32> = (0..200)
            .map(|i| shown(&mut m, i as f64 * 0.05).1.caret.unwrap())
            .collect();
        assert!(light.iter().any(|c| *c > 0.95) && light.iter().any(|c| *c < 0.35));
        m.push(Cue::Typing(false), || None);
        shown(&mut m, 10.0);
        assert!(shown(&mut m, 10.1).1.caret.is_none());
        // A single key is over at once, and seen all the same.
        m.push(Cue::Typing(true), || None);
        m.push(Cue::Typing(false), || None);
        shown(&mut m, 11.0);
        assert!(shown(&mut m, 11.5).1.caret.is_some());
        assert!(shown(&mut m, 11.7).1.caret.is_none());
    }

    #[test]
    fn scrolling_shows_which_way() {
        let mut m = Motion::default();
        m.push(Cue::Scroll(at(5.0, 5.0), vec2(0.0, 3.0)), || {
            Some(at(5.0, 5.0))
        });
        assert_eq!(shown(&mut m, 0.0).1.scroll.unwrap().0, vec2(0.0, 1.0));
        assert!(shown(&mut m, 0.6).1.scroll.is_none());
    }

    #[test]
    fn desktop_places_become_system_places() {
        // One screen, 100 %.
        let hot = vec2(44.0, 44.0);
        assert_eq!(corner(at(100.0, 200.0), (0, 0), hot), at(56.0, 156.0));
        // A second screen to the left and above: the desktop begins at a negative place.
        assert_eq!(
            corner(at(100.0, 200.0), (-1920, -300), hot),
            at(-1864.0, -144.0)
        );
        // 150 %: the square and its hot spot are larger, the place is in pixels already.
        assert_eq!(corner(at(100.0, 200.0), (0, 0), hot * 1.5), at(34.0, 134.0));
        // AppKit: 128 high, 156 below the top of a screen that is 900 high.
        assert_eq!(from_below(156.0, 128.0, 900.0), 616.0);
        // On a screen above the main one.
        assert_eq!(from_below(-500.0, 128.0, 900.0), 1272.0);
    }
}
