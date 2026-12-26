//! The sound of the voice: a small streaming effect that puts the speaker inside a metal can,
//! and loudness control.
//!
//! The effect is a port of the approved setting (band 380-4000 Hz, tube 0.6, resonance 0.7,
//! tail 0.26). It is linear and carries its state from block to block, so the output does not
//! depend on how the input is cut up.

use std::f64::consts::PI;

/// The only sample rate the effect is tuned for (the voice model's own rate).
pub const RATE: u32 = 24_000;

/// The dense 90 ms noise tail (2160 samples). A fixed table: the same seeded noise as the
/// approved sample, so the can always sounds identical.
static TAIL: &[u8] = include_bytes!("data/can_ir.f32");

pub(crate) fn table(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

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

/// Feedback comb `y[n] = (1 - fb) x[n] + fb y[n - d]`.
#[derive(Clone, Debug)]
struct Comb {
    line: Vec<f64>,
    at: usize,
    fb: f64,
}

impl Comb {
    fn new(delay: usize, fb: f64) -> Self {
        Self {
            line: vec![0.0; delay],
            at: 0,
            fb,
        }
    }

    #[inline]
    fn step(&mut self, x: f64) -> f64 {
        let y = (1.0 - self.fb) * x + self.fb * self.line[self.at];
        self.line[self.at] = y;
        self.at = (self.at + 1) % self.line.len();
        y
    }
}

/// How much of the sound goes through the metal tube.
const TUBE: f64 = 0.6;
const TAIL_GAIN: f32 = 0.26;
const RESONANCE: [f64; 2] = [0.7, 0.7 * 0.9];

/// The "inside a metal can" effect. Feed it blocks of any size.
#[derive(Clone, Debug)]
pub struct Can {
    band: [Biquad; 2],
    combs: [Comb; 3],
    peaks: [Biquad; 2],
    /// The tail's impulse response, reversed so the convolution is a plain dot product.
    tail: Vec<f32>,
    /// The last `tail.len() - 1` samples that went into the tail.
    history: Vec<f32>,
}

impl Default for Can {
    fn default() -> Self {
        Self::new()
    }
}

impl Can {
    pub fn new() -> Self {
        let mut tail = table(TAIL);
        tail.reverse();
        Self {
            // Butterworth band-pass, order 2, 380-4000 Hz at 24 kHz.
            band: [
                Biquad::new(
                    [
                        0.13227382587651798,
                        0.26454765175303596,
                        0.13227382587651798,
                    ],
                    [-0.7258511520153795, 0.30977598489488556],
                ),
                Biquad::new([1.0, -2.0, 1.0], [-1.8623330858148814, 0.8730908288453184]),
            ],
            // 2.3, 3.7 and 5.3 ms: far too short to be heard as an echo.
            combs: [
                Comb::new(55, 0.55),
                Comb::new(88, 0.50),
                Comb::new(127, 0.45),
            ],
            // Resonances at 950 Hz (Q 3) and 2300 Hz (Q 3.5).
            peaks: [
                Biquad::new(
                    [0.039823629159862484, 0.0, -0.039823629159862484],
                    [-1.861265234776633, 0.920352741680275],
                ),
                Biquad::new(
                    [0.07938685905382248, 0.0, -0.07938685905382248],
                    [-1.5174027980866314, 0.841226281892355],
                ),
            ],
            history: vec![0.0; tail.len() - 1],
            tail,
        }
    }

    /// Process one block in place.
    pub fn process(&mut self, block: &mut [f32]) {
        for s in block.iter_mut() {
            let mut y = *s as f64;
            for f in &mut self.band {
                y = f.step(y);
            }
            let tube: f64 = self.combs.iter_mut().map(|c| c.step(y)).sum::<f64>() / 3.0 * 2.2;
            y = (1.0 - TUBE) * y + TUBE * tube;
            for (f, g) in self.peaks.iter_mut().zip(RESONANCE) {
                y += g * f.step(y);
            }
            *s = y as f32;
        }
        let keep = self.history.len();
        let mut line = std::mem::take(&mut self.history);
        line.extend_from_slice(block);
        for (i, s) in block.iter_mut().enumerate() {
            *s += TAIL_GAIN * dot(&line[i..i + self.tail.len()], &self.tail);
        }
        line.drain(..line.len() - keep);
        self.history = line;
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (a8, ar) = a.as_chunks::<8>();
    let (b8, br) = b.as_chunks::<8>();
    let mut acc = [0f32; 8];
    for (x, y) in a8.iter().zip(b8) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    acc.iter().sum::<f32>() + ar.iter().zip(br).map(|(x, y)| x * y).sum::<f32>()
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
    fn effect_is_the_approved_one() {
        // The Python original's answer to a single click; the effect is linear, so an equal
        // answer means an equal sound for every input.
        let want = table(include_bytes!("data/can_response.f32"));
        let mut got = vec![0f32; want.len()];
        got[0] = 1.0;
        Can::new().process(&mut got);
        let worst = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 2e-6, "largest difference {worst}");
    }

    #[test]
    fn effect_does_not_depend_on_block_size() {
        let x = noise(9000);
        let mut whole = x.clone();
        Can::new().process(&mut whole);
        for size in [1usize, 7, 480, 2159, 2160, 5000] {
            let mut cut = x.clone();
            let mut can = Can::new();
            cut.chunks_mut(size).for_each(|b| can.process(b));
            for (a, b) in cut.iter().zip(&whole) {
                assert!((a - b).abs() < 1e-6, "block size {size}");
            }
        }
    }

    #[test]
    fn tail_is_dense_and_short_not_an_echo() {
        let mut y = vec![0f32; 12_000];
        y[0] = 1.0;
        Can::new().process(&mut y);
        let energy = |a: usize, b: usize| y[a..b].iter().map(|s| s * s).sum::<f32>();
        // Falls steadily: no later 5 ms stretch is louder than the one 10 ms before it.
        for k in 3..18 {
            assert!(energy(k * 120, k * 120 + 120) < 1.6 * energy(k * 120 - 240, k * 120 - 120));
        }
        assert!(
            energy(4800, 12_000) < 1e-8 * energy(0, 4800),
            "gone after 200 ms"
        );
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
