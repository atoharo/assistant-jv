//! Tidying one spoken sentence before the effect: cut the silence around it, close the tiny
//! stops inside it, set its level, and end it softly. The pitch is never touched.

use crate::dsp::Biquad;

const RATE: usize = 24_000;
/// Level every sentence is brought to before the effect.
const SPEECH_RMS: f32 = 0.08;
const AUDIBLE: f32 = 0.012;

/// Give the raw model output the tone of the approved voice.
///
/// The model file we ship and the one the approved sample was made with are two exports of the
/// same voice: same words, same timing, same pitch, but ours has a constant offset while it
/// speaks and is about 4 dB duller above 1.3 kHz. A gentle high shelf (+3.77 dB) and a 24 Hz
/// high-pass bring the spectrum back to within 1 dB (measured over six sentences).
pub fn restore_tone(x: &mut [f32]) {
    let mut offset = Biquad::new(
        [0.9955669720139093, -1.9911339440278186, 0.9955669720139093],
        [-1.9911142921941445, 0.9911535958614927],
    );
    let mut shelf = Biquad::new(
        [1.455651158943089, -2.20448951790793, 0.852640707795415],
        [-1.4107062174019804, 0.5145085662325543],
    );
    for s in x {
        *s = shelf.step(offset.step(*s as f64)) as f32;
    }
}

/// Cut the silence before and after the speech.
pub fn trim(x: &[f32]) -> &[f32] {
    let first = x.iter().position(|s| s.abs() > AUDIBLE);
    let last = x.iter().rposition(|s| s.abs() > AUDIBLE);
    match (first, last) {
        (Some(a), Some(b)) => &x[a.saturating_sub(200)..(b + 900).min(x.len())],
        _ => &[],
    }
}

/// The length a silence of `ms` inside a sentence is shortened to.
fn kept_ms(ms: f32) -> f32 {
    if ms > 150.0 {
        ms.min(240.0)
    } else {
        (ms * 0.6).clamp(16.0, 50.0)
    }
}

/// Shorten the silences inside a sentence: the small stops that make a voice sound halting
/// almost close, a real pause at a comma stays (up to 240 ms). Joins are cross-faded.
pub fn close_gaps(x: &[f32]) -> Vec<f32> {
    let (hop, win, fade) = (RATE / 500, RATE / 125, RATE / 200);
    if x.len() < win + hop * 12 {
        return x.to_vec();
    }
    let db: Vec<f32> = (0..x.len() - win)
        .step_by(hop)
        .map(|i| {
            let e = x[i..i + win].iter().map(|s| s * s).sum::<f32>() / win as f32;
            10.0 * (e + 1e-10).log10()
        })
        .collect();
    let limit = percentile(&db, 95.0) - 24.0;
    let mut out: Vec<f32> = Vec::with_capacity(x.len());
    let mut from = 0;
    let mut start = None;
    for i in 0..=db.len() {
        let quiet = i < db.len() && db[i] < limit;
        match (quiet, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                start = None;
                if s <= 5 || i + 5 >= db.len() || (i - s) * 2 < 16 {
                    continue;
                }
                let (a, b) = (s * hop, i * hop);
                let keep = (kept_ms((b - a) as f32 / RATE as f32 * 1000.0) / 1000.0 * RATE as f32)
                    as usize;
                if b - a < keep + 2 * fade {
                    continue;
                }
                join(&mut out, &x[from..a + keep / 2], fade);
                from = b - (keep - keep / 2);
            }
            _ => {}
        }
    }
    join(&mut out, &x[from..], fade);
    out
}

fn join(out: &mut Vec<f32>, next: &[f32], fade: usize) {
    let n = fade.min(out.len()).min(next.len());
    let at = out.len() - n;
    for i in 0..n {
        let w = i as f32 / n as f32;
        out[at + i] = out[at + i] * (1.0 - w) + next[i] * w;
    }
    out.extend_from_slice(&next[n..]);
}

/// Level, and a 12 ms fade at the end (3 ms at the start) so no edge clicks.
pub fn finish(x: &mut [f32]) {
    if x.is_empty() {
        return;
    }
    let rms = (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
    if rms > 1e-6 {
        x.iter_mut().for_each(|s| *s *= SPEECH_RMS / rms);
    }
    let len = x.len();
    let out = (RATE * 12 / 1000).min(len);
    for i in 0..out {
        x[len - 1 - i] *= i as f32 / out as f32;
    }
    let into = (RATE * 3 / 1000).min(len);
    for (i, s) in x[..into].iter_mut().enumerate() {
        *s *= i as f32 / into as f32;
    }
}

/// Linear-interpolated percentile (`p` from 0 to 100).
pub fn percentile(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let at = p / 100.0 * (s.len() - 1) as f32;
    let i = at as usize;
    s[i] + (s[(i + 1).min(s.len() - 1)] - s[i]) * (at - i as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(ms: usize) -> Vec<f32> {
        (0..RATE * ms / 1000)
            .map(|i| 0.3 * (i as f32 * 0.0314).sin())
            .collect()
    }

    fn longest_silence_ms(x: &[f32]) -> usize {
        let (mut best, mut run) = (0, 0);
        for s in x {
            run = if s.abs() < 1e-3 { run + 1 } else { 0 };
            best = best.max(run);
        }
        best * 1000 / RATE
    }

    #[test]
    fn small_stops_close_and_comma_pauses_stay() {
        for (gap, low, high) in [
            (60, 15, 45),
            (120, 35, 60),
            (200, 170, 205),
            (600, 200, 250),
        ] {
            let mut x = tone(300);
            x.extend(vec![0.0; RATE * gap / 1000]);
            x.extend(tone(300));
            let ms = longest_silence_ms(&close_gaps(&x));
            assert!((low..=high).contains(&ms), "{gap} ms became {ms} ms");
        }
        let plain = tone(400);
        assert_eq!(
            close_gaps(&plain),
            plain,
            "nothing to close, nothing changed"
        );
        assert_eq!(close_gaps(&[0.1; 50]).len(), 50);
    }

    #[test]
    fn tone_loses_the_offset_and_gains_brightness() {
        let gain = |hz: f32| {
            let wave = |i: usize| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin();
            let mut x: Vec<f32> = (0..RATE).map(|i| 0.1 * wave(i) + 0.03).collect();
            restore_tone(&mut x);
            let half = &x[RATE / 2..];
            let mean = half.iter().sum::<f32>() / half.len() as f32;
            assert!(mean.abs() < 1e-3, "offset left: {mean}");
            let rms = (half.iter().map(|s| s * s).sum::<f32>() / half.len() as f32).sqrt();
            20.0 * (rms / (0.1 / 2f32.sqrt())).log10()
        };
        assert!(gain(150.0).abs() < 0.3, "{}", gain(150.0));
        assert!((gain(5000.0) - 3.77).abs() < 0.3, "{}", gain(5000.0));
    }

    #[test]
    fn trims_levels_and_fades() {
        let mut x = vec![0.0; 9000];
        x.extend(tone(300));
        x.extend(vec![0.0; 9000]);
        let t = trim(&x);
        assert!(t.len() < 9000 && t.len() > 7200);
        let mut v = t.to_vec();
        finish(&mut v);
        assert_eq!(*v.last().unwrap(), 0.0);
        assert_eq!(v[0], 0.0);
        assert!(trim(&[0.0; 100]).is_empty());
        finish(&mut []);
    }
}
