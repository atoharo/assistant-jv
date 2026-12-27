//! New words fade in instead of jumping. Nothing moves when the system asks for less motion.

use std::collections::HashMap;

/// Seconds until new words are fully there.
const FADE: f64 = 0.22;

#[derive(Default)]
pub struct Fades {
    now: f64,
    still: bool,
    shown: HashMap<&'static str, (String, f64)>,
}

impl Fades {
    pub fn begin(&mut self, now: f64, still: bool) {
        (self.now, self.still) = (now, still);
    }

    /// How visible `text` is at `place`, 0.0 to 1.0. Text that only grows, such as an answer that
    /// is being written, stays as it is.
    pub fn of(&mut self, place: &'static str, text: &str) -> f32 {
        let now = self.now;
        // The first words of all are there at once.
        let (old, since) = self
            .shown
            .entry(place)
            .or_insert_with(|| (text.into(), now - FADE));
        if old != text {
            let grows = !old.is_empty() && text.starts_with(old.trim_end_matches('\u{2026}'));
            *old = text.into();
            if !grows {
                *since = now;
            }
        }
        if self.still {
            return 1.0;
        }
        let t = ((now - *since) / FADE).clamp(0.0, 1.0) as f32;
        1.0 - (1.0 - t).powi(3)
    }

    /// How visible something is that has just come, 0.0 to 1.0. It starts again after `gone`.
    pub fn first(&mut self, place: &'static str) -> f32 {
        let now = self.now;
        self.shown
            .entry(place)
            .or_insert_with(|| (place.into(), now));
        self.of(place, place)
    }

    pub fn gone(&mut self, place: &'static str) {
        self.shown.remove(place);
    }

    pub fn busy(&self) -> bool {
        !self.still && self.shown.values().any(|(_, t)| self.now - t < FADE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_words_fade_in_and_growing_words_do_not_blink() {
        let mut f = Fades::default();
        f.begin(10.0, false);
        assert_eq!(f.of("a", "Ready"), 1.0);
        assert_eq!(f.of("a", "Thinking"), 0.0);
        assert!(f.busy());
        f.begin(10.1, false);
        let half = f.of("a", "Thinking");
        assert!((0.3..1.0).contains(&half));
        f.begin(11.0, false);
        assert_eq!(f.of("a", "Thinking"), 1.0);
        assert!(!f.busy());
        assert_eq!(f.of("a", "Thinking of it"), 1.0);
        f.begin(11.0, true);
        assert_eq!(f.of("a", "Something else"), 1.0);
        assert!(!f.busy());
    }

    #[test]
    fn what_comes_fades_in_each_time_it_comes() {
        let mut f = Fades::default();
        for at in [10.0, 20.0] {
            f.begin(at, false);
            assert_eq!(f.first("card"), 0.0);
            f.begin(at + 1.0, false);
            assert_eq!(f.first("card"), 1.0);
            f.gone("card");
        }
    }
}
