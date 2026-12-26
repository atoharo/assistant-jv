//! The voice as the rest of the engine sees it: replaceable at run time (it loads after the
//! window is up), and it never reads technical messages aloud.

use async_trait::async_trait;
use jv_speak::Voice;
use std::sync::{Arc, RwLock};
use veilrig_core::Result;
use veilrig_core::audio::Tts;

/// Speaks with the loaded voice; silent until there is one.
#[derive(Clone, Default)]
pub struct Mouth {
    voice: Arc<RwLock<Option<Voice>>>,
}

impl Mouth {
    pub fn set(&self, v: Option<Voice>) {
        *self.voice.write().unwrap() = v;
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
        let text = plain(text);
        if text.is_empty() {
            return Ok(());
        }
        match self.get() {
            Some(v) => v
                .say(&text)
                .await
                .map_err(|e| veilrig_core::Error::platform(e.to_string())),
            None => Ok(()),
        }
    }
}

/// Replace technical text by something worth hearing.
pub fn plain(text: &str) -> String {
    if let Some(p) = jv_chatgpt::problem_of(text) {
        return jv_chatgpt::plain(&p).to_string();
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
