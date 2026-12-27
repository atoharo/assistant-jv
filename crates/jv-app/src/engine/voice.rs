//! Learning and forgetting the person's voice.

use super::{Engine, permissions, store};
use crate::contract::{KnownVoice, Permission};
use std::path::Path;
use std::sync::Arc;
use veilrig_voice::models::{ModelSpec, speaker_model};
use veilrig_voice::{Learn, Mic, VoiceId, VoicePrint, learn, pack, voiceprint::SENTENCES};

/// Ordinary requests, long enough to know a voice by, in the languages it will be heard in.
const READ: [&str; SENTENCES] = [
    "Good morning. Please open my calendar and tell me the plan for today.",
    "Pakibuksan ang email ko, tapos basahin mo ang mga bagong message.",
    "Find the notes from our last meeting and show them on my screen.",
    "Scroll down a little, then search for a good place to have lunch.",
];

fn load(spec: &ModelSpec, hearing: &Path) -> Option<Arc<dyn VoiceId>> {
    let file = spec.file_path(&spec.dir(hearing), "speaker")?;
    veilrig_voice::sherpa::SpeakerModel::load(&file).map(|m| Arc::new(m) as Arc<dyn VoiceId>)
}

impl Engine {
    pub(super) fn refresh_voice(&self) {
        let known = store::load_voice(&self.dir).is_some();
        self.edit(|l| {
            l.known_voice = if known {
                KnownVoice::Yes
            } else {
                KnownVoice::No
            }
        });
    }

    /// The known voice, when it may be used. Reads a model: call it off the async threads.
    pub(super) fn owner(&self) -> Option<(Arc<dyn VoiceId>, VoicePrint)> {
        if !self.settings().name_free {
            return None;
        }
        let print = store::load_voice(&self.dir)?;
        Some((
            load(&speaker_model(), &self.speech_dir().join("hearing"))?,
            print,
        ))
    }

    pub(super) fn is_learning(&self) -> bool {
        self.learning
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|t| !t.is_finished())
    }

    pub(super) fn learn_voice(&self) {
        let mut slot = self.learning.lock().unwrap();
        if slot.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let me = self.arc();
        self.edit(|l| l.known_voice = KnownVoice::Preparing);
        *slot = Some(self.rt.spawn(async move {
            let r = me.learn_now().await;
            // From here on ordinary listening may start again.
            me.learning.lock().unwrap().take();
            match r {
                Ok(()) => {
                    me.refresh_voice();
                    me.say("Thank you. I know your voice now.");
                }
                // The voice learned before still counts, and can still be forgotten.
                Err(e) if store::load_voice(&me.dir).is_some() => {
                    me.refresh_voice();
                    me.fail(&e);
                }
                Err(e) => me.edit(|l| l.known_voice = KnownVoice::Failed(e)),
            }
            me.restart_listening();
        }));
    }

    async fn learn_now(&self) -> Result<(), String> {
        if self.live.lock().unwrap().muted {
            return Err("The microphone is off. Turn it on first, then try again.".into());
        }
        if self.is_running() {
            return Err("I am still working on something. Try again when I am done.".into());
        }
        let hearing = self.speech_dir().join("hearing");
        if !pack::installed(&hearing) {
            return Err("Download my voice and hearing first, then try again.".into());
        }
        if permissions::microphone() == Permission::Missing {
            return Err(
                "The microphone is not allowed. Allow it for Assistant JV in your system settings."
                    .into(),
            );
        }
        let spec = speaker_model();
        pack::install_models(std::slice::from_ref(&spec), &hearing, &|_, _| {})
            .await
            .map_err(|_| {
                "The download did not finish. Check your connection, then try again.".to_string()
            })?;
        let cfg = self.config().voice;
        let (id, detector) = tokio::task::spawn_blocking(move || {
            let detector = veilrig_voice::build_stt(&cfg)
                .ok()
                .and_then(|s| s.detector());
            (load(&spec, &hearing), detector)
        })
        .await
        .map_err(|_| "That did not work. Restart the app, then try again.".to_string())?;
        let id =
            id.ok_or("The voice file could not be loaded. Restart the app, then try again.")?;
        self.stop_listening();
        self.quiet();
        let (mut mic, mut audio) = Mic::start(None).map_err(|e| {
            format!("I cannot use the microphone: {e}. Check that one is connected.")
        })?;
        let show = |done: usize, again: bool| {
            if let Some(sentence) = READ.get(done) {
                self.edit(|l| {
                    l.known_voice = KnownVoice::Reading {
                        sentence,
                        done,
                        of: SENTENCES,
                        again,
                    }
                });
            }
        };
        show(0, false);
        let done = std::sync::atomic::AtomicUsize::new(0);
        let print = learn(&mut audio, detector, id, |s| {
            use std::sync::atomic::Ordering::SeqCst;
            match s {
                Learn::Heard(n) => {
                    done.store(n, SeqCst);
                    show(n, false);
                }
                Learn::Again => show(done.load(SeqCst), true),
            }
        })
        .await;
        mic.stop();
        store::save_voice(&self.dir, &print?)
            .map_err(|e| format!("Your voice could not be saved: {e}"))
    }

    pub(super) fn cancel_learning(&self) {
        if let Some(t) = self.learning.lock().unwrap().take() {
            t.abort();
        }
        self.refresh_voice();
        self.restart_listening();
    }

    pub(super) fn forget_voice(&self) {
        if let Err(e) = store::forget_voice(&self.dir) {
            self.fail(&format!("Your voice could not be deleted: {e}"));
        }
        self.refresh_voice();
        self.restart_listening();
    }
}
