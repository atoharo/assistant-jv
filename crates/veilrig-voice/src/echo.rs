//! Is somebody talking over the assistant? On laptop speakers the microphone hears him too, so
//! sound alone says nothing. [`Overhear`] learns how loud his own voice comes back in each pitch
//! range and how late, and speaks up when there is clearly more than that.
//!
//! It works on loudness, not on the sound wave itself: it cannot remove his voice from a
//! recording. That is why he is paused first and listened to afterwards.

use std::collections::VecDeque;
use std::time::{Duration, Instant};
use veilrig_core::audio::SAMPLE_RATE;
use veilrig_core::playback::{BANDS, HOP, LevelMeter, Levels, Played};

/// Delays that are looked for, in hops: up to 400 ms (wireless speakers).
const LAGS: usize = 41;
/// The room keeps sounding: what was played this many hops ago still counts, fading by [`FADE`].
const TAIL: usize = 30;
/// Per hop, as power (a normal living room).
const FADE: f32 = 0.86;
/// The delay is only known to within this many hops.
const SLACK: usize = 3;
/// His own sound below this (power) is silence.
const AUDIBLE: f32 = 1e-6;
/// His voice must have been heard for this long before the learned numbers are trusted.
const LEARN_HOPS: u32 = 70;
/// Evidence is counted over this many hops ...
const WINDOW: usize = 26;
/// ... and this much of it is somebody.
const ENOUGH: usize = 13;
/// Signs of somebody are remembered this long, to find where they began ...
const REMEMBER: usize = 120;
/// ... going back over breaks of up to this many hops.
const BREAK: usize = 25;
/// How far above his own voice, and above the noise of the room, in dB. Chosen by trying values in
/// the simulation: 3 dB over his voice gave ten times as many false alarms, 6 dB missed people.
const OVER_VOICE: f32 = 4.0;
/// In at least this many pitch ranges.
const RANGES: usize = 2;
const OVER_ROOM: f32 = 10.0;
/// Every false alarm asks for this much more, in dB, and that wears off with [`FORGIVE`].
const DISTRUST: f32 = 5.0;
const FORGIVE: Duration = Duration::from_secs(30);
/// Sound kept to hand over, so that the first word is not lost.
const KEEP: usize = SAMPLE_RATE as usize * 3 / 2;
/// Handed over from before the first sign of somebody: words begin softly.
const LEAD_HOPS: usize = 25;

/// Turns arrival times, which are uneven, into an even clock: 10 ms per measurement.
#[derive(Default)]
struct Clock(Option<Instant>);

impl Clock {
    /// The time of a piece of sound that arrived `now`. It can be late, never early.
    fn tick(&mut self, now: Instant) -> Instant {
        let t = match self.0 {
            Some(due) if now > due + Duration::from_millis(400) => now, // a gap
            Some(due) if now > due => due + (now - due) / 500, // the two clocks drift apart
            _ => now,
        };
        self.0 = Some(t + HOP);
        t
    }
}

