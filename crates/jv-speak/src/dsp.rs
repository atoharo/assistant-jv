//! The sound of the voice: what makes it a little more than human, and loudness control.
//!
//! No room, echo or reverberation: nothing is heard after the voice stops. What is left is a very
//! even, close and exact voice, with two faint copies of itself a hair higher and lower.

use std::f64::consts::PI;

/// The only sample rate the effect is tuned for (the voice model's own rate).
pub const RATE: u32 = 24_000;

/// One second-order filter section (transposed direct form II, `a0 == 1`).
#[derive(Clone, Debug)]
pub(crate) struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    pub const fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self { b, a, z: [0.0; 2] }
    }

    #[inline]
    pub fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// A copy of the voice that is a few hundredths of a semitone off. Two read heads glide through a
/// very short delay and take turns, so the copy stays within [`GLIDE_MS`] of the voice: it melts
/// into it and is never heard as an echo.
#[derive(Clone, Debug)]
struct Copy {
    line: Vec<f32>,
    at: usize,
    phase: f64,
    step: f64,
}

const GLIDE_MS: f64 = 9.0;

impl Copy {
    fn new(cents: f64) -> Self {
        let n = (GLIDE_MS * RATE as f64 / 1000.0) as usize;
        Self {
            line: vec![0.0; n + 4],
            at: 0,
            phase: 0.0,
            step: (1.0 - 2f64.powf(cents / 1200.0)) / n as f64,
        }
    }

    #[inline]
    fn step(&mut self, x: f32) -> f32 {
        let len = self.line.len();
        self.line[self.at] = x;
        let head = |phase: f64| {
            let d = phase * (len - 4) as f64;
            let (i, f) = (d as usize, d.fract() as f32);
            let a = self.line[(self.at + len - i) % len];
            let b = self.line[(self.at + len - i - 1) % len];
            // Each head is silent where it jumps back.
            (a + (b - a) * f) * (PI * phase).sin().powi(2) as f32
        };
        let y = head(self.phase) + head((self.phase + 0.5).fract());
        self.phase = (self.phase + self.step).rem_euclid(1.0);
        self.at = (self.at + 1) % len;
        y
    }
}

/// How loud the copies are next to the voice.
const COPIES: f32 = 0.30;
/// Above this level the voice is held back, so that every word is equally present.
const HOLD: f32 = 0.10;
const HOLD_RATIO: f32 = 3.0;

/// The effect. Feed it blocks of any size; it is over [`GLIDE_MS`] after the voice.
#[derive(Clone, Debug)]
pub struct Exact {
    low: Biquad,
    clear: Biquad,
    level: f32,
    copies: [Copy; 2],
}

impl Default for Exact {
    fn default() -> Self {
        Self::new()
    }
}

impl Exact {
    pub fn new() -> Self {
        Self {
            low: high_pass(85.0),
            clear: peak(3_000.0, 0.9, 2.5),
            level: 0.0,
            copies: [Copy::new(9.0), Copy::new(-9.0)],
        }
    }

    pub fn process(&mut self, block: &mut [f32]) {
        let glide = |ms: f32| 1.0 - (-1000.0 / (ms * RATE as f32)).exp();
        let (up, down) = (glide(4.0), glide(70.0));
        for s in block {
            let x = self.clear.step(self.low.step(*s as f64)) as f32;
            let k = if x.abs() > self.level { up } else { down };
            self.level += (x.abs() - self.level) * k;
            let hold = (self.level / HOLD).max(1.0).powf(1.0 / HOLD_RATIO - 1.0);
            let x = x * hold;
            let [a, b] = &mut self.copies;
            *s = x + COPIES * (a.step(x) + b.step(x));
        }
    }
}

/// Second order, no bump.
fn high_pass(hz: f64) -> Biquad {
    let w = 2.0 * PI * hz / RATE as f64;
    let (c, al) = (w.cos(), w.sin() / 2f64.sqrt());
    let a0 = 1.0 + al;
    let b = (1.0 + c) / 2.0 / a0;
    Biquad::new([b, -2.0 * b, b], [-2.0 * c / a0, (1.0 - al) / a0])
}

fn peak(hz: f64, q: f64, db: f64) -> Biquad {
    let g = 10f64.powf(db / 40.0);
    let w = 2.0 * PI * hz / RATE as f64;
    let (c, al) = (w.cos(), w.sin() / (2.0 * q));
    let a0 = 1.0 + al / g;
    Biquad::new(
        [(1.0 + al * g) / a0, -2.0 * c / a0, (1.0 - al * g) / a0],
        [-2.0 * c / a0, (1.0 - al / g) / a0],
    )
}

/// Loudness the voice is brought to.
pub const TARGET_LUFS: f64 = -16.0;
/// Highest sample value, -1.5 dBFS.
pub const CEILING: f32 = 0.841_395_1;

