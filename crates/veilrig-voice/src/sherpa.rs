//! The real engine: sherpa-onnx (ONNX Runtime, statically linked) running Moonshine or Whisper.
//! Compiled only with the `local-stt` feature.

use crate::local::{Loader, Recognizer};
use crate::models::{Family, ModelSpec};
use sherpa_onnx::{
    OfflineMoonshineModelConfig, OfflineRecognizer, OfflineRecognizerConfig,
    OfflineWhisperModelConfig, SileroVadModelConfig, SpeakerEmbeddingExtractor,
    SpeakerEmbeddingExtractorConfig, VadModelConfig, VoiceActivityDetector,
};
use std::path::Path;
use std::sync::Arc;
use veilrig_core::decide::known_words;
use veilrig_core::{Error, Result};

/// Whisper stops after `max_tokens_per_second` x the audio length (default 6). Short phrases in
/// languages that need many tokens per word (Azerbaijani, Turkish, ...) hit that and were cut
/// off, with a "stopped at the token limit" warning. 20 is above what speech needs (Whisper's own
/// ceiling is about 15 a second) and only guards against a runaway decode.
const WHISPER_TOKENS_PER_SECOND: &str = "20";

/// Silence appended after the speech, in 10 ms frames. The library's default (10 s) makes a
/// one-second command cost as much as an eleven-second one, and the small model does well with
/// less. The turbo model does not: with 3 s it repeats short phrases without end ("Yes. Yes.
/// Yes. ..."), so it keeps the default. Measured with `examples/speech_bench.rs`; measure again
/// before changing this.
fn tail_frames(model: &str) -> i32 {
    if model == "whisper-small" { 300 } else { -1 }
}

/// Up to this length a doubtful transcript is checked against the other language.
const SECOND_LOOK_SECONDS: usize = 8;

struct Sherpa {
    rec: OfflineRecognizer,
    whisper: bool,
    /// No language was fixed when the model was loaded.
    detect: bool,
}

impl Recognizer for Sherpa {
    fn recognize(&mut self, samples: &[i16]) -> Result<String> {
        self.recognize_among(samples, &[])
    }

    fn recognize_among(&mut self, samples: &[i16], languages: &[String]) -> Result<String> {
        let f: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        if !(self.whisper && self.detect) || languages.is_empty() {
            return Ok(self.decode(&f, None).0);
        }
        // The language is detected, but only one of these can win: Whisper takes short Tagalog
        // for Norwegian, Arabic or Malay.
        let (text, lang) = self.decode(&f, Some(("language_candidates", &languages.join(","))));
        // In a short clip it may still have picked the wrong one, and then writes word salad. Try
        // the other language and keep whichever reads like language.
        let score = known_words(&text);
        if f.len() > SECOND_LOOK_SECONDS * 16_000 || score >= 0.65 {
            return Ok(text);
        }
        let mut best = (score + 0.1, text);
        for l in languages.iter().filter(|l| **l != lang) {
            let (other, _) = self.decode(&f, Some(("language", l)));
            let s = known_words(&other);
            if s > best.0 {
                best = (s, other);
            }
        }
        Ok(best.1)
    }
}

impl Sherpa {
    /// The text and the language it was decoded in.
    fn decode(&self, samples: &[f32], option: Option<(&str, &str)>) -> (String, String) {
        let stream = self.rec.create_stream();
        if self.whisper {
            stream.set_option("max_tokens_per_second", WHISPER_TOKENS_PER_SECOND);
        }
        if let Some((k, v)) = option {
            stream.set_option(k, v);
        }
        stream.accept_waveform(16_000, samples);
        self.rec.decode(&stream);
        stream
            .get_result()
            .map(|r| (r.text, r.lang))
            .unwrap_or_default()
    }
}

fn path(spec: &ModelSpec, dir: &Path, role: &str) -> Result<String> {
    let p = spec
        .file_path(dir, role)
        .ok_or_else(|| Error::Config(format!("{}: manifest has no {role} file", spec.id)))?;
    if !p.is_file() {
        return Err(Error::Config(format!(
            "{} is missing. Reinstall with: veilrig speech-model install {}",
            p.display(),
            spec.id
        )));
    }
    Ok(p.to_string_lossy().into_owned())
}

