//! The built-in speech engine: [`LocalStt`] runs an installed model inside this process.
//!
//! The actual recogniser sits behind the small [`Recognizer`] trait so everything here (lazy
//! loading, one decode at a time, skipping partials while busy, the 30 s cap) is tested with
//! fakes. The real one is [`crate::sherpa`], compiled only with the `local-stt` feature.

use crate::models::ModelSpec;
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, TryLockError};
use veilrig_core::audio::{Pcm, Quick, Stt};
use veilrig_core::{Error, Result};

/// Longest audio decoded in one go, in seconds (Whisper works on 30 s windows). Anything beyond
/// is dropped with a warning rather than failing the whole request.
pub const MAX_SECONDS: usize = 30;

/// A loaded speech model. Samples are 16 kHz mono.
pub trait Recognizer: Send {
    fn recognize(&mut self, samples: &[i16]) -> Result<String>;
    /// Like `recognize`, for a model loaded without a language: detect it among `languages` only
    /// (ISO-639-1; empty = any). Engines that cannot detect ignore the list.
    fn recognize_among(&mut self, samples: &[i16], _languages: &[String]) -> Result<String> {
        self.recognize(samples)
    }
}

/// Loads a model: `(spec, the model's directory, normalised language)`.
pub type Loader =
    Arc<dyn Fn(&ModelSpec, &Path, Option<&str>) -> Result<Box<dyn Recognizer>> + Send + Sync>;

/// The real loader, when this build has an engine.
pub fn default_loader() -> Option<Loader> {
    #[cfg(feature = "local-stt")]
    {
        Some(crate::sherpa::loader())
    }
    #[cfg(not(feature = "local-stt"))]
    {
        None
    }
}

/// Is a real engine compiled into this build?
pub const fn engine_compiled() -> bool {
    cfg!(feature = "local-stt")
}

type Slot = Arc<Mutex<Option<Box<dyn Recognizer>>>>;

pub struct LocalStt {
    spec: ModelSpec,
    dir: PathBuf,
    language: Option<String>,
    /// With no `language`: what may be detected (empty = anything).
    among: Vec<String>,
    loader: Loader,
    engine: Slot,
}

impl LocalStt {
    /// `dir` is the model's own directory (`spec.dir(root)`). Nothing is loaded until the first
    /// transcription, so building one costs no memory.
    pub fn new(spec: ModelSpec, dir: PathBuf, language: Option<String>, loader: Loader) -> Self {
        Self {
            spec,
            dir,
            language,
            among: vec![],
            loader,
            engine: Arc::new(Mutex::new(None)),
        }
    }

    /// Detect only these languages when none is set (see `voice.auto_languages`).
    pub fn among(mut self, languages: &[String]) -> Self {
        self.among = languages
            .iter()
            .filter_map(|l| crate::models::normalize_language(Some(l)))
            .collect();
        self
    }

    pub fn model(&self) -> &ModelSpec {
        &self.spec
    }

    fn run(&self, pcm: &Pcm, wait: bool) -> Result<Option<String>> {
        run(
            &self.spec,
            &self.dir,
            self.language.as_deref(),
            &self.among,
            &self.loader,
            &self.engine,
            pcm,
            wait,
        )
    }

    /// Load the model now (for `doctor` and benchmarks) and report how long it took.
    pub fn warm(&self) -> Result<std::time::Duration> {
        let t = std::time::Instant::now();
        // One second of silence: shorter clips make some engines warn about their length limits.
        self.run(&Pcm::new(16_000, vec![0; 16_000]), true)?;
        Ok(t.elapsed())
    }

    pub fn transcribe_blocking(&self, pcm: &Pcm) -> Result<String> {
        Ok(self.run(pcm, true)?.unwrap_or_default())
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    spec: &ModelSpec,
    dir: &Path,
    language: Option<&str>,
    among: &[String],
    loader: &Loader,
    slot: &Slot,
    pcm: &Pcm,
    wait: bool,
) -> Result<Option<String>> {
    let mut guard = match slot.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => {
            if !wait {
                return Ok(None); // busy with an earlier request: skip this partial
            }
            slot.lock().unwrap_or_else(|e| {
                let mut g = e.into_inner();
                *g = None; // a panicked decode leaves unknown state: reload
                g
            })
        }
        Err(TryLockError::Poisoned(e)) => {
            let mut g = e.into_inner();
            *g = None;
            g
        }
    };
    if guard.is_none() {
        *guard = Some(loader(spec, dir, language)?);
    }
    let pcm16;
    let pcm = if pcm.sample_rate == 16_000 {
        pcm
    } else {
        pcm16 = pcm.resample(16_000);
        &pcm16
    };
    let max = MAX_SECONDS * 16_000;
    let samples = if pcm.samples.len() > max {
        tracing::warn!(
            "speech longer than {MAX_SECONDS} s: only the first {MAX_SECONDS} s are transcribed"
        );
        &pcm.samples[..max]
    } else {
        &pcm.samples[..]
    };
    let rec = guard.as_mut().expect("loaded above");
    rec.recognize_among(samples, among)
        .map(|t| Some(t.trim().to_string()))
}