/// The two K-weighting filters of ITU-R BS.1770 for any sample rate.
fn k_weighting(rate: f64) -> [Biquad; 2] {
    // High shelf.
    let (f0, gain, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
    let k = (PI * f0 / rate).tan();
    let vh = 10f64.powf(gain / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad::new(
        [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    );
    // High pass.
    let (f0, q) = (38.13547087602444, 0.5003270373238773);
    let k = (PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let pass = Biquad::new(
        [1.0, -2.0, 1.0],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    );
    [shelf, pass]
}

/// Gated loudness in LUFS (ITU-R BS.1770). `None` for silence.
pub fn loudness(x: &[f32], rate: u32) -> Option<f64> {
    let mut f = k_weighting(rate as f64);
    let sq: Vec<f64> = x
        .iter()
        .map(|s| {
            let shelved = f[0].step(*s as f64);
            let y = f[1].step(shelved);
            y * y
        })
        .collect();
    if sq.is_empty() {
        return None;
    }
    let win = (rate as usize * 2 / 5).min(sq.len());
    let hop = (rate as usize / 10).max(1);
    let blocks: Vec<f64> = (0..=sq.len() - win)
        .step_by(hop)
        .map(|i| sq[i..i + win].iter().sum::<f64>() / win as f64)
        .collect();
    let lufs = |p: f64| -0.691 + 10.0 * p.max(1e-12).log10();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let loud: Vec<f64> = blocks.into_iter().filter(|p| lufs(*p) > -70.0).collect();
    if loud.is_empty() {
        return None;
    }
    let gate = lufs(mean(&loud)) - 10.0;
    let gated: Vec<f64> = loud.into_iter().filter(|p| lufs(*p) > gate).collect();
    Some(lufs(mean(&gated)))
}

/// Bring `x` to [`TARGET_LUFS`], never above [`CEILING`]. Peaks are held back by a gain that
/// changes smoothly over 10 ms, so nothing clips and nothing clicks.
pub fn level_out(x: &mut [f32], rate: u32) {
    let Some(now) = loudness(x, rate) else {
        return;
    };
    // At most +40 dB: near-silence is not blown up into noise.
    let gain = 10f64.powf(((TARGET_LUFS - now) / 20.0).min(2.0)) as f32;
    x.iter_mut().for_each(|s| *s *= gain);
    limit(x, rate, CEILING);
}

fn limit(x: &mut [f32], rate: u32, ceiling: f32) {
    if x.iter().all(|s| s.abs() <= ceiling) {
        return;
    }
    let half = (rate as usize / 200).max(1);
    let need: Vec<f32> = x
        .iter()
        .map(|s| (ceiling / s.abs().max(1e-9)).min(1.0))
        .collect();
    // The lowest gain needed within +-half, then the average of that over the same window: the
    // result is smooth and never above the gain any sample needs.
    let mut low = vec![1f32; x.len()];
    for (i, g) in need.iter().enumerate().filter(|(_, g)| **g < 1.0) {
        let (a, b) = (i.saturating_sub(half), (i + half + 1).min(x.len()));
        low[a..b].iter_mut().for_each(|l| *l = l.min(*g));
    }
    let at = |i: isize| low[i.clamp(0, low.len() as isize - 1) as usize] as f64;
    let (h, n) = (half as isize, (2 * half + 1) as f64);
    let mut sum: f64 = (-h..=h).map(at).sum();
    for (i, s) in x.iter_mut().enumerate() {
        *s = (*s * (sum / n) as f32).clamp(-ceiling, ceiling);
        sum += at(i as isize + h + 1) - at(i as isize - h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x2545_f491u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
            .collect()
    }

    #[test]
    fn effect_does_not_depend_on_block_size() {
        let x = noise(9000);
        let mut whole = x.clone();
        Exact::new().process(&mut whole);
        for size in [1usize, 7, 480, 5000] {
            let mut cut = x.clone();
            let mut e = Exact::new();
            cut.chunks_mut(size).for_each(|b| e.process(b));
            assert_eq!(cut, whole, "block size {size}");
        }
    }

    #[test]
    fn there_is_no_echo_and_no_room() {
        let mut y = noise(12_000);
        y.resize(24_000, 0.0);
        Exact::new().process(&mut y);
        let top = |a: usize, b: usize| y[a..b].iter().fold(0f32, |m, s| m.max(s.abs()));
        // 30 ms after the voice stops there is nothing left (-60 dB, the end of the bass filter).
        assert!(top(12_720, 24_000) < 1e-3 * top(6_000, 12_000));
    }

    #[test]
    fn loud_and_soft_words_come_closer_together() {
        let level = |gain: f32| {
            let mut x: Vec<f32> = noise(24_000).iter().map(|s| s * gain).collect();
            Exact::new().process(&mut x);
            (x[12_000..].iter().map(|s| s * s).sum::<f32>() / 12_000.0).sqrt()
        };
        let apart = level(2.0) / level(1.0);
        assert!((1.05..1.8).contains(&apart), "{apart}");
    }

    #[test]
    fn loudness_matches_the_standard() {
        // BS.1770: a 0 dBFS 997 Hz sine on one channel reads -3.01 LUFS.
        let x: Vec<f32> = (0..72_000)
            .map(|i| (2.0 * PI * 997.0 * i as f64 / 24_000.0).sin() as f32)
            .collect();
        let l = loudness(&x, 24_000).unwrap();
        assert!((l + 3.01).abs() < 0.1, "{l}");
        assert!(loudness(&[0.0; 5000], 24_000).is_none());
        assert!(loudness(&[], 24_000).is_none());
    }

    #[test]
    fn level_out_hits_the_target_and_keeps_the_ceiling() {
        let mut x = noise(48_000);
        level_out(&mut x, 24_000);
        assert!((loudness(&x, 24_000).unwrap() - TARGET_LUFS).abs() < 0.3);
        // A sound with huge peaks is held at the ceiling, without a jump in gain.
        let mut spiky: Vec<f32> = noise(48_000).iter().map(|s| s * 0.05).collect();
        for i in (2000..48_000).step_by(4000) {
            spiky[i] = 0.9;
        }
        level_out(&mut spiky, 24_000);
        assert!(spiky.iter().all(|s| s.abs() <= CEILING));
        let mut quiet = vec![0f32; 100];
        level_out(&mut quiet, 24_000);
        assert!(quiet.iter().all(|s| *s == 0.0));
    }
}
