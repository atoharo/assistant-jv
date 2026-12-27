//! PCM audio and WAV helpers (16-bit mono is the interchange format everywhere).

use crate::error::{Error, Result};

pub const SAMPLE_RATE: u32 = 16_000;

/// Mono signed-16-bit PCM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pcm {
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

impl Pcm {
    pub fn new(sample_rate: u32, samples: Vec<i16>) -> Self {
        Self {
            sample_rate,
            samples,
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / self.sample_rate.max(1) as u64
    }

    /// From little-endian s16 bytes (an odd trailing byte is dropped).
    pub fn from_s16le(sample_rate: u32, bytes: &[u8]) -> Self {
        let samples = (0..bytes.len() / 2)
            .map(|i| i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
            .collect();
        Self {
            sample_rate,
            samples,
        }
    }

    pub fn to_wav(&self) -> Vec<u8> {
        let data_len = (self.samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.extend_from_slice(&(self.sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in &self.samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// Parse a PCM WAV (16-bit; multi-channel input is down-mixed to mono).
    pub fn from_wav(bytes: &[u8]) -> Result<Self> {
        let bad = |m: &str| Error::InvalidAction(format!("invalid WAV: {m}"));
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(bad("missing RIFF/WAVE header"));
        }
        let (mut pos, mut fmt, mut data) = (12usize, None, None);
        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let body = pos + 8;
            let end = (body + len).min(bytes.len());
            match id {
                b"fmt " if end - body >= 16 => {
                    let b = &bytes[body..end];
                    fmt = Some((
                        u16::from_le_bytes([b[0], b[1]]),
                        u16::from_le_bytes([b[2], b[3]]),
                        u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                        u16::from_le_bytes([b[14], b[15]]),
                    ));
                }
                b"data" => data = Some(&bytes[body..end]),
                _ => {}
            }
            pos = body + len + (len & 1);
        }
        let (format, channels, rate, bits) = fmt.ok_or_else(|| bad("no fmt chunk"))?;
        let data = data.ok_or_else(|| bad("no data chunk"))?;
        if format != 1 || bits != 16 || channels == 0 {
            return Err(bad("only 16-bit PCM is supported"));
        }
        let all = Pcm::from_s16le(rate, data).samples;
        let ch = channels as usize;
        let samples = if ch == 1 {
            all
        } else {
            all.chunks_exact(ch)
                .map(|f| (f.iter().map(|s| *s as i32).sum::<i32>() / ch as i32) as i16)
                .collect()
        };
        Ok(Pcm {
            sample_rate: rate,
            samples,
        })
    }

    /// Linear resample to `rate` (good enough for speech recognition).
    pub fn resample(&self, rate: u32) -> Pcm {
        if rate == self.sample_rate || self.samples.is_empty() {
            return Pcm {
                sample_rate: rate,
                samples: self.samples.clone(),
            };
        }
        let n = (self.samples.len() as u64 * rate as u64 / self.sample_rate as u64) as usize;
        let ratio = self.sample_rate as f64 / rate as f64;
        let samples = (0..n)
            .map(|i| {
                let pos = i as f64 * ratio;
                let a = pos.floor() as usize;
                let b = (a + 1).min(self.samples.len() - 1);
                let t = pos - a as f64;
                (self.samples[a] as f64 * (1.0 - t) + self.samples[b] as f64 * t) as i16
            })
            .collect();
        Pcm {
            sample_rate: rate,
            samples,
        }
    }
}

/// Has an engine a cheaper way to look at a short clip (used to check for the assistant's name)?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quick {
    /// No: every check costs a full transcription.
    #[default]
    None,
    /// The same model does both; only cutting the clip short saves anything.
    Same,
    /// A smaller, faster model is loaded next to the main one.
    Separate,
}

/// Tells for each following piece of sound (16 kHz) whether someone is talking in it. Keeps state.
pub type SpeechDetector = Box<dyn FnMut(&[i16]) -> bool + Send>;

/// Speech-to-text.
#[async_trait::async_trait]
pub trait Stt: Send + Sync {
    fn name(&self) -> &str;
    async fn transcribe(&self, pcm: &Pcm) -> Result<String>;
    /// A transcript of an utterance that is still being spoken. `Ok(None)` means "skip this one"
    /// (an engine that is still busy with an earlier request should not queue a partial in front
    /// of the final). The default just transcribes.
    async fn transcribe_partial(&self, pcm: &Pcm) -> Result<Option<String>> {
        self.transcribe(pcm).await.map(Some)
    }
    /// See [`Quick`].
    fn quick(&self) -> Quick {
        Quick::None
    }
    /// A rough transcript from the lightest installed model, to look for the assistant's name.
    async fn transcribe_quick(&self, pcm: &Pcm) -> Result<String> {
        self.transcribe(pcm).await
    }
    /// Could this clip be a person talking? `false` saves a recognition on music, a fan or a
    /// keyboard. Must be cheap. The default does not judge.
    async fn is_speech(&self, _pcm: &Pcm) -> bool {
        true
    }
    /// A detector that follows the live microphone and tells speech from music, a fan or a street.
    /// `None`: only loudness is available. Loads a small model: call it off the async threads.
    fn detector(&self) -> Option<SpeechDetector> {
        None
    }
    /// Load models now, so the first request does not wait for them.
    async fn prepare(&self) -> Result<()> {
        Ok(())
    }
}

/// Text-to-speech: speaks `text` and returns when playback has finished.
/// Dropping the returned future stops the speech.
#[async_trait::async_trait]
pub trait Tts: Send + Sync {
    fn name(&self) -> &str;
    async fn speak(&self, text: &str) -> Result<()>;
    /// `text` will be spoken next: get it ready while something else is still heard, so that there
    /// is no gap. Returns at once.
    fn prepare(&self, _text: &str) {}
    /// Go quiet at once but keep the place, until [`Tts::resume`], [`Tts::stop`] or
    /// [`MAX_HOLD`](crate::playback::MAX_HOLD). What is spoken meanwhile waits too. Only for voices
    /// whose [`Tts::take_played`] is `true`.
    fn pause(&self) {}
    fn resume(&self) {}
    /// Drop what is being spoken, also while paused.
    fn stop(&self) {}
    /// Move the measurements of what was played since the last call to the end of `out`. `false`:
    /// this voice can neither be paused nor compared with the microphone.
    fn take_played(&self, _out: &mut Vec<crate::playback::Played>) -> bool {
        false
    }
}

/// How something said in the middle of a task is handed to the model. What the person said comes
/// last, as they said it (see [`said_meanwhile`]).
pub fn meanwhile(task: &str, said: &str) -> String {
    format!(
        "The person said something while you were working on this request: {task}\n\
         That request still stands. Do what they add or change, together with it. First tell them in \
         a few words that you heard it, then go on. If it is plainly not meant for you, ignore it \
         and go on.{MEANWHILE}{said}"
    )
}
const MEANWHILE: &str = "\nThey said: ";

/// Only the person's own words from a message made by [`meanwhile`].
pub fn said_meanwhile(message: &str) -> &str {
    message
        .split_once(MEANWHILE)
        .map_or(message, |(_, said)| said)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCommand {
    Stop,
    Pause,
    Resume,
}

/// Lower-case, punctuation-free, single-spaced form of an utterance.
pub(crate) fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Recognise a bare spoken command (the whole utterance, ignoring case and punctuation).
pub fn parse_command(text: &str) -> Option<VoiceCommand> {
    parse_command_with(text, &[])
}

/// Tagalog small words that carry politeness or emphasis, not meaning ("stop na po", "teka lang").
const PARTICLES: &[&str] = &[
    "po", "ho", "na", "nga", "lang", "muna", "naman", "please", "ha",
];

/// Commands in English, Tagalog and Taglish. Compared after [`strip_particles`], so "itigil mo na
/// po" is "itigil mo". Whole utterances only: "stop the music" is a request, not a command.
const STOP_WORDS: &[&str] = &[
    "stop",
    "stop it",
    "stop that",
    "stop this",
    "stop now",
    "please stop",
    "cancel",
    "cancel it",
    "cancel that",
    "cancel this",
    "abort",
    "never mind",
    "nevermind",
    "forget it",
    "stop veilrig",
    "veilrig stop",
    "stop talking",
    "be quiet",
    // Tagalog and Taglish
    "tigil",
    "tigil mo",
    "itigil",
    "itigil mo",
    "itigil mo yan",
    "itigil mo iyan",
    "itigil mo ito",
    "itigil mo to",
    "tumigil",
    "tumigil ka",
    "hinto",
    "huminto",
    "huminto ka",
    "ihinto",
    "ihinto mo",
    "ihinto mo yan",
    "teka",
    "teka teka",
    "stop mo",
    "stop mo yan",
    "i stop mo",
    "i stop mo yan",
    "istop mo",
    "istop mo yan",
    "cancel mo",
    "cancel mo yan",
    "i cancel",
    "i cancel mo",
    "i cancel mo yan",
    "icancel mo",
    "kanselahin mo",
    "tahimik",
    "tumahimik ka",
];
/// These need their "na" ("tama" alone means "correct", "wag" alone is an answer).
const STOP_EXACT: &[&str] = &[
    "tama na",
    "tama na po",
    "tama na yan",
    "tama na iyan",
    "tama na please",
    "huwag na",
    "wag na",
    "huwag na po",
    "wag na po",
    "huwag na lang",
    "wag na lang",
];
const PAUSE_WORDS: &[&str] = &[
    "pause",
    "hold on",
    "wait",
    "wait a minute",
    "wait a second",
    "pause veilrig",
    "sandali",
    "saglit",
    "pause mo",
    "i pause mo",
    "hintay",
    "antay",
];
const RESUME_WORDS: &[&str] = &[
    "resume",
    "continue",
    "go on",
    "carry on",
    "keep going",
    "tuloy",
    "tuloy mo",
    "ituloy",
    "ituloy mo",
    "ituloy mo yan",
    "magpatuloy",
    "magpatuloy ka",
    "continue mo",
    "i continue mo",
    "i resume mo",
];

/// Drop politeness from both ends and repeated words ("stop stop stop" is "stop").
fn strip_particles(t: &str) -> String {
    let mut w: Vec<&str> = t.split(' ').filter(|w| !w.is_empty()).collect();
    w.dedup();
    while w.len() > 1 && PARTICLES.contains(w.last().unwrap()) {
        w.pop();
    }
    while w.len() > 1 && matches!(w[0], "please" | "ok" | "okay" | "hey" | "oy" | "uy" | "hoy") {
        w.remove(0);
    }
    // "tigil na po yan" is "tigil yan"; keep the command word itself.
    let head = w[..w.len().min(1)].to_vec();
    head.into_iter()
        .chain(
            w.iter()
                .skip(1)
                .copied()
                .filter(|x| !matches!(*x, "po" | "ho" | "nga" | "na" | "muna")),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

/// Like [`parse_command`], with extra words or phrases that also mean "stop" (other languages,
/// house words: `voice.cancel_words`).
pub fn parse_command_with(text: &str, extra_stop: &[String]) -> Option<VoiceCommand> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let bare = strip_particles(&t);
    let is = |list: &[&str]| list.contains(&t.as_str()) || list.contains(&bare.as_str());
    if STOP_EXACT.contains(&t.as_str())
        || is(STOP_WORDS)
        || extra_stop.iter().any(|w| normalize(w) == t)
    {
        Some(VoiceCommand::Stop)
    } else if is(PAUSE_WORDS) {
        Some(VoiceCommand::Pause)
    } else if is(RESUME_WORDS) {
        Some(VoiceCommand::Resume)
    } else {
        None
    }
}

/// What answers "Allow?" / "Shall I send it?" with yes, in English, Tagalog, Taglish and
/// Azerbaijani (`voice.approve_words` adds more). An answer may join several of these ("oo sige,
/// ipadala mo na") but may not contain anything else.
const APPROVE_WORDS: &[&str] = &[
    "yes",
    "yeah",
    "yep",
    "yup",
    "ok",
    "okay",
    "sure",
    "allow",
    "allow it",
    "approve",
    "approved",
    "confirm",
    "confirmed",
    "go ahead",
    "do it",
    "send it",
    "send it now",
    "proceed",
    "yes please",
    "please do",
    "of course",
    "go for it",
    "and send it",
    "go",
    // Tagalog and Taglish
    "oo",
    "opo",
    "oho",
    "oo nga",
    "sige",
    "sige na",
    "sige po",
    "sige nga",
    "tuloy",
    "tuloy mo",
    "tuloy mo na",
    "ituloy mo",
    "ituloy mo na",
    "ituloy",
    "ipadala mo",
    "ipadala mo na",
    "ipadala na",
    "ipadala",
    "padala mo na",
    "send mo",
    "send mo na",
    "i send mo",
    "i send mo na",
    "isend mo",
    "isend mo na",
    "isend na",
    "i send na",
    "gawin mo",
    "gawin mo na",
    "go na",
    "pwede",
    "pwede na",
    "puwede",
    "puwede na",
    "payag ako",
    "okay sige",
    // Azerbaijani
    "bəli",
    "hə",
    "olar",
    "təsdiq",
    "icazə ver",
];
/// What answers it with no (`voice.deny_words` adds more).
const DENY_WORDS: &[&str] = &[
    "no",
    "nope",
    "nah",
    "deny",
    "denied",
    "don t",
    "do not",
    "don t do it",
    "don t send it",
    "do not send it",
    "do not send",
    "don t send",
    "skip",
    "skip it",
    "not now",
    "not yet",
    "no way",
    "later",
    "maybe later",
    "no thanks",
    "no thank you",
    // Tagalog and Taglish
    "huwag",
    "wag",
    "huwag na",
    "wag na",
    "huwag muna",
    "wag muna",
    "huwag mo",
    "wag mo",
    "huwag mong ipadala",
    "wag mong ipadala",
    "huwag mo munang ipadala",
    "wag mo munang ipadala",
    "huwag mo ipadala",
    "wag mo ipadala",
    "wag mo isend",
    "wag mo i send",
    "wag mong i send",
    "wag mong isend",
    "hindi",
    "hindi pa",
    "hindi na",
    "hindi muna",
    "hindi pwede",
    "di pa",
    "ayaw",
    "ayaw ko",
    "ayoko",
    "ayoko muna",
    "mamaya",
    "mamaya na",
    "mamaya na lang",
    "saka na",
    // Azerbaijani
    "yox",
    "xeyr",
];

/// Can `words` be read as phrases of `list` (and polite small words) from start to end?
fn only_phrases(words: &[&str], list: &[String]) -> bool {
    let n = words.len();
    // reach[i]: words[..i] is fully explained; the flag says a real phrase was used, not only
    // politeness.
    let mut reach = vec![None::<bool>; n + 1];
    reach[0] = Some(false);
    for i in 0..n {
        let Some(used) = reach[i] else { continue };
        if matches!(words[i], "po" | "ho" | "please") {
            reach[i + 1] = Some(reach[i + 1].unwrap_or(false) || used);
        }
        for p in list {
            let k = p.split(' ').count();
            if i + k <= n && p.split(' ').eq(words[i..i + k].iter().copied()) {
                reach[i + k] = Some(true);
            }
        }
    }
    reach[n] == Some(true)
}

/// A spoken answer to "Allow?": `Some(true)` for yes, `Some(false)` for no. The whole utterance
/// has to be an answer ("yes", "oo sige ipadala mo na"), never "yes please open the browser", so
/// ordinary speech cannot approve something by accident. A hesitation ("yes...", "okay?") or a
/// mixed answer ("oo pero teka", "yes no") is neither: `None`, and the question stays.
pub fn parse_confirm_answer(text: &str, approve: &[String], deny: &[String]) -> Option<bool> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let words: Vec<&str> = t.split(' ').collect();
    let list = |builtin: &[&str], extra: &[String]| -> Vec<String> {
        builtin
            .iter()
            .map(|w| normalize(w))
            .chain(extra.iter().map(|w| normalize(w)))
            .filter(|w| !w.is_empty())
            .collect()
    };
    // "No" wins a tie, so a word in both lists can never approve.
    if only_phrases(&words, &list(DENY_WORDS, deny)) {
        return Some(false);
    }
    // Trailing off or asking back is not consent.
    let raw = text.trim();
    let unsure = raw.contains('?') || raw.contains('…') || raw.contains("..");
    (!unsure && words.len() <= 8 && only_phrases(&words, &list(APPROVE_WORDS, approve)))
        .then_some(true)
}

/// Is this yes more than one bare word that anyone in the room, or a video, might say? True for a
/// yes together with what is to be done: "yes, send it", "yes go ahead", "oo, ipadala mo".
/// Only meaningful for a text [`parse_confirm_answer`] took as yes.
pub fn is_full_yes(text: &str) -> bool {
    const YES: &[&str] = &[
        "yes", "yeah", "yep", "yup", "ok", "okay", "sure", "oo", "opo", "sige",
    ];
    const ACTION: &[&str] = &[
        "send", "isend", "ahead", "do", "proceed", "allow", "approve", "confirm", "ipadala",
        "padala", "ituloy", "tuloy", "gawin",
    ];
    let t = normalize(text);
    let mut words = t.split(' ').skip_while(|w| matches!(*w, "please" | "po"));
    words.next().is_some_and(|w| YES.contains(&w)) && words.any(|w| ACTION.contains(&w))
}

/// How much of `heard` is covered by `spoken`: the fraction of the distinct words of `heard` that
/// also occur in `spoken` (0.0 to 1.0). Used to recognise the agent's own voice coming back
/// through the microphone. Utterances of fewer than three words are never judged (returns 0.0):
/// "stop" must always get through.
pub fn echo_overlap(heard: &str, spoken: &str) -> f32 {
    let words = |s: &str| -> std::collections::BTreeSet<String> {
        normalize(s)
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    };
    let (h, s) = (words(heard), words(spoken));
    if h.len() < 3 || s.is_empty() {
        return 0.0;
    }
    h.intersection(&s).count() as f32 / h.len() as f32
}

/// Is `heard` (of any length, unlike [`echo_overlap`]) a piece of what was just said aloud?
pub fn is_piece_of(heard: &str, spoken: &str) -> bool {
    let (h, s) = (normalize(heard), normalize(spoken));
    !h.is_empty() && format!(" {s} ").contains(&format!(" {h} "))
}

/// Sentences Whisper makes up on noise and silence (it learned them from video subtitles),
/// compared without punctuation. Whole utterances only.
const MADE_UP: &[&str] = &[
    "you",
    "thank you",
    "thank you very much",
    "thank you so much",
    "thanks",
    "bye",
    "bye bye",
    "thanks for watching",
    "thank you for watching",
    "thank you so much for watching",
    "thanks for listening",
    "thank you for listening",
    "please subscribe",
    "subscribe",
    "please subscribe to my channel",
    "like and subscribe",
    "see you next time",
    "see you in the next video",
    "i ll see you next time",
    "i ll see you in the next video",
    "the end",
    "music",
    "applause",
    "laughter",
    "silence",
    "blank audio",
    "music playing",
    "foreign",
    "inaudible",
    "beep",
    "clicking",
    "typing",
    "salamat sa panonood",
    "maraming salamat sa panonood",
    "salamat po sa panonood",
    "maraming salamat po sa panonood",
    "maraming salamat",
    "maraming salamat po",
    "salamat po",
];
const MADE_UP_PREFIXES: &[&str] = &[
    "subtitles by",
    "subtitle by",
    "captions by",
    "transcribed by",
    "transcription by",
    "subs by",
    "copyright ",
    "www ",
    "for more information visit",
    "huwag kalimutang mag subscribe",
    "wag kalimutang mag subscribe",
    "don t forget to subscribe",
    "don t forget to like",
];

/// Does the text only repeat itself (a decode that got stuck)? "stop stop stop" is not that.
fn is_loop(words: &[&str]) -> bool {
    let n = words.len();
    if n >= 6
        && words
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            * 4
            <= n
    {
        return true;
    }
    // The same phrase of 2 to 8 words at least four times in a row, covering the text.
    (2..=8usize).any(|k| {
        n >= 4 * k
            && words[k..].iter().zip(words).filter(|(a, b)| a == b).count() * 10 >= (n - k) * 9
    })
}

/// Whisper-style models "hear" words in silence ("you", "Thanks for watching."); drop trivial output.
pub fn is_noise(text: &str) -> bool {
    // `to_lowercase` turns the Turkic capital İ into "i" plus a combining dot; drop the dot.
    let t = text.trim().to_lowercase().replace('\u{307}', "");
    let bare = t.trim_matches(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = bare.split_whitespace().collect();
    let plain = normalize(&t);
    is_loop(&words)
        || is_loop(&plain.split(' ').collect::<Vec<_>>())
        || t.chars().filter(|c| c.is_alphanumeric()).count() < 2
        // "[Music]", "(keyboard clicking)", "* sighs *": a description of a sound, not words.
        || (t.starts_with(['[', '(', '*', '♪']) && t.ends_with([']', ')', '*', '♪', '.']))
        || MADE_UP.contains(&plain.as_str())
        || MADE_UP_PREFIXES.iter().any(|p| plain.starts_with(p))
        // The same hallucination in Azerbaijani and Turkish ("thanks for watching"), which Whisper
        // writes for near-silence. Prefixes, because it adds endings ("...təşəkkürlər", "...edirik").
        || ["izlədiyiniz üçün təşək", "izlediğiniz için teşekkür", "izlediğin için teşekkür"]
            .iter()
            .any(|p| bare.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_said_meanwhile_carries_the_task_and_can_be_shown_alone() {
        let m = meanwhile("make a 3D horse", "I also want a rider");
        assert!(m.contains("make a 3D horse") && m.ends_with("I also want a rider"));
        assert_eq!(said_meanwhile(&m), "I also want a rider");
        assert_eq!(said_meanwhile("typed"), "typed");
        // Connections look in the person's words for these; ours must not be taken for them.
        for w in [
            "remember", "forget", "note", "keep", "delete", "remove", "send",
        ] {
            assert!(!meanwhile("", "").to_lowercase().contains(w), "{w}");
        }
    }

    #[test]
    fn whisper_hallucinations_are_noise_but_real_requests_are_not() {
        for junk in [
            "Thank you.",
            "İzlədiyiniz üçün təşəkkürlər",
            "İzlədiyiniz üçün təşəkkürl",
            "İzlədiyiniz üçün təşəkkür edirik!",
            "İzlediğiniz için teşekkürler.",
            "a",
            "",
            "the the the the the the the the",
        ] {
            assert!(is_noise(junk), "{junk:?}");
        }
        for real in [
            "Brauzeri aç, Vikipediyaya gir",
            "Dayan",
            "open the browser",
            "Mesaj göndər",
            "təşəkkürlər, indi brauzeri aç",
        ] {
            assert!(!is_noise(real), "{real:?}");
        }
    }

    #[test]
    fn extra_stop_words_and_echo_overlap() {
        let extra = vec!["Abbrechen".to_string(), "dur dur".to_string()];
        assert_eq!(
            parse_command_with("Abbrechen!", &extra),
            Some(VoiceCommand::Stop)
        );
        assert_eq!(
            parse_command_with("dur, dur", &extra),
            Some(VoiceCommand::Stop)
        );
        assert_eq!(parse_command_with("abbrechen", &[]), None);
        assert_eq!(parse_command_with("", &extra), None);
        assert_eq!(parse_command_with("stop", &extra), Some(VoiceCommand::Stop));
        assert_eq!(
            parse_command_with("wait", &extra),
            Some(VoiceCommand::Pause)
        );

        let said = "I opened the calculator and typed seventeen times twenty three";
        assert!(echo_overlap("opened the calculator and typed seventeen", said) >= 0.99);
        assert!(echo_overlap("opened the calculator and typed it", said) >= 0.8);
        assert!(echo_overlap("now open the browser please", said) < 0.4);
        // Too short to judge: a command is never mistaken for an echo.
        assert_eq!(echo_overlap("stop", "stop everything now"), 0.0);
        assert_eq!(echo_overlap("stop it", "stop it now"), 0.0);
        assert_eq!(echo_overlap("anything at all here", ""), 0.0);
    }

    #[test]
    fn wav_roundtrip() {
        let p = Pcm::new(16_000, vec![0, 1, -1, 32767, -32768]);
        assert_eq!(Pcm::from_wav(&p.to_wav()).unwrap(), p);
        assert_eq!(p.duration_ms(), 0);
        assert_eq!(Pcm::new(16_000, vec![0; 16_000]).duration_ms(), 1000);
    }

    #[test]
    fn rejects_garbage_and_stereo_downmixes() {
        assert!(Pcm::from_wav(b"nope").is_err());
        let mut wav = Pcm::new(8000, vec![100, 300, -100, -300]).to_wav();
        wav[22] = 2; // channels = 2
        let p = Pcm::from_wav(&wav).unwrap();
        assert_eq!(p.samples, vec![200, -200]);
    }

    #[test]
    fn resample_changes_length() {
        let p = Pcm::new(8000, (0..800).map(|i| i as i16).collect());
        let r = p.resample(16_000);
        assert_eq!(r.samples.len(), 1600);
        assert_eq!(r.sample_rate, 16_000);
        assert_eq!(r.samples[0], 0);
    }

    #[test]
    fn from_s16le_ignores_odd_byte() {
        assert_eq!(Pcm::from_s16le(16000, &[1, 0, 2, 0, 9]).samples, vec![1, 2]);
    }

    #[test]
    fn commands() {
        assert_eq!(parse_command("Stop!"), Some(VoiceCommand::Stop));
        assert_eq!(parse_command("  never   mind. "), Some(VoiceCommand::Stop));
        assert_eq!(parse_command("Hold on"), Some(VoiceCommand::Pause));
        assert_eq!(parse_command("Continue"), Some(VoiceCommand::Resume));
        assert_eq!(parse_command("stop the music in spotify"), None);
        assert_eq!(parse_command("open the calculator"), None);
    }

    #[test]
    fn noise_filter() {
        assert!(is_noise(""));
        assert!(is_noise("."));
        assert!(is_noise("You"));
        assert!(is_noise("Thank you."));
        assert!(!is_noise("open firefox"));
    }

    #[test]
    fn commands_in_three_languages() {
        for t in [
            "stop",
            "Stop!",
            "Stop, stop, stop.",
            "stop na",
            "Stop na po.",
            "cancel",
            "I-cancel mo.",
            "tama na",
            "Tama na po!",
            "Tama na 'yan.",
            "itigil mo",
            "Itigil mo na.",
            "itigil mo na po",
            "itigil mo na yan",
            "hinto",
            "Huminto ka.",
            "teka",
            "Teka lang!",
            "teka muna",
            "Teka, teka.",
            "wag na",
            "Huwag na lang.",
            "forget it",
            "tumigil ka na",
        ] {
            assert_eq!(parse_command(t), Some(VoiceCommand::Stop), "{t}");
        }
        for t in [
            "wait",
            "Wait lang.",
            "sandali lang",
            "Sandali.",
            "saglit lang po",
            "hold on",
        ] {
            assert_eq!(parse_command(t), Some(VoiceCommand::Pause), "{t}");
        }
        for t in [
            "continue",
            "ituloy mo",
            "Tuloy mo na.",
            "sige",
            "keep going",
        ] {
            let want = (t != "sige").then_some(VoiceCommand::Resume);
            assert_eq!(parse_command(t), want, "{t}");
        }
        for t in [
            "tama",
            "stop the music",
            "teka may tanong ako",
            "itigil mo ang kanta",
            "hindi",
            "cancel my meeting tomorrow",
            "ang bus ay huminto",
            "tama na ang pagkain natin",
            "wait for me outside",
            "ituloy natin bukas ang meeting",
            "",
        ] {
            assert_eq!(parse_command(t), None, "{t}");
        }
    }

    #[test]
    fn only_a_clear_yes_is_a_yes() {
        let a = |t: &str| parse_confirm_answer(t, &[], &[]);
        for t in [
            "yes",
            "Yes.",
            "Yes, please.",
            "yes yes",
            "Yeah, sure.",
            "okay",
            "Okay.",
            "go ahead",
            "Yes, go ahead.",
            "Yes, send it.",
            "send it",
            "Go ahead and send it.",
            "oo",
            "Oo.",
            "Opo.",
            "Oo, sige.",
            "sige",
            "Sige po.",
            "Sige na.",
            "Sige, ipadala mo na.",
            "tuloy mo",
            "Tuloy mo na.",
            "ituloy mo",
            "ipadala mo na",
            "Ipadala mo na po.",
            "Oo, i-send mo na.",
            "Okay, sige.",
            "send mo na",
            "Yes po.",
            "Opo, sige po.",
        ] {
            assert_eq!(a(t), Some(true), "{t}");
        }
        for t in [
            "no",
            "No.",
            "No, no.",
            "No, don't.",
            "Don't send it.",
            "huwag",
            "Huwag!",
            "wag",
            "Wag muna.",
            "hindi",
            "Hindi pa.",
            "not yet",
            "Not yet.",
            "mamaya na",
            "Mamaya na lang.",
            "Huwag mo munang ipadala.",
            "ayoko",
            "Hindi po.",
            "No, not now.",
            "saka na",
        ] {
            assert_eq!(a(t), Some(false), "{t}");
        }
        for t in [
            "oo pero teka",
            "Oo, pero...",
            "yes but wait",
            "Yes, but change the subject first.",
            "yes no",
            "no yes",
            "oo hindi",
            "Hindi, oo.",
            "okay...",
            "Okay?",
            "Yes?",
            "Sige?",
            "sige teka",
            "sige pero palitan mo muna",
            "oh",
            "uh yes",
            "um",
            "maybe",
            "siguro",
            "baka",
            "hmm",
            "I guess",
            "I said yes to him yesterday",
            "yes that's what she said",
            "oo nga pala may meeting ako",
            "okay so what's next",
            "sure is hot today",
            "yes please open the browser",
            "send it to Ana instead",
            "ipadala mo kay Ana",
            "teka",
            "wait",
            "ano",
            "ano yun",
            "please",
            "po",
            "",
            "yes yes yes yes yes yes yes yes yes",
            "go ahead of me",
            "oo ba",
            "okay lang ako",
            "is that okay",
            "not sure",
            "hindi ako sure",
            "do it tomorrow",
            "parang oo",
            "tama ba",
            "allow me to explain",
        ] {
            assert_eq!(a(t), None, "{t}");
        }
        // A word of the person's own joins in; "no" still wins a tie.
        let own = vec!["tamam".to_string(), "sige".to_string()];
        assert_eq!(parse_confirm_answer("Tamam, sige.", &own, &[]), Some(true));
        assert_eq!(parse_confirm_answer("sige", &own, &own), Some(false));
    }

    #[test]
    fn made_up_text_is_noise_and_requests_with_the_same_words_are_not() {
        for junk in [
            "Thanks for watching!",
            "Thank you for watching.",
            "Please subscribe to my channel.",
            "[Music]",
            "(keyboard clicking)",
            "♪ ♪",
            "* sighs *",
            "Salamat sa panonood!",
            "Maraming salamat po sa panonood.",
            "Subtitles by the Amara.org community",
            "Huwag kalimutang mag-subscribe sa aming channel",
            "I don't know. I don't know. I don't know. I don't know.",
            "ang mga ang mga ang mga ang mga ang mga",
            "Thank you. Thank you. Thank you. Thank you.",
        ] {
            assert!(is_noise(junk), "{junk:?}");
        }
        for real in [
            "stop stop stop",
            "Thank you for watching the kids, now open my mail",
            "oo",
            "Opo.",
            "type music",
            "play music",
            "Buksan mo ang Chrome",
            "no no no",
            "sige sige sige",
            "subscribe me to that newsletter",
            "scroll down scroll down",
        ] {
            assert!(!is_noise(real), "{real:?}");
        }
    }

    #[test]
    fn a_short_piece_of_our_own_speech_is_recognised() {
        assert!(is_piece_of("say stop", "To interrupt me, say stop."));
        assert!(!is_piece_of("top", "To interrupt me, say stop."));
        assert!(!is_piece_of("", "anything"));
    }

    #[test]
    fn a_full_yes_names_what_to_do() {
        for t in [
            "yes, send it",
            "Yes, go ahead.",
            "yes go ahead and send it",
            "oo, ipadala mo",
            "Sige, ituloy mo na.",
            "okay, do it",
            "Opo, i-send mo na.",
        ] {
            assert_eq!(parse_confirm_answer(t, &[], &[]), Some(true), "{t}");
            assert!(is_full_yes(t), "{t}");
        }
        for t in [
            "yes",
            "okay",
            "sure",
            "go",
            "go ahead",
            "send it",
            "sige",
            "sige na",
            "oo",
            "oo sige",
            "pwede",
            "yes please",
            "yes yes",
            "ipadala mo na",
        ] {
            assert_eq!(parse_confirm_answer(t, &[], &[]), Some(true), "{t}");
            assert!(!is_full_yes(t), "{t}");
        }
    }
}
