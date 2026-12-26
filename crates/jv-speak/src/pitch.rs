//! A fast pitch tracker (Boersma's autocorrelation method with path finding) and the question we
//! ask of every take: does the sentence end low, without a word going up at its end?

use crate::shape::percentile;

/// Pitch is followed from 65 to 280 Hz, every 5 ms.
const FLOOR: f32 = 65.0;
const CEILING: f32 = 280.0;
const STEP_S: f32 = 0.005;
const DECIMATE: usize = 3;
const VOICING: f32 = 0.5;
const SILENCE: f32 = 0.03;
const OCTAVE_COST: f32 = 0.01;
const JUMP_COST: f32 = 0.9;
const VOICE_COST: f32 = 0.14;

/// Pitch per 5 ms frame in semitones above 100 Hz; `None` where nothing is voiced.
/// `x` is 24 kHz.
pub fn track(x: &[f32]) -> Vec<Option<f32>> {
    let rate = 24_000.0 / DECIMATE as f32;
    let x = decimate(x);
    let win = (3.0 / FLOOR * rate) as usize;
    if x.len() <= win {
        return vec![];
    }
    let hann: Vec<f32> = (0..win)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 0.5) / win as f32).cos())
        .collect();
    let (lo, hi) = ((rate / CEILING) as usize, (rate / FLOOR).ceil() as usize);
    let corr = |v: &[f32], lag: usize| -> f32 {
        v[..v.len() - lag]
            .iter()
            .zip(&v[lag..])
            .map(|(a, b)| a * b)
            .sum()
    };
    let wcorr: Vec<f32> = (0..=hi + 1).map(|l| corr(&hann, l)).collect();
    let peak = x.iter().fold(0f32, |m, s| m.max(s.abs())).max(1e-9);
    let hop = STEP_S * rate;
    let frames = ((x.len() - win) as f32 / hop) as usize + 1;

    // Candidates per frame: (frequency, strength); the first is "not voiced" (frequency 0).
    let mut cands: Vec<Vec<(f32, f32)>> = Vec::with_capacity(frames);
    let mut buf = vec![0f32; win];
    for f in 0..frames {
        let at = (f as f32 * hop) as usize;
        let seg = &x[at..at + win];
        let mean = seg.iter().sum::<f32>() / win as f32;
        let mut local = 0f32;
        for i in 0..win {
            let v = seg[i] - mean;
            local = local.max(v.abs());
            buf[i] = v * hann[i];
        }
        let unvoiced = VOICING + (2.0 - (local / peak) / (SILENCE / (1.0 + VOICING))).max(0.0);
        let mut c = vec![(0.0, unvoiced)];
        let r0 = corr(&buf, 0);
        if r0 > 1e-9 {
            let r: Vec<f32> = (0..=hi + 1)
                .map(|l| {
                    if l + 1 < lo {
                        0.0
                    } else {
                        corr(&buf, l) / r0 * wcorr[0] / wcorr[l]
                    }
                })
                .collect();
            for l in lo.max(1)..=hi {
                if r[l] > 0.3 && r[l] >= r[l - 1] && r[l] > r[l + 1] {
                    let (a, b, d) = (r[l - 1], r[l], r[l + 1]);
                    let shift = 0.5 * (a - d) / (a - 2.0 * b + d);
                    let freq = rate / (l as f32 + shift);
                    let top = (b - 0.25 * (a - d) * shift).min(1.0);
                    if (FLOOR..=CEILING).contains(&freq) {
                        c.push((freq, top + OCTAVE_COST * (freq / FLOOR).log2()));
                    }
                }
            }
        }
        cands.push(c);
    }

    // The best path through the candidates.
    let scale = 0.01 / STEP_S;
    let cost = |a: f32, b: f32| match (a > 0.0, b > 0.0) {
        (true, true) => JUMP_COST * scale * (a / b).log2().abs(),
        (false, false) => 0.0,
        _ => VOICE_COST * scale,
    };
    let mut score: Vec<f32> = cands[0].iter().map(|c| c.1).collect();
    let mut back: Vec<Vec<usize>> = vec![vec![]];
    for f in 1..frames {
        let mut next = vec![];
        let mut from = vec![];
        for (freq, s) in &cands[f] {
            let (best, v) = cands[f - 1]
                .iter()
                .enumerate()
                .map(|(i, p)| (i, score[i] - cost(p.0, *freq)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .expect("every frame has the unvoiced candidate");
            next.push(v + s);
            from.push(best);
        }
        score = next;
        back.push(from);
    }
    let mut at = (0..score.len())
        .max_by(|a, b| score[*a].total_cmp(&score[*b]))
        .unwrap_or(0);
    let mut out = vec![None; frames];
    for f in (0..frames).rev() {
        let freq = cands[f][at].0;
        out[f] = (freq > 0.0).then(|| 12.0 * (freq / 100.0).log2());
        if f > 0 {
            at = back[f][at];
        }
    }
    out
}

/// Low-pass and keep every third sample (24 kHz to 8 kHz).
fn decimate(x: &[f32]) -> Vec<f32> {
    const HALF: isize = 24;
    let taps: Vec<f32> = (-HALF..=HALF)
        .map(|i| {
            let t = i as f32 / DECIMATE as f32;
            let sinc = if i == 0 {
                1.0
            } else {
                (std::f32::consts::PI * t).sin() / (std::f32::consts::PI * t)
            };
            let w = 0.5 + 0.5 * (std::f32::consts::PI * i as f32 / (HALF + 1) as f32).cos();
            sinc * w / DECIMATE as f32
        })
        .collect();
    (0..x.len())
        .step_by(DECIMATE)
        .map(|c| {
            taps.iter()
                .enumerate()
                .filter_map(|(k, t)| Some(t * x.get((c + k).checked_sub(HALF as usize)?)?))
                .sum()
        })
        .collect()
}

/// What we heard in one take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Melody {
    /// The end (last 70 ms voiced) against the middle of the sentence, in semitones.
    pub end: f32,
    /// Movement within the last voiced 125 ms, in semitones: positive goes up.
    pub last_step: f32,
    /// Stretches of voice that go up at their end.
    pub rises: usize,
    /// How lively the melody is (5th to 95th percentile), in semitones.
    pub range: f32,
}