fn db(x: f32) -> f32 {
    10.0 * x.max(1e-12).log10()
}
fn power(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

/// How alike his voice and the microphone go up and down at one delay.
#[derive(Clone, Copy, Default)]
struct Match {
    xy: f32,
    xx: f32,
}

pub struct Overhear {
    epoch: Option<Instant>,
    /// What was played, by hop number, newest last.
    played: VecDeque<(i64, Levels)>,
    meter: LevelMeter,
    clock: Clock,
    /// The microphone, smoothed over a few hops.
    now: Levels,
    /// The quiet of the room.
    room: Levels,
    /// How loud he comes back, in dB, per range.
    gain: Levels,
    heard_him: u32,
    matches: [Match; LAGS],
    yy: f32,
    mean_x: [Levels; LAGS],
    mean_y: Levels,
    lag: Option<usize>,
    /// For how many hops another delay has looked better.
    moving: u32,
    evidence: VecDeque<bool>,
    distrust: f32,
    distrusted_at: Option<Instant>,
    sound: VecDeque<i16>,
}

impl Default for Overhear {
    fn default() -> Self {
        Self {
            epoch: None,
            played: VecDeque::with_capacity(128),
            meter: LevelMeter::new(SAMPLE_RATE),
            clock: Clock::default(),
            now: [0.0; BANDS],
            room: [1e-7; BANDS],
            gain: [0.0; BANDS],
            heard_him: 0,
            matches: [Match::default(); LAGS],
            yy: 0.0,
            mean_x: [[0.0; BANDS]; LAGS],
            mean_y: [0.0; BANDS],
            lag: None,
            moving: 0,
            evidence: VecDeque::with_capacity(REMEMBER + 1),
            distrust: 0.0,
            distrusted_at: None,
            sound: VecDeque::with_capacity(KEEP + 1024),
        }
    }
}

impl Overhear {
    fn hop(&mut self, t: Instant) -> i64 {
        let e = *self.epoch.get_or_insert(t);
        let ns = HOP.as_nanos() as i64;
        match t.checked_duration_since(e) {
            Some(d) => (d.as_nanos() as i64 + ns / 2) / ns,
            None => -((e - t).as_nanos() as i64 / ns),
        }
    }

    /// What he played since the last call. Comes before the microphone sound of the same time.
    pub fn played(&mut self, p: &[Played]) {
        for (t, l) in p {
            let hop = self.hop(*t);
            match self.played.back_mut() {
                Some((last, old)) if *last >= hop => {
                    old.iter_mut().zip(l).for_each(|(a, b)| *a = a.max(*b));
                }
                _ => self.played.push_back((hop, *l)),
            }
        }
        while self.played.len() > LAGS + TAIL + 60 {
            self.played.pop_front();
        }
    }

    /// The microphone was closed or changed: nothing learned about it holds any more.
    pub fn new_microphone(&mut self) {
        *self = Self {
            distrust: self.distrust,
            distrusted_at: self.distrusted_at,
            epoch: self.epoch,
            played: std::mem::take(&mut self.played),
            ..Self::default()
        };
    }

    /// He starts to talk, or goes on: what was counted before is about something else.
    pub fn start(&mut self) {
        self.evidence.clear();
    }

    /// It was nobody, or nobody who meant him. Ask for more the next time.
    pub fn false_alarm(&mut self, now: Instant) {
        self.distrust = self.distrust_at(now) + DISTRUST;
        self.distrusted_at = Some(now);
        // Perhaps he has become louder: learn that quickly.
        self.heard_him = self.heard_him.min(LEARN_HOPS - 20);
    }

    fn distrust_at(&self, now: Instant) -> f32 {
        self.distrusted_at.map_or(0.0, |t| {
            let age = now.saturating_duration_since(t).as_secs_f32();
            self.distrust * (-age / FORGIVE.as_secs_f32()).exp()
        })
    }

    /// How late his voice comes back, with the first fading of the room.
    pub fn echo_ms(&self) -> u64 {
        // Unknown: he may not be heard at all (headphones), or it is not learned yet.
        self.lag.map_or(150, |l| l as u64 * 10 + 100)
    }

    /// The last sound from the microphone, from just before somebody began.
    pub fn sound(&self) -> Vec<i16> {
        let (mut since, mut quiet) = (0, 0);
        for (i, e) in self.evidence.iter().rev().enumerate() {
            quiet = if *e { 0 } else { quiet + 1 };
            if *e {
                since = i + 1;
            } else if quiet > BREAK {
                break;
            }
        }
        let n = ((since + LEAD_HOPS) * SAMPLE_RATE as usize / 100).min(self.sound.len());
        self.sound.range(self.sound.len() - n..).copied().collect()
    }

    /// Has somebody probably begun, although it is too early to be sure?
    pub fn suspects(&self) -> bool {
        self.signs() >= ENOUGH / 3
    }

    fn signs(&self) -> usize {
        self.evidence
            .iter()
            .rev()
            .take(WINDOW)
            .filter(|e| **e)
            .count()
    }

    /// Sound from the microphone that arrived `now`. `talking`: he is speaking, so look for
    /// somebody else; `voice`: there is a voice in it at all. True when somebody talks over him.
    pub fn microphone(
        &mut self,
        samples: &[i16],
        now: Instant,
        talking: bool,
        voice: bool,
    ) -> bool {
        self.sound.extend(samples);
        let extra = self.sound.len().saturating_sub(KEEP);
        self.sound.drain(..extra);
        let mut somebody = false;
        for (i, s) in samples.iter().enumerate() {
            if let Some(l) = self.meter.push(f32::from(*s) / 32768.0) {
                // `now` is the time of the last sample.
                let before = (samples.len() - 1 - i) as u64 * 1_000_000 / u64::from(SAMPLE_RATE);
                let t = now
                    .checked_sub(Duration::from_micros(before))
                    .unwrap_or(now);
                let t = self.clock.tick(t);
                somebody |= self.look(&l, t, talking, voice);
            }
        }
        somebody
    }

    fn at(&self, hop: i64) -> Levels {
        // Usually without gaps, so the place is known; otherwise search from the end.
        self.played
            .iter()
            .rev()
            .take_while(|(h, _)| *h >= hop)
            .find(|(h, _)| *h == hop)
            .map_or([0.0; BANDS], |(_, l)| *l)
    }

    fn look(&mut self, level: &Levels, t: Instant, talking: bool, voice: bool) -> bool {
        let hop = self.hop(t);
        for b in 0..BANDS {
            self.now[b] += (level[b] - self.now[b]) * 0.35;
            // Follows the quietest moments; noise that stays becomes the room.
            let r = &mut self.room[b];
            *r = if self.now[b] < *r {
                *r + (self.now[b] - *r) * 0.1
            } else {
                *r * 1.003
            }
            .max(1e-9);
        }
        // Everything that can still be heard, newest first.
        let past: Vec<Levels> = (0..(LAGS + TAIL) as i64)
            .map(|k| self.at(hop - k))
            .collect();
        let active = past.iter().any(|l| l.iter().any(|x| *x > AUDIBLE));
        // While somebody else is heard, the comparison would only be led astray.
        if active && !self.evidence.iter().rev().take(10).any(|e| *e) {
            self.find_lag(&past);
        }
        let echo = self.echo(&past);
        if !talking {
            self.evidence.clear();
            return false;
        }
        let bar = self.distrust_at(t);
        let (over_voice, over_room) = (power(OVER_VOICE + bar), power(OVER_ROOM + bar));
        let ready = self.heard_him >= LEARN_HOPS;
        let louder = (0..BANDS)
            .filter(|b| {
                self.now[*b]
                    > over_voice * power(self.gain[*b]) * echo[*b] + over_room * self.room[*b]
            })
            .count();
        let evidence = voice && louder >= RANGES;
        if active {
            self.learn(&echo, evidence && ready);
        }
        // Before he was ever heard, silence from him is the only time that tells anything.
        self.evidence.push_back(evidence && (ready || !active));
        if self.evidence.len() > REMEMBER {
            self.evidence.pop_front();
        }
        self.signs() >= ENOUGH
    }

    /// What of his voice may be in the microphone now, as it was played.
    fn echo(&self, past: &[Levels]) -> Levels {
        let (from, to) = match self.lag {
            Some(l) => (l.saturating_sub(SLACK), l + SLACK),
            None => (0, LAGS - 1),
        };
        let mut out = [0f32; BANDS];
        for (k, l) in past.iter().enumerate().skip(from).take(to + TAIL - from) {
            let fade = FADE.powi(k.saturating_sub(to) as i32);
            for b in 0..BANDS {
                out[b] = out[b].max(l[b] * fade);
            }
        }
        out
    }

    fn learn(&mut self, echo: &Levels, doubtful: bool) {
        let mut any = false;
        let early = self.heard_him < LEARN_HOPS;
        for b in 0..BANDS {
            if echo[b] < AUDIBLE {
                continue;
            }
            any = true;
            let heard = db((self.now[b] - self.room[b]).max(0.1 * self.room[b]) / echo[b]);
            let g = &mut self.gain[b];
            if self.heard_him == 0 {
                *g = heard;
                continue;
            }
            // Stays near the loudest that his voice alone gets.
            let step = match (heard > *g, early, doubtful) {
                (true, true, _) => 0.4,
                (true, false, false) => 0.1,
                (true, false, true) => 0.004,
                (false, true, _) => 0.02,
                (false, false, _) => 0.005,
            };
            *g += (heard - *g) * step;
        }
        self.heard_him += u32::from(any);
    }

    /// Follow at which delay the microphone goes up and down like his voice.
    fn find_lag(&mut self, past: &[Levels]) {
        const SLOW: f32 = 0.004;
        let mut y = [0f32; BANDS];
        for (b, y) in y.iter_mut().enumerate() {
            let v = (self.now[b] + 3.0 * self.room[b]).ln();
            if self.mean_y[b] == 0.0 {
                self.mean_y[b] = v;
            }
            self.mean_y[b] += (v - self.mean_y[b]) * 0.01;
            *y = v - self.mean_y[b];
            self.yy += (*y * *y - self.yy) * SLOW;
        }
        let mut best = (0.0, 0);
        for (k, m) in self.matches.iter_mut().enumerate() {
            for (b, y) in y.iter().enumerate() {
                let v = (past[k][b] + AUDIBLE).ln();
                let mean = &mut self.mean_x[k][b];
                if *mean == 0.0 {
                    *mean = v;
                }
                *mean += (v - *mean) * 0.01;
                let x = v - *mean;
                m.xy += (x * y - m.xy) * SLOW;
                m.xx += (x * x - m.xx) * SLOW;
            }
            let alike = m.xy / (m.xx * self.yy).sqrt().max(1e-6);
            if alike > best.0 {
                best = (alike, k);
            }
        }
        if self.heard_him < 30 {
            return;
        }
        let found = (best.0 > 0.4).then_some(best.1);
        let moved = match (self.lag, found) {
            (Some(a), Some(b)) => {
                let m = self.matches[a];
                a != b && best.0 > 0.05 + m.xy / (m.xx * self.yy).sqrt().max(1e-6)
            }
            (None, Some(_)) => true,
            // Lost for now, for example while somebody else talks: the old one stays.
            (_, None) => false,
        };
        self.moving = if moved { self.moving + 1 } else { 0 };
        if self.moving < 40 && !(moved && self.lag.is_none()) {
            return;
        }
        let far = match (self.lag, found) {
            (Some(a), Some(b)) => a.abs_diff(b) > 2 * SLACK,
            _ => true,
        };
        (self.lag, self.moving) = (found, 0);
        if far {
            // The loudness was learned for another delay.
            self.heard_him = self.heard_him.min(LEARN_HOPS / 2);
        }
    }
}

#[cfg(test)]
mod tests;
