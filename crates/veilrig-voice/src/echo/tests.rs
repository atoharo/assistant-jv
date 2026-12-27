//! A simulated room: his voice comes back late, quieter, with a reverb, a little distorted and
//! with noise, and somebody else talks over it. Nothing here was measured on a real computer.

use super::*;

const RATE: usize = SAMPLE_RATE as usize;

/// Repeatable random numbers, -1.0 to 1.0.
struct Dice(u64);
impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % 20_001) as f32 / 10_000.0 - 1.0
    }
    fn between(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * (self.roll() + 1.0) / 2.0
    }
}

/// Something with the rhythm and the colours of speech: vowels with formants, hisses, gaps.
fn speech(secs: f32, pitch: f32, seed: u64) -> Vec<f32> {
    let mut d = Dice(seed);
    let mut out = vec![];
    while out.len() < (secs * RATE as f32) as usize {
        let n = (d.between(0.09, 0.26) * RATE as f32) as usize;
        let loud = d.between(0.25, 1.0);
        let (f1, f2) = (d.between(300.0, 850.0), d.between(900.0, 2400.0));
        let hz = pitch * d.between(0.85, 1.2);
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let shape = (std::f32::consts::PI * i as f32 / n as f32).sin().sqrt();
            let v: f32 = (1..40)
                .map(|k| k as f32 * hz)
                .take_while(|f| *f < 5_000.0)
                .map(|f| {
                    let near = |c: f32, w: f32| 1.0 / (1.0 + ((f - c) / w).powi(2));
                    (near(f1, 90.0) + 0.5 * near(f2, 130.0) + 0.02)
                        * (std::f32::consts::TAU * f * t).sin()
                })
                .sum();
            out.push(0.5 * loud * shape * v);
        }
        if d.roll() > 0.0 {
            let n = (d.between(0.04, 0.1) * RATE as f32) as usize;
            let mut last = 0.0;
            for _ in 0..n {
                let x = d.roll();
                out.push(0.2 * loud * (x - last)); // bright, like an "s"
                last = x;
            }
        }
        let gap = if d.roll() > 0.7 { 0.35 } else { 0.03 };
        out.resize(out.len() + (gap * RATE as f32) as usize, 0.0);
    }
    out.truncate((secs * RATE as f32) as usize);
    to_level(&mut out, -20.0);
    out
}

/// Loudness in dB of the parts that are not silent.
fn to_level(x: &mut [f32], want: f32) {
    let loud: Vec<f32> = x
        .chunks(320)
        .map(|c| c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32)
        .filter(|p| *p > 1e-6)
        .collect();
    let now = db(loud.iter().sum::<f32>() / loud.len().max(1) as f32);
    let k = 10f32.powf((want - now) / 20.0);
    x.iter_mut().for_each(|s| *s *= k);
}

/// Loudspeaker and room: slightly distorted, `echo_db` quieter, late, and with a reverb of 0.3 s.
fn room(x: &[f32], delay_ms: usize, echo_db: f32, seed: u64) -> Vec<f32> {
    let mut d = Dice(seed);
    let taps: Vec<(usize, f32)> = std::iter::once((0, 1.0))
        .chain((0..60).map(|_| {
            let t = d.between(0.002, 0.25);
            (
                (t * RATE as f32) as usize,
                0.35 * d.roll() * (-t / 0.045).exp(),
            )
        }))
        .collect();
    let late = delay_ms * RATE / 1000;
    let k = 10f32.powf(echo_db / 20.0);
    let mut out = vec![0.0; x.len()];
    for (at, g) in taps {
        for i in late + at..x.len() {
            let s = x[i - late - at];
            out[i] += k * g * (1.6 * s).tanh() / 1.6;
        }
    }
    out
}

struct Scene {
    him: Vec<f32>,
    delay_ms: usize,
    /// How much quieter he is in the microphone than he was played.
    echo_db: f32,
    noise_db: f32,
    /// Someone else: sound at the microphone, and when it begins (s).
    other: Option<(Vec<f32>, f32)>,
}

