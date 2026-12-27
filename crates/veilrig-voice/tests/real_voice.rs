//! With the real models and real recordings. Not part of the normal run:
//!
//! ```text
//! JV_MODELS=<folder with silero_vad.onnx and the CAM++ file> JV_VOICES=<folder> \
//!     cargo test --release -p veilrig-voice --features local-stt --test real_voice -- --ignored --nocapture
//! ```
//! The voices folder holds 16 kHz mono WAV files `me1.wav me2.wav me3.wav` (one person) and
//! `other1.wav other2.wav` (someone else), a few seconds each.
#![cfg(feature = "local-stt")]

use std::path::PathBuf;
use veilrig_core::audio::Pcm;
use veilrig_voice::sherpa::{SpeakerModel, live_detector};
use veilrig_voice::vad::{Vad, VadConfig, VadEvent};
use veilrig_voice::{VoiceId, VoicePrint};

fn folder(var: &str) -> PathBuf {
    std::env::var_os(var).expect(var).into()
}

fn voice(name: &str) -> Vec<i16> {
    let b = std::fs::read(folder("JV_VOICES").join(name)).unwrap();
    let s: Vec<i16> = b[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| i16::from_le_bytes(*c))
        .collect();
    // From the first to the last clearly spoken sample, equally loud for everyone.
    let top = s.iter().map(|x| x.unsigned_abs()).max().unwrap();
    let loud = |x: &i16| x.unsigned_abs() > top / 12;
    let (a, b) = (
        s.iter().position(loud).unwrap(),
        s.iter().rposition(loud).unwrap(),
    );
    s[a..b]
        .iter()
        .map(|x| (f32::from(*x) * 12000.0 / f32::from(top)) as i16)
        .collect()
}

/// A beat and a changing chord: loud enough to keep a loudness meter busy.
fn music(n: usize, amp: f32) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let beat = 0.4 + 0.6 * (-6.0 * (t * 2.0).fract()).exp();
            let f = [220.0, 262.0, 196.0, 247.0][(t * 2.0) as usize % 4];
            let s = |k: f32| (t * f * k * std::f32::consts::TAU).sin();
            amp * beat * (s(1.0) + 0.6 * s(1.25) + 0.5 * s(1.5) + 0.3 * s(2.0))
        })
        .collect()
}

type Room = (&'static str, Box<dyn Fn(usize) -> Vec<f32>>);

/// How long after the last word a request is acted on (340 ms of silence noticed), in ms, and how
/// often that already happened in the middle.
fn noticed(detector: bool, background: &dyn Fn(usize) -> Vec<f32>) -> (Option<usize>, usize) {
    let said = voice("me3.wav");
    let said = &said[..];
    let (lead, tail) = (16_000 * 2, 16_000 * 4);
    let mut a = background(lead + said.len() + tail);
    for (x, s) in a[lead..].iter_mut().zip(said) {
        *x += f32::from(*s);
    }
    let d = detector.then(|| live_detector(&folder("JV_MODELS").join("silero_vad.onnx")).unwrap());
    let mut v = Vad::new(VadConfig {
        pause_ms: 160,
        silence_ms: 1100,
        ..Default::default()
    })
    .with_detector(d);
    let end = lead + said.len();
    let (mut early, mut was) = (0, 0);
    for (i, f) in a.chunks(320).enumerate() {
        let f: Vec<i16> = f.iter().map(|x| *x as i16).collect();
        let over = v.push(&f).iter().any(|e| matches!(e, VadEvent::End(_)));
        let now = v.silent_ms();
        if over || (v.is_speaking() && was < 340 && now >= 340) {
            // the soft end of the last word may already count as silence
            match (i * 320 + 3_200).checked_sub(end) {
                Some(n) => return (Some(n.saturating_sub(3_200) / 16), early),
                None => early += 1,
            }
        }
        was = now;
    }
    (None, early)
}

#[test]
#[ignore = "needs models and recordings"]
fn the_end_of_speech_is_noticed_over_background_sound() {
    let tv = voice("other1.wav");
    let rooms: [Room; 4] = [
        ("quiet room", Box::new(|n| vec![0.0; n])),
        ("music", Box::new(|n| music(n, 700.0))),
        ("loud music", Box::new(|n| music(n, 1500.0))),
        (
            "television with someone talking",
            Box::new(move |n| (0..n).map(|i| 0.07 * f32::from(tv[i % tv.len()])).collect()),
        ),
    ];
    let mut bad = vec![];
    for (name, room) in &rooms {
        let (old, new) = (noticed(false, room), noticed(true, room));
        println!("{name}: by loudness {old:?}, by voice {new:?} (ms, early cuts)");
        if new.0.is_none_or(|n| n > 1_500) {
            bad.push(*name);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
#[ignore = "needs models and recordings"]
fn a_person_is_known_and_another_is_not() {
    let id = SpeakerModel::load(
        &folder("JV_MODELS").join("3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx"),
    )
    .unwrap();
    let pcm = |n: &str| Pcm::new(16_000, voice(n));
    let print =
        VoicePrint::new(&["me1.wav", "me2.wav"].map(|n| id.embed(&pcm(n)).unwrap())).unwrap();
    let t = std::time::Instant::now();
    assert!(print.is_mine(&id, &pcm("me3.wav"), 2_000));
    println!("one look takes {:?}", t.elapsed());
    for n in ["other1.wav", "other2.wav"] {
        assert!(!print.is_mine(&id, &pcm(n), 2_000), "{n}");
    }
}
