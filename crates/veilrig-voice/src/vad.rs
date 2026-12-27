//! Energy-based voice-activity detection with an adaptive noise floor.

use std::collections::VecDeque;
use veilrig_core::audio::{Pcm, SAMPLE_RATE, SpeechDetector};

#[derive(Debug, Clone)]
pub struct VadConfig {
    pub sample_rate: u32,
    pub frame_ms: u32,
    /// RMS above the noise floor that counts as speech.
    pub threshold: f32,
    /// Silence that ends an utterance.
    pub silence_ms: u32,
    /// Utterances shorter than this are discarded as clicks/bumps.
    pub min_speech_ms: u32,
    /// Audio kept from before speech was detected, so the first syllable isn't clipped.
    pub preroll_ms: u32,
    /// Hard cap on one utterance.
    pub max_utterance_ms: u32,
    /// Consecutive loud frames needed to start.
    pub start_frames: u32,
    /// Report [`VadEvent::Pause`] after this much silence, before the utterance counts as over.
    /// 0 = never.
    pub pause_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            frame_ms: 20,
            threshold: 350.0,
            silence_ms: 700,
            min_speech_ms: 200,
            preroll_ms: 300,
            max_utterance_ms: 30_000,
            start_frames: 3,
            pause_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum VadEvent {
    SpeechStart,
    /// The person stopped, maybe only to breathe: what was said so far.
    Pause(Pcm),
    /// They went on after a [`VadEvent::Pause`].
    Resume,
    /// A complete utterance.
    End(Pcm),
}

/// Could this clip be a voice? A cheap look for what clearly is not: keyboard clicks (only short
/// bursts) and even noise (a fan, a hum). Used when the better check (Silero) is not installed.
pub fn may_be_speech(pcm: &Pcm) -> bool {
    let len = (pcm.sample_rate as usize / 50).max(1); // 20 ms
    let levels: Vec<f32> = pcm.samples.chunks_exact(len).map(rms).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let Some(&top) = sorted.get(sorted.len().saturating_sub(1 + sorted.len() / 20)) else {
        return false;
    };
    if top < 60.0 {
        return false;
    }
    // The longest stretch that stays loud: a vowel lasts longer than a key press.
    let (mut run, mut longest) = (0, 0);
    for l in &levels {
        run = if *l > 0.25 * top { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    if longest * 20 < 100 {
        return false;
    }
    let low = sorted[sorted.len() / 10];
    levels.len() < 50 || top > 1.7 * low
}

pub struct Vad {
    cfg: VadConfig,
    frame_len: usize,
    carry: Vec<i16>,
    floor: f32,
    loud_run: u32,
    silent_frames: u32,
    speaking: bool,
    preroll: VecDeque<Vec<i16>>,
    utterance: Vec<i16>,
    /// Loudness of the latest frames, to notice a fan or a hum that never pauses.
    recent: VecDeque<f32>,
    /// Knows speech from other sound. Without it, everything loud counts.
    detector: Option<SpeechDetector>,
    /// How loud the person is in this utterance, and how loud it is now, both over a few frames:
    /// soft syllables between loud ones are still the person.
    voice_level: f32,
    now_level: f32,
    paused: bool,
    /// After [`Vad::begin`]: this many frames may still hold the assistant's own voice.
    settle: u32,
    /// Frames with a voice since the utterance began, those of `settle` not counted.
    clean: u32,
}

/// Speech this much quieter than the person who is talking comes from further away: a television,
/// people in the next room. About 18 dB.
const FAR_AWAY: f32 = 0.125;

/// Speech has gaps between syllables. Sound this long without any is a machine.
const STEADY_MS: u32 = 5_000;

fn rms(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / frame.len() as f64).sqrt() as f32
}

impl Vad {
    pub fn new(cfg: VadConfig) -> Self {
        let frame_len = (cfg.sample_rate * cfg.frame_ms / 1000) as usize;
        Self {
            cfg,
            frame_len,
            carry: vec![],
            floor: 80.0,
            loud_run: 0,
            silent_frames: 0,
            speaking: false,
            preroll: VecDeque::new(),
            utterance: vec![],
            recent: VecDeque::new(),
            detector: None,
            voice_level: 0.0,
            now_level: 0.0,
            paused: false,
            settle: 0,
            clean: 0,
        }
    }

    /// Start an utterance with sound that was collected elsewhere: somebody talked over the
    /// assistant. For the next `settle_ms` his voice may still be in the room.
    pub fn begin(&mut self, sound: Vec<i16>, settle_ms: u32) {
        self.reset();
        self.speaking = true;
        self.utterance = sound;
        self.settle = settle_ms / self.cfg.frame_ms;
        self.clean = 0;
    }

    /// Is there a voice in this sound? For the time when it is not listened to otherwise, so that
    /// the detector keeps following the microphone. Without a detector: always true.
    pub fn hears_voice(&mut self, samples: &[i16]) -> bool {
        self.detector.as_mut().is_none_or(|d| d(samples))
    }

    /// How much somebody has said that certainly is not the assistant's own voice.
    pub fn clean_ms(&self) -> u32 {
        self.clean * self.cfg.frame_ms
    }

    /// Let this decide what is speech, instead of loudness alone. Background sound then no longer
    /// keeps an utterance open.
    pub fn with_detector(mut self, d: Option<SpeechDetector>) -> Self {
        self.detector = d;
        self
    }

    /// Silence since the last speech of the utterance that is still open.
    pub fn silent_ms(&self) -> u32 {
        self.silent_frames * self.cfg.frame_ms
    }

    /// The utterance is over now: do not wait for the full silence.
    pub fn finish(&mut self) {
        self.reset();
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Change how far above the noise floor speech must be (used to demand more while the agent
    /// itself is talking). Takes effect from the next frame.
    pub fn set_threshold(&mut self, threshold: f32) {
        self.cfg.threshold = threshold;
    }

    /// Forget what was being said (the microphone was closed, or the assistant started talking).
    pub fn reset(&mut self) {
        self.carry.clear();
        self.preroll.clear();
        self.utterance.clear();
        self.recent.clear();
        self.speaking = false;
        self.loud_run = 0;
        self.silent_frames = 0;
        self.voice_level = 0.0;
        self.paused = false;
        self.settle = 0;
    }

    /// Has the sound been one even noise for the last seconds? Then that is the room now.
    fn steady(&mut self, level: f32) -> bool {
        self.recent.push_back(level);
        let n = (STEADY_MS / self.cfg.frame_ms) as usize;
        while self.recent.len() > n {
            self.recent.pop_front();
        }
        if self.recent.len() < n {
            return false;
        }
        let mean = self.recent.iter().sum::<f32>() / n as f32;
        self.recent
            .iter()
            .all(|l| (0.6 * mean..1.6 * mean).contains(l))
    }

    /// The utterance recorded so far (for partial transcription).
    pub fn snapshot(&self) -> Option<Pcm> {
        self.speaking
            .then(|| Pcm::new(self.cfg.sample_rate, self.utterance.clone()))
    }

    pub fn push(&mut self, samples: &[i16]) -> Vec<VadEvent> {
        self.carry.extend_from_slice(samples);
        let mut events = vec![];
        while self.carry.len() >= self.frame_len {
            let frame: Vec<i16> = self.carry.drain(..self.frame_len).collect();
            self.frame(frame, &mut events);
        }
        events
    }

    fn frame(&mut self, frame: Vec<i16>, events: &mut Vec<VadEvent>) {
        let level = rms(&frame);
        self.now_level += (level - self.now_level) * (self.cfg.frame_ms as f32 / 120.0).min(1.0);
        let loud = match &mut self.detector {
            // Any clear voice, also a soft one, but nothing that is only noise.
            Some(d) => {
                let voice = d(&frame);
                let near = !self.speaking || self.now_level > FAR_AWAY * self.voice_level;
                // As quiet as the room is silence, whatever the detector still thinks.
                let audible = level > self.floor + 0.2 * self.cfg.threshold;
                voice && near && audible
            }
            None => level > self.floor + self.cfg.threshold,
        };
        if !self.speaking {
            if !loud && self.detector.is_none() {
                self.floor = 0.95 * self.floor + 0.05 * level;
            }
            let keep = (self.cfg.preroll_ms / self.cfg.frame_ms) as usize;
            self.preroll.push_back(frame);
            while self.preroll.len() > keep.max(1) + self.cfg.start_frames as usize {
                // The detector needs a moment to notice speech, so the room is learned only from
                // sound that is certainly older than that.
                if let Some(old) = self.preroll.pop_front()
                    && self.detector.is_some()
                {
                    self.floor = 0.95 * self.floor + 0.05 * rms(&old);
                }
            }
            self.loud_run = if loud { self.loud_run + 1 } else { 0 };
            if self.loud_run >= self.cfg.start_frames {
                self.speaking = true;
                self.silent_frames = 0;
                self.voice_level = self.now_level;
                self.paused = false;
                (self.settle, self.clean) = (0, self.cfg.start_frames);
                self.utterance = self.preroll.drain(..).flatten().collect();
                events.push(VadEvent::SpeechStart);
            }
            return;
        }
        self.utterance.extend_from_slice(&frame);
        if self.detector.is_none() && self.steady(level) {
            self.reset();
            self.floor = level;
            return;
        }
        let settling = self.settle > 0;
        self.settle = self.settle.saturating_sub(1);
        if loud && !settling {
            self.clean += 1;
        }
        if loud && settling {
            // The room still sounds. How loud the person is will be seen after that.
            self.silent_frames = 0;
        } else if loud {
            self.silent_frames = 0;
            // Follows the loud parts quickly and forgets them slowly (halves in about 3 s).
            self.voice_level = self.now_level.max(0.995 * self.voice_level);
            if std::mem::take(&mut self.paused) {
                events.push(VadEvent::Resume);
            }
        } else {
            self.silent_frames += 1;
        }
        if self.cfg.pause_ms > 0 && !self.paused && self.silent_ms() >= self.cfg.pause_ms {
            let quiet = self.silent_frames as usize * self.frame_len;
            let said = self.utterance.len().saturating_sub(quiet) as u64 * 1000
                / u64::from(self.cfg.sample_rate);
            if said >= u64::from(self.cfg.min_speech_ms) {
                self.paused = true;
                events.push(VadEvent::Pause(Pcm::new(
                    self.cfg.sample_rate,
                    self.utterance.clone(),
                )));
            }
        }
        let silence_limit = self.cfg.silence_ms / self.cfg.frame_ms;
        let too_long = self.utterance.len() as u64 * 1000 / self.cfg.sample_rate as u64
            >= self.cfg.max_utterance_ms as u64;
        if self.silent_frames >= silence_limit || too_long {
            self.speaking = false;
            self.paused = false;
            self.loud_run = 0;
            self.recent.clear();
            let trailing = (self.silent_frames as usize * self.frame_len).min(self.utterance.len());
            let speech_ms =
                (self.utterance.len() - trailing) as u64 * 1000 / self.cfg.sample_rate as u64;
            let pcm = Pcm::new(self.cfg.sample_rate, std::mem::take(&mut self.utterance));
            self.silent_frames = 0;
            if speech_ms >= self.cfg.min_speech_ms as u64 {
                events.push(VadEvent::End(pcm));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tone burst (speech stand-in) of `ms` milliseconds.
    pub fn tone(ms: u32, amp: f64) -> Vec<i16> {
        (0..(SAMPLE_RATE * ms / 1000))
            .map(|i| {
                (amp * (i as f64 * 2.0 * std::f64::consts::PI * 300.0 / SAMPLE_RATE as f64).sin())
                    as i16
            })
            .collect()
    }

    pub fn silence(ms: u32) -> Vec<i16> {
        vec![0; (SAMPLE_RATE * ms / 1000) as usize]
    }

    #[test]
    fn detects_one_utterance() {
        let mut v = Vad::new(VadConfig::default());
        let mut ev = vec![];
        ev.extend(v.push(&silence(500)));
        ev.extend(v.push(&tone(800, 6000.0)));
        assert!(v.is_speaking());
        assert!(v.snapshot().unwrap().duration_ms() >= 700);
        ev.extend(v.push(&silence(1000)));
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], VadEvent::SpeechStart);
        match &ev[1] {
            VadEvent::End(p) => {
                // preroll + speech + trailing silence
                assert!(
                    (800..1900).contains(&p.duration_ms()),
                    "{}",
                    p.duration_ms()
                );
            }
            e => panic!("{e:?}"),
        }
        assert!(!v.is_speaking());
    }

    #[test]
    fn ignores_short_bumps_and_quiet_noise() {
        let mut v = Vad::new(VadConfig::default());
        let mut ev = v.push(&tone(60, 8000.0)); // 60ms click: below start_frames*... then silence
        ev.extend(v.push(&silence(1000)));
        assert!(ev.iter().all(|e| !matches!(e, VadEvent::End(_))), "{ev:?}");
        // quiet hiss never triggers
        let mut v = Vad::new(VadConfig::default());
        assert!(v.push(&tone(2000, 60.0)).is_empty());
    }

    #[test]
    fn two_utterances_and_chunking_independence() {
        let mut v = Vad::new(VadConfig::default());
        let mut audio = silence(300);
        audio.extend(tone(600, 5000.0));
        audio.extend(silence(900));
        audio.extend(tone(600, 5000.0));
        audio.extend(silence(900));
        let mut ends = 0;
        // Feed in awkward chunk sizes: framing must not depend on them.
        for c in audio.chunks(137) {
            ends += v
                .push(c)
                .iter()
                .filter(|e| matches!(e, VadEvent::End(_)))
                .count();
        }
        assert_eq!(ends, 2);
    }

    #[test]
    fn adapts_to_background_noise() {
        let mut v = Vad::new(VadConfig::default());
        // Steady loud-ish hum (rms ~ 1000/sqrt2=707 > threshold 350) should be learned as the floor
        // only if it is introduced gradually; here we check speech on top of a moderate hum still triggers.
        let hum = tone(1500, 120.0);
        assert!(v.push(&hum).is_empty());
        let ev = v.push(&tone(500, 6000.0));
        assert!(ev.contains(&VadEvent::SpeechStart));
    }

    #[test]
    fn caps_runaway_utterances() {
        let cfg = VadConfig {
            max_utterance_ms: 1000,
            ..Default::default()
        };
        let mut v = Vad::new(cfg);
        let ev = v.push(&tone(3000, 5000.0));
        assert!(ev.iter().any(|e| matches!(e, VadEvent::End(_))));
    }

    /// Something like speech: 200 ms "syllables" of varying pitch and loudness with gaps.
    fn syllables(n: usize) -> Vec<i16> {
        (0..n)
            .flat_map(|k| {
                let mut s = tone(160 + 20 * (k as u32 % 4), 3000.0 + 900.0 * (k % 5) as f64);
                s.extend(silence(60));
                s
            })
            .collect()
    }

    #[test]
    fn an_even_noise_becomes_the_room_and_speech_over_it_is_still_heard() {
        let mut v = Vad::new(VadConfig::default());
        // A fan that starts suddenly and never stops.
        let ev = v.push(&tone(20_000, 1500.0));
        assert!(
            !ev.iter().any(|e| matches!(e, VadEvent::End(_))),
            "a fan is never an utterance: {}",
            ev.len()
        );
        assert!(!v.is_speaking());
        assert!(ev.len() <= 1, "and is noticed once at most: {}", ev.len());
        let mut talk = tone(900, 9000.0);
        talk.extend(tone(1500, 1500.0));
        let ev = v.push(&talk);
        assert!(ev.iter().any(|e| matches!(e, VadEvent::End(_))));
        // Long talking is not mistaken for a fan.
        let mut v = Vad::new(VadConfig::default());
        v.push(&syllables(60));
        assert!(v.is_speaking());
    }

    #[test]
    fn reset_drops_what_was_half_said() {
        let mut v = Vad::new(VadConfig::default());
        v.push(&tone(800, 6000.0));
        assert!(v.is_speaking());
        v.reset();
        assert!(!v.is_speaking() && v.snapshot().is_none());
        assert!(v.push(&silence(1500)).is_empty());
    }

    /// Loud music goes on after the person stops. Loudness alone never sees the end.
    #[test]
    fn background_sound_does_not_keep_an_utterance_open() {
        let music = |n: usize| {
            (0..n)
                .flat_map(|_| {
                    let mut s = tone(200, 1800.0);
                    s.extend(tone(120, 900.0));
                    s
                })
                .collect::<Vec<_>>()
        };
        let mut audio = silence(400);
        audio.extend(tone(1000, 9000.0));
        audio.extend(music(9));
        let ends = |v: &mut Vad| {
            v.push(&audio)
                .iter()
                .filter(|e| matches!(e, VadEvent::End(_)))
                .count()
        };
        assert_eq!(ends(&mut Vad::new(VadConfig::default())), 0);
        // The stand-in calls everything a voice, like a television: only the distance tells.
        let far = || -> SpeechDetector { Box::new(|_| true) };
        let mut v = Vad::new(VadConfig::default()).with_detector(Some(far()));
        v.push(&tone(300, 0.0));
        assert_eq!(
            ends(&mut v),
            0,
            "nearly as loud as the person: cannot be told apart"
        );
        let voice: SpeechDetector = Box::new(|f| f.iter().any(|s| s.unsigned_abs() > 5000));
        let mut v = Vad::new(VadConfig::default()).with_detector(Some(voice));
        assert_eq!(ends(&mut v), 1);
    }

    #[test]
    fn a_pause_is_reported_early_and_taken_back() {
        let mut v = Vad::new(VadConfig {
            pause_ms: 160,
            ..Default::default()
        });
        let mut a = tone(600, 6000.0);
        a.extend(silence(300));
        let ev = v.push(&a);
        assert!(
            matches!(ev[..], [VadEvent::SpeechStart, VadEvent::Pause(_)]),
            "{}",
            ev.len()
        );
        assert!((280..=300).contains(&v.silent_ms()));
        assert_eq!(v.push(&tone(400, 6000.0)), [VadEvent::Resume]);
        let ev = v.push(&silence(1000));
        assert!(matches!(ev[..], [VadEvent::Pause(_), VadEvent::End(_)]));
    }

    #[test]
    fn clicks_and_hums_are_not_speech() {
        let at = |s: Vec<i16>| may_be_speech(&Pcm::new(SAMPLE_RATE, s));
        let mut typing = vec![];
        for k in 0..12 {
            typing.extend(tone(20 + 10 * (k % 3), 9000.0));
            typing.extend(silence(110));
        }
        assert!(!at(typing));
        assert!(!at(tone(3000, 2000.0)));
        assert!(!at(silence(1000)));
        assert!(!at(vec![]));
        assert!(at(syllables(8)));
        let mut short = silence(300);
        short.extend(tone(180, 4000.0)); // "oo"
        short.extend(silence(700));
        assert!(at(short));
    }
}