impl Melody {
    pub fn of(x: &[f32]) -> Option<Self> {
        let t = track(x);
        let voiced: Vec<f32> = t.iter().flatten().copied().collect();
        if voiced.len() < 12 {
            return None;
        }
        let tail = |a: usize, b: usize| {
            let n = voiced.len();
            percentile(
                &voiced[n.saturating_sub(a)..n.saturating_sub(b).max(1)],
                50.0,
            )
        };
        let mut rises = 0;
        for run in t.split(|p| p.is_none()).filter(|r| r.len() >= 24) {
            let run: Vec<f32> = run.iter().flatten().copied().collect();
            let n = run.len();
            let up = percentile(&run[n - 4..], 50.0) - percentile(&run[n - 24..n - 16], 50.0);
            rises += usize::from(up > 0.9);
        }
        Some(Self {
            end: tail(14, 0) - percentile(&voiced, 50.0),
            last_step: tail(5, 0) - tail(25, 10),
            rises,
            range: percentile(&voiced, 95.0) - percentile(&voiced, 5.0),
        })
    }

    /// Ends low and calm.
    pub fn is_good(&self) -> bool {
        self.end < -3.0 && self.rises == 0 && self.last_step < 0.5
    }

    /// Lower is better.
    pub fn score(&self) -> f32 {
        self.end + 3.0 * self.rises as f32 + 2.0 * self.last_step.max(0.0) + 0.25 * self.range
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A buzzing voice-like tone whose pitch follows `points` (seconds, Hz).
    pub fn voice(points: &[(f32, f32)]) -> Vec<f32> {
        let total = points.last().unwrap().0;
        let mut phase = 0f32;
        (0..(total * 24_000.0) as usize)
            .map(|i| {
                let t = i as f32 / 24_000.0;
                let k = points
                    .iter()
                    .rposition(|p| p.0 <= t)
                    .unwrap()
                    .min(points.len() - 2);
                let (a, b) = (points[k], points[k + 1]);
                let f = a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0);
                phase += f / 24_000.0;
                (1..12)
                    .map(|h| (std::f32::consts::TAU * phase * h as f32).sin() / h as f32)
                    .sum::<f32>()
                    * 0.1
            })
            .collect()
    }

    #[test]
    fn follows_the_pitch() {
        for hz in [75.0, 110.0, 160.0, 250.0] {
            let t = track(&voice(&[(0.0, hz), (0.6, hz)]));
            let v: Vec<f32> = t.iter().flatten().copied().collect();
            assert!(
                v.len() > t.len() * 8 / 10,
                "{hz}: {} of {}",
                v.len(),
                t.len()
            );
            let got = 100.0 * 2f32.powf(percentile(&v, 50.0) / 12.0);
            assert!((got - hz).abs() < 1.0, "{hz} read as {got}");
        }
        assert!(track(&[0.0; 24_000]).iter().all(Option::is_none));
        assert!(track(&[]).is_empty());
    }

    #[test]
    fn low_ending_is_good_rising_or_flat_is_not() {
        let low = Melody::of(&voice(&[
            (0.0, 140.0),
            (0.7, 130.0),
            (1.1, 82.0),
            (1.3, 80.0),
        ]));
        assert!(low.unwrap().is_good(), "{low:?}");
        let up = Melody::of(&voice(&[(0.0, 130.0), (0.8, 110.0), (1.2, 170.0)])).unwrap();
        assert!(!up.is_good() && up.rises == 1, "{up:?}");
        let flat = Melody::of(&voice(&[(0.0, 120.0), (1.2, 120.0)])).unwrap();
        assert!(!flat.is_good() && flat.rises == 0, "{flat:?}");
        assert!(low.unwrap().score() < flat.score() && flat.score() < up.score());
        assert!(Melody::of(&[0.0; 9000]).is_none());
    }
}