#[async_trait]
impl Stt for LocalStt {
    fn name(&self) -> &str {
        "local-engine"
    }

    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        let (spec, dir, lang, among, loader, slot, pcm) = self.parts(pcm);
        tokio::task::spawn_blocking(move || {
            run(
                &spec,
                &dir,
                lang.as_deref(),
                &among,
                &loader,
                &slot,
                &pcm,
                true,
            )
        })
        .await
        .map_err(|e| Error::model(format!("local speech engine stopped: {e}")))?
        .map(|t| t.unwrap_or_default())
    }

    async fn transcribe_partial(&self, pcm: &Pcm) -> Result<Option<String>> {
        let (spec, dir, lang, among, loader, slot, pcm) = self.parts(pcm);
        tokio::task::spawn_blocking(move || {
            run(
                &spec,
                &dir,
                lang.as_deref(),
                &among,
                &loader,
                &slot,
                &pcm,
                false,
            )
        })
        .await
        .map_err(|e| Error::model(format!("local speech engine stopped: {e}")))?
    }
}

type Parts = (
    ModelSpec,
    PathBuf,
    Option<String>,
    Vec<String>,
    Loader,
    Slot,
    Pcm,
);

impl LocalStt {
    fn parts(&self, pcm: &Pcm) -> Parts {
        (
            self.spec.clone(),
            self.dir.clone(),
            self.language.clone(),
            self.among.clone(),
            self.loader.clone(),
            self.engine.clone(),
            pcm.clone(),
        )
    }
}

/// Decides whether a clip holds speech at all.
enum Check {
    /// Loaded on first use; `None` inside when it could not be loaded.
    #[cfg(feature = "local-stt")]
    Silero {
        file: PathBuf,
        vad: Arc<Mutex<Option<Option<crate::sherpa::Silero>>>>,
    },
    Simple,
}

/// The engines of an installed speech pack working together: the best model for what was asked,
/// the small one for listening for the name, and the voice detector in front of both.
pub struct PackStt {
    main: LocalStt,
    quick: Option<LocalStt>,
    check: Check,
}

impl PackStt {
    /// `vad_file`: the Silero model, when it is installed.
    pub fn new(main: LocalStt, quick: Option<LocalStt>, vad_file: Option<PathBuf>) -> Self {
        #[cfg(feature = "local-stt")]
        let check = vad_file.map_or(Check::Simple, |file| Check::Silero {
            file,
            vad: Arc::default(),
        });
        #[cfg(not(feature = "local-stt"))]
        let check = {
            let _ = vad_file;
            Check::Simple
        };
        Self { main, quick, check }
    }

    pub fn model(&self) -> &ModelSpec {
        self.main.model()
    }

    pub fn quick_model(&self) -> Option<&ModelSpec> {
        self.quick.as_ref().map(|q| q.model())
    }
}

#[async_trait]
impl Stt for PackStt {
    fn name(&self) -> &str {
        self.main.name()
    }
    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        self.main.transcribe(pcm).await
    }
    async fn transcribe_partial(&self, pcm: &Pcm) -> Result<Option<String>> {
        self.main.transcribe_partial(pcm).await
    }
    fn quick(&self) -> Quick {
        if self.quick.is_some() {
            Quick::Separate
        } else {
            Quick::Same
        }
    }
    async fn transcribe_quick(&self, pcm: &Pcm) -> Result<String> {
        self.quick
            .as_ref()
            .unwrap_or(&self.main)
            .transcribe(pcm)
            .await
    }
    async fn is_speech(&self, pcm: &Pcm) -> bool {
        match &self.check {
            #[cfg(feature = "local-stt")]
            Check::Silero { file, vad } => {
                let (file, vad, pcm) = (file.clone(), vad.clone(), pcm.resample(16_000));
                tokio::task::spawn_blocking(move || {
                    let mut slot = vad.lock().unwrap_or_else(|e| e.into_inner());
                    match slot.get_or_insert_with(|| crate::sherpa::Silero::load(&file)) {
                        Some(v) => v.speech_seconds(&pcm.samples) >= 0.12,
                        None => crate::vad::may_be_speech(&pcm),
                    }
                })
                .await
                .unwrap_or(true)
            }
            Check::Simple => crate::vad::may_be_speech(pcm),
        }
    }
    fn detector(&self) -> Option<veilrig_core::audio::SpeechDetector> {
        match &self.check {
            #[cfg(feature = "local-stt")]
            Check::Silero { file, .. } => crate::sherpa::live_detector(file),
            Check::Simple => None,
        }
    }
    async fn prepare(&self) -> Result<()> {
        // The small one first: it is what hears the name.
        let second = Pcm::new(16_000, vec![0; 16_000]);
        if let Some(q) = &self.quick {
            q.transcribe(&second).await?;
        }
        self.main.transcribe(&second).await.map(|_| ())
    }
}
