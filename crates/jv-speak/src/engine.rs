//! The voice model itself, behind a small trait so everything above it is testable without it.

use anyhow::Result;

pub(crate) trait Engine: Send + Sync {
    /// Sound symbols to raw 24 kHz mono speech.
    fn speak(&self, sounds: &str, speed: f32) -> Result<Vec<f32>>;
}

#[cfg(feature = "engine")]
pub(crate) mod kokoro {
    use super::Engine;
    use crate::pack::VoicePack;
    use anyhow::{Context, Result, ensure};
    use sherpa_onnx::{
        GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
        OfflineTtsModelConfig,
    };
    use std::path::Path;

    /// `bm_george` in the voice table of kokoro-multi-lang-v1_0 (checked against the original
    /// `voices/bm_george`: identical values).
    const BM_GEORGE: i32 = 26;

    pub struct Kokoro {
        tts: OfflineTts,
    }

    impl Kokoro {
        pub fn load(pack: &VoicePack) -> Result<Self> {
            const DAMAGED: &str =
                "The voice could not be started. Please download the voice again.";
            let path = |p: &Path| p.to_str().map(String::from);
            // No word list is given: every sentence goes in as sound symbols (see `g2p`), because
            // the engine drops words it does not know.
            let config = OfflineTtsConfig {
                model: OfflineTtsModelConfig {
                    kokoro: OfflineTtsKokoroModelConfig {
                        model: path(&pack.model()),
                        voices: path(&pack.voices()),
                        tokens: path(&pack.tokens()),
                        ..Default::default()
                    },
                    num_threads: threads(),
                    ..Default::default()
                },
                max_num_sentences: 1,
                silence_scale: 1.0,
                ..Default::default()
            };
            let tts = OfflineTts::create(&config).context(DAMAGED)?;
            ensure!(
                tts.sample_rate() == crate::dsp::RATE as i32 && tts.num_speakers() > BM_GEORGE,
                DAMAGED
            );
            Ok(Self { tts })
        }
    }

    /// Up to four, and never every core: the screen has to stay smooth.
    fn threads() -> i32 {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        cores.div_ceil(2).clamp(2.min(cores), 4) as i32
    }

    impl Engine for Kokoro {
        fn speak(&self, sounds: &str, speed: f32) -> Result<Vec<f32>> {
            let config = GenerationConfig {
                sid: BM_GEORGE,
                speed,
                silence_scale: 1.0,
                phoneme_codepoints: Some(vec![sounds.chars().map(|c| c as i32).collect()]),
                ..Default::default()
            };
            let audio = self
                .tts
                .generate_with_config("", &config, None::<fn(&[f32], f32) -> bool>)
                .context("The voice could not say that. Please try again.")?;
            Ok(audio.samples().to_vec())
        }
    }
}