/// When he would have been paused, in seconds. After each time he starts to learn it was nothing.
fn pauses(s: &Scene, seed: u64) -> Vec<f32> {
    let mut mic = room(&s.him, s.delay_ms, s.echo_db, seed);
    let mut d = Dice(seed + 77);
    let hiss = 10f32.powf(s.noise_db / 20.0) * 1.73;
    mic.iter_mut().for_each(|x| *x += hiss * d.roll());
    if let Some((o, at)) = &s.other {
        let at = (at * RATE as f32) as usize;
        for (m, o) in mic[at..].iter_mut().zip(o) {
            *m += o;
        }
    }
    let t0 = Instant::now();
    let mut g = Overhear::default();
    let mut player = LevelMeter::new(SAMPLE_RATE);
    let mut out = vec![];
    // The room before he begins.
    let quiet: Vec<i16> = (0..RATE * 2)
        .map(|_| (hiss * d.roll() * 32767.0) as i16)
        .collect();
    for (i, c) in quiet.chunks(320).enumerate() {
        let now = t0 + Duration::from_millis(20 * i as u64);
        g.microphone(c, now, false, false);
    }
    let t0 = t0 + Duration::from_secs(2);
    for (i, (p, m)) in s.him.chunks(320).zip(mic.chunks(320)).enumerate() {
        let now = t0 + Duration::from_millis(20 * i as u64);
        let mut played = vec![];
        for x in p {
            if let Some(l) = player.push(*x) {
                played.push((now + HOP * played.len() as u32, l));
            }
        }
        g.played(&played);
        let m: Vec<i16> = m
            .iter()
            .map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        // Sound cards and a busy computer deliver a little late, never early.
        let late = Duration::from_millis((d.roll().abs() * 12.0) as u64);
        if g.microphone(&m, now + late, true, true) {
            out.push(i as f32 * 0.02);
            g.false_alarm(now);
            g.start();
        }
    }
    out
}

/// One row per level: name, how many were noticed (0 to 1), false pauses per minute.
fn report(
    levels: &[f32],
    delays: &[usize],
    him: &dyn Fn(u64) -> Vec<f32>,
    her: &dyn Fn(u64) -> Vec<f32>,
) -> Vec<(String, f32, f32)> {
    let mut rows = vec![];
    for &echo_db in levels {
        let (mut wrong, mut secs) = (0, 0.0);
        for (k, &delay_ms) in delays.iter().enumerate() {
            for more in 0..3 {
                let s = Scene {
                    him: him(k as u64 + 1 + 7 * more),
                    delay_ms,
                    echo_db,
                    noise_db: -58.0,
                    other: None,
                };
                wrong += pauses(&s, k as u64 + 5 + 9 * more).len();
                secs += s.him.len() as f32 / RATE as f32;
            }
        }
        let per_minute = wrong as f32 / secs * 60.0;
        for over in [-6.0, 0.0, 6.0, 12.0] {
            // Compared with his voice as it arrives, but never quieter than a person at a laptop.
            let level: f32 = (-20.0 + echo_db + over).max(-38.0);
            let (mut late, mut n) = (vec![], 0);
            for (k, &delay_ms) in delays.iter().enumerate() {
                let him = him(k as u64 + 1);
                for at in [4.0, 6.5, 9.0] {
                    let mut o = her(k as u64 + (at * 10.0) as u64);
                    to_level(&mut o, level);
                    let s = Scene {
                        him: him.clone(),
                        delay_ms,
                        echo_db,
                        noise_db: -58.0,
                        other: Some((o, at)),
                    };
                    n += 1;
                    late.extend(
                        pauses(&s, k as u64 + 5)
                            .into_iter()
                            .find(|t| *t >= at && *t < at + 1.5)
                            .map(|t| (t - at) * 1000.0),
                    );
                }
            }
            late.sort_by(f32::total_cmp);
            let found = late.len() as f32 / n as f32;
            let median = late.get(late.len() / 2).copied().unwrap_or(f32::NAN);
            println!(
                "echo {echo_db:>4} dB, talker {over:>3} dB over it ({level} dBFS): noticed {:>3.0}% within 1.5 s, median {median:.0} ms, slowest {:.0} ms; false pauses {per_minute:.1}/min",
                found * 100.0,
                late.last().copied().unwrap_or(f32::NAN),
            );
            rows.push((format!("{echo_db}/{over}"), found, per_minute));
        }
    }
    rows
}

