//! Knowing the person's own voice, so that they need not say the name every time.
//!
//! A voice print is a list of numbers made from a few sentences. It stays on this computer. It is a
//! convenience, not a lock: a recording or a similar voice can pass, so it never replaces the
//! questions before risky steps.

use crate::vad::{Vad, VadConfig, VadEvent};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use veilrig_core::audio::{Pcm, SpeechDetector};

/// Turns a clip into numbers that are alike for the same person.
pub trait VoiceId: Send + Sync {
    fn embed(&self, pcm: &Pcm) -> Option<Vec<f32>>;
}

/// How alike a clip must be. Measured with the CAM++ model on six people: strangers stayed at or
/// below 0.43 at every length; the same person is mostly above 0.5 from one second on. A miss only
/// means that the name is needed.
const SAME: f32 = 0.44;
/// Shorter clips say too little about a voice.
const SHORTEST_MS: u64 = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoicePrint {
    numbers: Vec<f32>,
}

fn unit(mut v: Vec<f32>) -> Option<Vec<f32>> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !n.is_finite() || n < 1e-6 {
        return None;
    }
    v.iter_mut().for_each(|x| *x /= n);
    Some(v)
}

impl VoicePrint {
    /// From several clips of one person.
    pub fn new(clips: &[Vec<f32>]) -> Option<Self> {
        let len = clips.first()?.len();
        let mut sum = vec![0.0; len];
        for c in clips {
            let c = unit(c.clone()).filter(|c| c.len() == len)?;
            sum.iter_mut().zip(c).for_each(|(s, x)| *s += x);
        }
        unit(sum).map(|numbers| Self { numbers })
    }

    /// -1.0 to 1.0.
    pub fn likeness(&self, clip: &[f32]) -> f32 {
        unit(clip.to_vec())
            .filter(|c| c.len() == self.numbers.len())
            .map_or(-1.0, |c| {
                c.iter().zip(&self.numbers).map(|(a, b)| a * b).sum()
            })
    }

    /// Is this the person? `speech_ms`: how much of the
    /// clip is speech.
    pub fn is_mine(&self, id: &dyn VoiceId, pcm: &Pcm, speech_ms: u64) -> bool {
        speech_ms >= SHORTEST_MS && id.embed(pcm).is_some_and(|e| self.likeness(&e) >= SAME)
    }
}

/// Progress of [`learn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learn {
    /// This many sentences are done.
    Heard(usize),
    /// Too short, or another voice: the same sentence again.
    Again,
}

/// Sentences needed.
pub const SENTENCES: usize = 4;
const SENTENCE_MS: u64 = 1_500;
const TRIES: usize = 6;

/// Listen to [`SENTENCES`] sentences and make a voice print of them. The sound is dropped.
pub async fn learn(
    audio: &mut mpsc::UnboundedReceiver<Vec<i16>>,
    detector: Option<SpeechDetector>,
    id: Arc<dyn VoiceId>,
    progress: impl Fn(Learn),
) -> Result<VoicePrint, String> {
    let mut vad = Vad::new(VadConfig {
        silence_ms: 800,
        ..Default::default()
    })
    .with_detector(detector);
    let mut clips: Vec<Vec<f32>> = vec![];
    let mut tries = 0;
    let mut quiet = tokio::time::Instant::now();
    loop {
        let samples = match tokio::time::timeout_at(quiet + Duration::from_secs(45), audio.recv())
            .await
        {
            Ok(Some(s)) => s,
            Ok(None) => return Err("The microphone stopped. Try again.".into()),
            Err(_) => {
                return Err("I did not hear anyone. Check the microphone, then try again.".into());
            }
        };
        // Sound without speech keeps arriving, so the clock is looked at here too.
        if quiet.elapsed() > Duration::from_secs(45) {
            return Err("I did not hear anyone. Check the microphone, then try again.".into());
        }
        for e in vad.push(&samples) {
            let VadEvent::End(pcm) = e else { continue };
            quiet = tokio::time::Instant::now();
            let long = pcm.duration_ms() >= SENTENCE_MS + 1_100; // with the silence around it
            let id = id.clone();
            let clip = if long {
                tokio::task::spawn_blocking(move || id.embed(&pcm))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let fits = |c: &Vec<f32>| VoicePrint::new(&clips).is_none_or(|p| p.likeness(c) >= SAME);
            match clip.filter(fits) {
                Some(c) => {
                    clips.push(c);
                    progress(Learn::Heard(clips.len()));
                }
                None => {
                    tries += 1;
                    if tries >= TRIES {
                        return Err("Your voice did not come through clearly. Go to a quiet place, sit closer to the microphone, and try again.".into());
                    }
                    progress(Learn::Again);
                }
            }
            if clips.len() == SENTENCES {
                return VoicePrint::new(&clips)
                    .ok_or_else(|| "That did not work. Try again.".to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vad::tests::{silence, tone};

    /// The "voice" is how loud the clip gets.
    struct Loudness;
    impl VoiceId for Loudness {
        fn embed(&self, p: &Pcm) -> Option<Vec<f32>> {
            let top = p.samples.iter().map(|s| s.unsigned_abs()).max()?;
            Some(if top > 7000 {
                vec![1.0, 0.1]
            } else {
                vec![0.1, 1.0]
            })
        }
    }

    fn clip(ms: u32, amp: f64) -> Vec<i16> {
        let mut a = silence(300);
        a.extend(tone(ms, amp));
        a.extend(silence(900));
        a
    }

    #[test]
    fn one_person_is_told_from_another() {
        let p = VoicePrint::new(&[vec![2.0, 0.2], vec![1.0, 0.0]]).unwrap();
        let mine = Pcm::new(16_000, tone(900, 9000.0));
        let other = Pcm::new(16_000, tone(900, 4000.0));
        assert!(p.is_mine(&Loudness, &mine, 900));
        assert!(!p.is_mine(&Loudness, &mine, 300), "too short to know");
        assert!(!p.is_mine(&Loudness, &other, 900));
        assert_eq!(p.likeness(&[1.0]), -1.0, "made by another model");
        assert!(VoicePrint::new(&[]).is_none() && VoicePrint::new(&[vec![0.0; 2]]).is_none());
    }

    #[tokio::test]
    async fn learning_skips_short_clips_and_other_voices() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        for (ms, amp) in [
            (2500, 9000.0),
            (400, 9000.0),
            (2500, 4000.0),
            (2500, 9000.0),
            (2500, 9000.0),
            (2500, 9000.0),
        ] {
            tx.send(clip(ms, amp)).unwrap();
        }
        let steps = std::sync::Mutex::new(vec![]);
        let p = learn(&mut rx, None, Arc::new(Loudness), |s| {
            steps.lock().unwrap().push(s)
        })
        .await
        .unwrap();
        assert!(p.likeness(&[1.0, 0.1]) > 0.99);
        use Learn::*;
        assert_eq!(
            *steps.lock().unwrap(),
            [Heard(1), Again, Again, Heard(2), Heard(3), Heard(4)]
        );
        drop(tx);
        assert!(
            learn(&mut rx, None, Arc::new(Loudness), |_| {})
                .await
                .is_err()
        );
    }
}