pub fn loader() -> Loader {
    Arc::new(|spec: &ModelSpec, dir: &Path, language: Option<&str>| {
        let mut cfg = OfflineRecognizerConfig::default();
        let mc = &mut cfg.model_config;
        mc.tokens = Some(path(spec, dir, "tokens")?);
        // Leave cores for the rest of the machine (a local vision model may be running).
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        mc.num_threads = (cores / 2).clamp(1, 4) as i32;
        match spec.family {
            Family::Moonshine => {
                mc.moonshine = OfflineMoonshineModelConfig {
                    preprocessor: Some(path(spec, dir, "preprocessor")?),
                    encoder: Some(path(spec, dir, "encoder")?),
                    uncached_decoder: Some(path(spec, dir, "uncached_decoder")?),
                    cached_decoder: Some(path(spec, dir, "cached_decoder")?),
                    ..Default::default()
                };
            }
            Family::Whisper => {
                mc.whisper = OfflineWhisperModelConfig {
                    encoder: Some(path(spec, dir, "encoder")?),
                    decoder: Some(path(spec, dir, "decoder")?),
                    // Empty means "detect the language".
                    language: Some(language.unwrap_or("").to_string()),
                    task: Some("transcribe".into()),
                    tail_paddings: tail_frames(&spec.id),
                    ..Default::default()
                };
            }
        }
        let rec = OfflineRecognizer::create(&cfg).ok_or_else(|| {
            Error::Config(format!(
                "the speech engine could not load {} (see the message above it). Reinstall with: veilrig speech-model install {}",
                spec.id, spec.id
            ))
        })?;
        Ok(Box::new(Sherpa {
            rec,
            whisper: spec.family == Family::Whisper,
            detect: language.is_none_or(|l| l.is_empty()),
        }) as Box<dyn Recognizer>)
    })
}

/// Silero following the live microphone.
pub fn live_detector(model: &Path) -> Option<veilrig_core::audio::SpeechDetector> {
    // Quick to say that speech ended: the caller counts the silence itself.
    let vad = VoiceActivityDetector::create(&silero(model, 0.55, 0.06, 0.06)?, 32.0)?;
    Some(Box::new(move |samples| {
        let f: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        vad.accept_waveform(&f);
        while !vad.is_empty() {
            vad.pop();
        }
        vad.detected()
    }))
}

fn silero(model: &Path, threshold: f32, silence: f32, speech: f32) -> Option<VadModelConfig> {
    model.is_file().then(|| VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(model.to_string_lossy().into_owned()),
            threshold,
            min_silence_duration: silence,
            min_speech_duration: speech,
            window_size: 512,
            max_speech_duration: 30.0,
        },
        sample_rate: 16_000,
        num_threads: 1,
        ..Default::default()
    })
}

/// CAM++: turns a clip into numbers that are alike for the same person.
pub struct SpeakerModel(SpeakerEmbeddingExtractor);

impl SpeakerModel {
    pub fn load(model: &Path) -> Option<Self> {
        if !model.is_file() {
            return None;
        }
        SpeakerEmbeddingExtractor::create(&SpeakerEmbeddingExtractorConfig {
            model: Some(model.to_string_lossy().into_owned()),
            num_threads: 2,
            ..Default::default()
        })
        .map(Self)
    }
}

impl crate::voiceprint::VoiceId for SpeakerModel {
    fn embed(&self, pcm: &veilrig_core::audio::Pcm) -> Option<Vec<f32>> {
        let pcm = pcm.resample(16_000);
        let f: Vec<f32> = pcm.samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let stream = self.0.create_stream()?;
        stream.accept_waveform(16_000, &f);
        stream.input_finished();
        self.0
            .is_ready(&stream)
            .then(|| self.0.compute(&stream))
            .flatten()
    }
}

/// Silero VAD over a whole clip.
pub struct Silero(VoiceActivityDetector);

impl Silero {
    pub fn load(model: &Path) -> Option<Self> {
        // Generous: missing a request is worse than one recognition too many.
        let cfg = silero(model, 0.35, 0.15, 0.1)?;
        VoiceActivityDetector::create(&cfg, 32.0).map(Self)
    }

    /// Seconds of speech in the clip (16 kHz).
    pub fn speech_seconds(&mut self, samples: &[i16]) -> f32 {
        self.0.reset();
        self.0.clear();
        let f: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let mut n = 0i32;
        let mut take = |v: &VoiceActivityDetector| {
            while !v.is_empty() {
                n += v.front().map_or(0, |s| s.n());
                v.pop();
            }
        };
        for w in f.chunks(512) {
            self.0.accept_waveform(w);
            take(&self.0);
        }
        self.0.flush();
        take(&self.0);
        n as f32 / 16_000.0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_small_model_gets_short_padding() {
        assert_eq!(super::tail_frames("whisper-small"), 300);
        assert_eq!(super::tail_frames("whisper-turbo"), -1);
    }
}
