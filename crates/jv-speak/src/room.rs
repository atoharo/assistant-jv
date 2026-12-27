//! The room around the voice: a smooth, bright reverberation that dies away in about a second.
//! It runs over the whole stream and not per sentence, so it rings on into the next one like a
//! real room does.

const LINES: usize = 8;
/// Delays in ms with no common rhythm, so nothing is heard as an echo.
const DELAYS_MS: [f32; LINES] = [29.7, 37.1, 41.1, 43.7, 53.0, 59.9, 67.1, 73.3];
/// Short all-pass delays that turn a click into a soft rush.
const SMEAR_MS: [f32; 3] = [4.7, 3.6, 12.7];
/// Seconds until it is 60 dB down.
const LASTS_S: f32 = 1.1;
/// How much of the room is heard next to the voice.
const AMOUNT: f32 = 0.40;

struct Line {
    buf: Vec<f32>,
    at: usize,
}

impl Line {
    fn new(ms: f32, rate: u32) -> Self {
        let n = ((ms * rate as f32 / 1000.0) as usize).max(1);
        Self {
            buf: vec![0.0; n],
            at: 0,
        }
    }
    fn read(&self) -> f32 {
        self.buf[self.at]
    }
    fn write(&mut self, x: f32) {
        self.buf[self.at] = x;
        self.at = (self.at + 1) % self.buf.len();
    }
}

pub(crate) struct Room {
    before: Line,
    smear: [Line; 3],
    lines: [Line; LINES],
    gains: [f32; LINES],
    /// High notes die a little sooner in every round.
    soft: [f32; LINES],
    keep: f32,
    /// Takes the boom out.
    low: f32,
    low_k: f32,
    /// Something may still ring.
    awake: bool,
    quiet: u32,
    rate: u32,
}

impl Room {
    pub fn new(rate: u32) -> Self {
        let lines = DELAYS_MS.map(|ms| Line::new(ms, rate));
        let gains = DELAYS_MS.map(|ms| 10f32.powf(-3.0 * ms / 1000.0 / LASTS_S));
        let pole = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp();
        Self {
            before: Line::new(11.0, rate),
            smear: SMEAR_MS.map(|ms| Line::new(ms, rate)),
            lines,
            gains,
            soft: [0.0; LINES],
            keep: pole((7_500f32).min(rate as f32 * 0.4)),
            low: 0.0,
            low_k: pole(260.0),
            awake: false,
            quiet: 0,
            rate,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Nothing rings any more.
    pub fn clear(&mut self) {
        if self.awake {
            *self = Self::new(self.rate);
        }
    }

    /// What the room adds to the sample `x`.
    pub fn step(&mut self, x: f32) -> f32 {
        if x.abs() > 1e-6 {
            (self.awake, self.quiet) = (true, 0);
        } else if self.awake {
            self.quiet += 1;
            if self.quiet > self.rate * 3 {
                self.clear();
            }
        }
        if !self.awake {
            return 0.0;
        }
        self.low += (x - self.low) * self.low_k;
        let mut s = self.before.read();
        self.before.write(x - self.low);
        for l in &mut self.smear {
            let old = l.read();
            let v = s + 0.6 * old;
            l.write(v);
            s = old - 0.6 * v;
        }
        let mut v = [0f32; LINES];
        for (i, v) in v.iter_mut().enumerate() {
            self.soft[i] += (self.lines[i].read() - self.soft[i]) * self.keep;
            *v = self.soft[i] * self.gains[i];
        }
        let out: f32 = v
            .iter()
            .enumerate()
            .map(|(i, v)| if i % 2 == 0 { *v } else { -*v })
            .sum();
        // A Hadamard matrix: everything goes everywhere, nothing gets louder.
        for half in [1, 2, 4] {
            for i in (0..LINES).filter(|i| i & half == 0) {
                (v[i], v[i + half]) = (v[i] + v[i + half], v[i] - v[i + half]);
            }
        }
        let share = 1.0 / (LINES as f32).sqrt();
        for (l, v) in self.lines.iter_mut().zip(v) {
            l.write(s * share + v * share);
        }
        out * AMOUNT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(rate: u32, seconds: f32) -> Vec<f32> {
        let mut r = Room::new(rate);
        (0..(rate as f32 * seconds) as usize)
            .map(|i| r.step(if i == 0 { 1.0 } else { 0.0 }))
            .collect()
    }
    fn db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32 + 1e-20).log10()
    }

    #[test]
    fn it_dies_away_smoothly_in_about_a_second() {
        for rate in [24_000u32, 44_100, 48_000] {
            let y = click(rate, 1.5);
            let at = |ms: usize| {
                let n = rate as usize / 1000;
                db(&y[ms * n..(ms + 60) * n])
            };
            let fall = at(200) - at(700); // half a second
            assert!((22.0..42.0).contains(&fall), "{rate}: {fall} dB");
            for ms in (150..1000).step_by(50) {
                assert!(
                    at(ms + 50) < at(ms) + 1.0,
                    "{rate}: louder again at {ms} ms"
                );
            }
        }
    }

    #[test]
    fn it_never_grows_and_is_silent_when_cleared() {
        let mut r = Room::new(48_000);
        let loudest = (0..480_000)
            .map(|i| r.step(if (i / 60) % 2 == 0 { 0.5 } else { -0.5 }).abs())
            .fold(0.0, f32::max);
        assert!(loudest < 1.5, "{loudest}");
        r.clear();
        assert_eq!(r.step(0.0), 0.0);
    }
}
