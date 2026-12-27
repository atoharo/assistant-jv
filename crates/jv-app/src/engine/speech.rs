//! The voice as the rest of the engine sees it: replaceable at run time (it loads after the
//! window is up), and it never reads technical messages aloud.

use async_trait::async_trait;
use jv_chatgpt::Problem;
use jv_speak::Voice;
use std::sync::{Arc, RwLock};
use veilrig_core::Result;
use veilrig_core::audio::Tts;
use veilrig_core::playback::Played;

/// Speaks with the loaded voice; silent until there is one.
#[derive(Clone, Default)]
pub struct Mouth {
    voice: Arc<RwLock<Option<Voice>>>,
}

impl Mouth {
    pub fn set(&self, v: Option<Voice>) {
        let old = std::mem::replace(&mut *self.voice.write().unwrap(), v);
        // Dropping the old voice waits for its thread: not while others wait for the lock.
        drop(old);
    }
    pub fn get(&self) -> Option<Voice> {
        self.voice.read().unwrap().clone()
    }
    pub fn level(&self) -> f32 {
        self.get().map_or(0.0, |v| v.level())
    }
}

#[async_trait]
impl Tts for Mouth {
    fn name(&self) -> &str {
        "assistant-voice"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        match self.get() {
            Some(v) => v
                .say(text)
                .await
                .map_err(|e| veilrig_core::Error::platform(e.to_string())),
            None => Ok(()),
        }
    }
    fn prepare(&self, text: &str) {
        if let Some(v) = self.get() {
            v.prepare(text);
        }
    }
    fn pause(&self) {
        if let Some(v) = self.get() {
            v.pause();
        }
    }
    fn resume(&self) {
        if let Some(v) = self.get() {
            v.resume();
        }
    }
    fn stop(&self) {
        if let Some(v) = self.get() {
            v.stop();
        }
    }
    fn take_played(&self, out: &mut Vec<Played>) -> bool {
        self.get().is_some_and(|v| v.take_played(out))
    }
}

/// The words for a known problem. "Other" problems carry their own explanation.
pub fn problem_text(p: &Problem, message: &str) -> String {
    if *p == Problem::Other {
        let own = message.replace(Problem::Other.marker(), "");
        let own = own.split_whitespace().collect::<Vec<_>>().join(" ");
        let own = own
            .trim_start_matches("Something went wrong.")
            .trim()
            .trim_start_matches("model error:")
            .trim();
        if !own.is_empty() && !own.contains(['{', '<']) {
            return own.chars().take(300).collect();
        }
    }
    jv_chatgpt::plain(p).to_string()
}

/// Replace technical text by something worth hearing.
pub fn plain(text: &str) -> String {
    if let Some(p) = jv_chatgpt::problem_of(text) {
        return problem_text(&p, text);
    }
    let t = text.trim();
    let failed = t.starts_with("Something went wrong.");
    let technical = [
        "http", "error:", "Error", "returned", "::", "{", "platform", "os error",
    ]
    .iter()
    .any(|w| t.contains(w));
    if failed && technical {
        return "Something went wrong. The details are on the screen.".into();
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technical_errors_are_not_read_aloud() {
        assert_eq!(
            plain("Something went wrong. platform error: os error 5"),
            "Something went wrong. The details are on the screen."
        );
        assert_eq!(
            plain("  The file is on your desktop. "),
            "The file is on your desktop."
        );
    }
}