#[test]
fn somebody_else_is_noticed_and_his_own_echo_is_not() {
    let rows = report(
        &[-40.0, -10.0],
        &[30, 250],
        &|k| speech(11.0, 105.0, k * 31),
        &|k| speech(2.0, 190.0, k * 17 + 3),
    );
    for (name, found, per_minute) in rows {
        assert!(
            per_minute <= 2.0,
            "{name}: {per_minute} false pauses a minute"
        );
        let over: f32 = name.split_once('/').unwrap().1.parse().unwrap();
        if over >= 6.0 {
            assert!(found >= 0.9, "{name}: noticed only {found}");
        }
    }
}

/// `JV_HIM=<wav of his voice> JV_HER=<wav of somebody> cargo test -p veilrig-voice echo:: -- --ignored --nocapture`
#[test]
#[ignore = "needs recordings"]
fn the_same_with_recorded_voices() {
    let load = |v: &str| -> Vec<Vec<f32>> {
        std::env::var(v)
            .expect(v)
            .split(',')
            .map(|p| {
                let pcm = veilrig_core::audio::Pcm::from_wav(&std::fs::read(p).unwrap())
                    .unwrap()
                    .resample(SAMPLE_RATE);
                let mut x: Vec<f32> = pcm
                    .samples
                    .iter()
                    .map(|s| f32::from(*s) / 32768.0)
                    .collect();
                to_level(&mut x, -20.0);
                // From where the talking begins.
                let first = x.iter().position(|s| s.abs() > 0.02).unwrap_or(0);
                x.drain(..first);
                x
            })
            .collect()
    };
    let (him, her) = (load("JV_HIM"), load("JV_HER"));
    report(
        &[-40.0, -20.0, -10.0, -3.0, 3.0],
        &[30, 80, 150, 250],
        &|k| {
            let x = &him[k as usize % him.len()];
            x.iter()
                .cycle()
                .skip(k as usize * 9_000)
                .take(14 * RATE)
                .copied()
                .collect()
        },
        &|k| {
            her[k as usize % her.len()]
                .iter()
                .take(2 * RATE)
                .copied()
                .collect()
        },
    );
}

#[test]
fn a_false_alarm_raises_the_bar_for_a_while() {
    let t = Instant::now();
    let mut g = Overhear::default();
    assert_eq!(g.distrust_at(t), 0.0);
    g.false_alarm(t);
    g.false_alarm(t);
    assert!((g.distrust_at(t) - 2.0 * DISTRUST).abs() < 0.01);
    assert!(g.distrust_at(t + 3 * FORGIVE) < 1.0);
}

#[test]
fn an_uneven_clock_becomes_even() {
    let t = Instant::now();
    let mut c = Clock::default();
    let at = |ms| t + Duration::from_millis(ms);
    let ticks: Vec<Instant> = [0, 10, 170, 171, 172, 173, 60, 70]
        .into_iter()
        .map(|ms| c.tick(at(ms)))
        .collect();
    // A busy moment delivers four pieces at once: they belong to their own times.
    assert!(ticks[2] < at(22) && ticks[5] < at(53));
    // After a real gap the clock starts again.
    assert_eq!(c.tick(at(5_000)), at(5_000));
}
