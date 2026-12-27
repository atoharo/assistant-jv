//! Spoken replies: text-to-speech backends and a [`Speaker`] that can be interrupted.
//!
//! Like the microphone, audio output goes through system programs (`aplay`, `paplay`, `pw-play`,
//! `ffplay`, `spd-say`, `espeak-ng`, …) so Veilrig keeps building without native audio libraries.

use async_trait::async_trait;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::task::JoinHandle;
use veilrig_core::audio::Tts;
use veilrig_core::config::{TtsKind, VoiceConfig};
use veilrig_core::playback::{MAX_HOLD, Played};
use veilrig_core::{Error, Result};

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

fn split(cmd: &str) -> Vec<String> {
    cmd.split_whitespace().map(String::from).collect()
}

/// Local speech command that would be used, text not yet appended (for `doctor`).
pub fn detect_speech_command(custom: Option<&str>) -> Option<Vec<String>> {
    if let Some(c) = custom {
        let p = split(c);
        return (!p.is_empty()).then_some(p);
    }
    [
        &["spd-say", "--wait"][..],
        &["espeak-ng"],
        &["espeak"],
        &["say"],
    ]
    .iter()
    .find(|c| on_path(c[0]))
    .map(|c| c.iter().map(|s| s.to_string()).collect())
}

/// What the Windows speech synthesizer (SAPI) runs. The text never becomes part of the script:
/// it travels in an environment variable and the script only reads it, so nothing that is said
/// can be executed.
const SAPI_SCRIPT: &str = "Add-Type -AssemblyName System.Speech; \
    $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
    $s.Speak($env:VEILRIG_SAY)";

/// Plays the WAV file named by `VEILRIG_WAV`.
const WAV_SCRIPT: &str = "(New-Object System.Media.SoundPlayer $env:VEILRIG_WAV).PlaySync()";

/// The marker `detect_player` returns on Windows, where playback is a PowerShell script.
const POWERSHELL_PLAYER: &str = "@powershell";

fn powershell() -> Option<&'static str> {
    ["powershell.exe", "pwsh.exe"]
        .into_iter()
        .find(|p| on_path(p))
}

/// Run a fixed PowerShell script with one value handed over in an environment variable.
async fn run_powershell(script: &str, var: &str, value: &str) -> Result<()> {
    let exe = powershell().ok_or_else(|| Error::Unsupported("PowerShell was not found".into()))?;
    let status = Command::new(exe)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env(var, value)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| Error::platform(format!("cannot run {exe}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::platform(format!("{exe} exited with {status}")))
    }
}

/// Speaks with the Windows built-in voice (SAPI), no extra software needed.
pub struct SapiTts;

#[async_trait]
impl Tts for SapiTts {
    fn name(&self) -> &str {
        "windows-sapi"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        run_powershell(SAPI_SCRIPT, "VEILRIG_SAY", text).await
    }
}

/// The voice that is built into the operating system and needs no program (for `doctor`).
pub fn builtin_voice() -> Option<&'static str> {
    (cfg!(windows) && powershell().is_some()).then_some("Windows speech (SAPI)")
}

/// Audio player that would be used for WAV data (for `doctor`).
pub fn detect_player() -> Option<Vec<String>> {
    if cfg!(windows) && powershell().is_some() {
        return Some(vec![POWERSHELL_PLAYER.into()]);
    }
    [
        &["aplay", "-q"][..],
        &["afplay"],
        &["paplay"],
        &["pw-play"],
        &["ffplay", "-nodisp", "-autoexit", "-loglevel", "quiet"],
    ]
    .iter()
    .find(|c| on_path(c[0]))
    .map(|c| c.iter().map(|s| s.to_string()).collect())
}

/// Removes its file when dropped, including when playback is cancelled.
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn run(cmd: &[String], extra: Option<&str>) -> Result<()> {
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    if let Some(e) = extra {
        c.arg(e);
    }
    let status = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| Error::platform(format!("cannot run {}: {e}", cmd[0])))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::platform(format!("{} exited with {status}", cmd[0])))
    }
}

/// Speaks through a local command: the text is the last argument.
pub struct CommandTts {
    cmd: Vec<String>,
}

impl CommandTts {
    pub fn new(cmd: Vec<String>) -> Self {
        Self { cmd }
    }
}

#[async_trait]
impl Tts for CommandTts {
    fn name(&self) -> &str {
        "command-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        // `--` keeps text that starts with a dash from being read as an option.
        let mut cmd = self.cmd.clone();
        cmd.push("--".into());
        run(&cmd, Some(text)).await
    }
}

/// OpenAI-compatible `POST {base}/audio/speech`, played with a system audio player.
pub struct OpenAiTts {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    voice: String,
    player: Vec<String>,
}

impl OpenAiTts {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        voice: impl Into<String>,
        player: Vec<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
            voice: voice.into(),
            player,
        }
    }

    /// Local-only: a speech server on a loopback IP; no key, no redirects, no proxy.
    pub fn local(
        base_url: impl Into<String>,
        model: impl Into<String>,
        voice: impl Into<String>,
        player: Vec<String>,
    ) -> Result<Self> {
        let base_url = base_url.into();
        crate::stt::require_loopback(&base_url, "the speech server (voice.tts_base_url)")?;
        let mut t = Self::new(base_url, None, model, voice, player);
        t.client = crate::stt::local_client();
        Ok(t)
    }

    /// The synthesized WAV for `text`.
    pub async fn synthesize(&self, text: &str) -> Result<Vec<u8>> {
        let mut rb = self
            .client
            .post(format!("{}/audio/speech", self.base_url))
            .json(&serde_json::json!({
                "model": self.model,
                "input": text,
                "voice": self.voice,
                "response_format": "wav",
            }));
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| Error::model(format!("tts request failed: {e}")))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::model(format!("tts: {e}")))?;
        if !status.is_success() {
            let t: String = String::from_utf8_lossy(&bytes).chars().take(400).collect();
            return Err(Error::model(format!("tts returned {status}: {t}")));
        }
        Ok(bytes.to_vec())
    }
}

#[async_trait]
impl Tts for OpenAiTts {
    fn name(&self) -> &str {
        "openai-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        let wav = self.synthesize(text).await?;
        let path = std::env::temp_dir().join(format!("veilrig-tts-{}.wav", uuid::Uuid::new_v4()));
        std::fs::write(&path, &wav)?;
        let _guard = TempFile(path.clone());
        if self.player.first().map(String::as_str) == Some(POWERSHELL_PLAYER) {
            return run_powershell(WAV_SCRIPT, "VEILRIG_WAV", &path.to_string_lossy()).await;
        }
        run(&self.player, Some(&path.to_string_lossy())).await
    }
}

/// Records what it was asked to say (tests).
#[derive(Default)]
pub struct MockTts {
    pub said: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Tts for MockTts {
    fn name(&self) -> &str {
        "mock-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        self.said.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

/// `None` when speaking is off in the config; an error when it is on but nothing can speak.
pub fn build_tts(cfg: &VoiceConfig) -> Result<Option<Arc<dyn Tts>>> {
    if !cfg.speak {
        return Ok(None);
    }
    // Your own command first; otherwise a program the system has; on Windows its built-in voice.
    let local = || -> Option<Arc<dyn Tts>> {
        if let Some(c) = detect_speech_command(cfg.tts_command.as_deref()) {
            return Some(Arc::new(CommandTts::new(c)));
        }
        (cfg!(windows) && powershell().is_some()).then(|| Arc::new(SapiTts) as Arc<dyn Tts>)
    };
    let remote = || -> Result<Arc<dyn Tts>> {
        let player = detect_player().ok_or_else(|| {
            Error::Unsupported(
                "no audio player found: install alsa-utils (aplay) or pulseaudio-utils (paplay) (Linux)"
                    .into(),
            )
        })?;
        if cfg.local_only {
            return Ok(Arc::new(OpenAiTts::local(
                cfg.tts_base_url(),
                cfg.tts_model(),
                cfg.tts_voice(),
                player,
            )?));
        }
        let key = cfg.tts_api_key();
        if key.is_none() && cfg.tts_base_url.is_none() && cfg.base_url.is_none() {
            return Err(Error::Config("no API key for text-to-speech: set $OPENAI_API_KEY or voice.api_key, point voice.tts_base_url at a local server, or use voice.tts = \"command\"".into()));
        }
        Ok(Arc::new(OpenAiTts::new(
            cfg.tts_base_url(),
            key,
            cfg.tts_model(),
            cfg.tts_voice(),
            player,
        )))
    };
    let tts: Arc<dyn Tts> = match cfg.tts {
        TtsKind::Command => local().ok_or_else(|| {
            Error::Unsupported(
                "no speech command found: install spd-say / espeak-ng, or set voice.tts_command"
                    .into(),
            )
        })?,
        TtsKind::Openai => remote()?,
        TtsKind::Auto => match local() {
            Some(t) => t,
            None => remote()?,
        },
    };
    Ok(Some(tts))
}

/// Trim a reply for speaking: collapse whitespace, drop markdown noise, cut at a sentence.
pub fn prepare_speech(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !matches!(c, '*' | '`' | '#' | '_'))
        .collect();
    let t = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max_chars {
        return t;
    }
    let cut: String = t.chars().take(max_chars).collect();
    match cut.rfind(['.', '!', '?']) {
        Some(i) if i > max_chars / 3 => cut[..=i].to_string(),
        _ => format!("{}…", cut.trim_end()),
    }
}

/// Split text into sentences. A sentence ends at `.`, `!` or `?` followed by whitespace or the
/// end of the text, so "3.5" and "e.g.x" stay whole; very short fragments are joined to the next
/// sentence so the speech engine is never asked to say just "Ok.".
pub fn split_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        cur.push(*c);
        let boundary = matches!(c, '.' | '!' | '?' | '\u{2026}')
            && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if boundary && cur.trim().chars().filter(|c| c.is_alphanumeric()).count() >= 3 {
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    let rest = cur.trim();
    if !rest.is_empty() {
        match out.last_mut() {
            Some(last) if rest.chars().filter(|c| c.is_alphanumeric()).count() < 3 => {
                last.push(' ');
                last.push_str(rest);
            }
            _ => out.push(rest.to_string()),
        }
    }
    out
}

/// Turns streamed text into whole sentences as they complete, so speech can start while the rest
/// of the answer is still being written.
#[derive(Debug, Default)]
pub struct SentenceBuffer {
    pending: String,
    /// Something came out already.
    begun: bool,
}

/// An answer begins with a piece of its first sentence of at least this many words, if there is a
/// comma to break at: that is heard much sooner than the whole sentence.
const FIRST_WORDS: usize = 3;
/// Shorter sentences are made quickly enough as they are.
const LONG_FIRST: usize = 60;

/// Where the first clause ends, when more follows.
fn first_clause(text: &str) -> Option<usize> {
    text.char_indices()
        .filter(|(i, c)| {
            matches!(c, ',' | ';' | ':')
                && text[i + 1..].starts_with(char::is_whitespace)
                && !text[i + 1..].trim().is_empty()
        })
        .map(|(i, _)| i + 1)
        .find(|end| text[..*end].split_whitespace().count() >= FIRST_WORDS)
}

impl SentenceBuffer {
    /// Add streamed text; returns the sentences that are now complete.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.pending.push_str(delta);
        // Everything up to the last sentence ending followed by whitespace is complete; the tail
        // may still grow. (A boundary at the very end of the buffer waits for the next delta, so
        // "3." is not cut before ".5" arrives.)
        let cut = self
            .pending
            .char_indices()
            .filter(|(i, c)| {
                matches!(c, '.' | '!' | '?' | '\u{2026}')
                    && self.pending[i + c.len_utf8()..]
                        .chars()
                        .next()
                        .is_some_and(|n| n.is_whitespace())
            })
            .map(|(i, c)| i + c.len_utf8())
            .next_back();
        // Nothing was said yet and no sentence is complete: a first piece will do.
        let clause = || first_clause(&self.pending).filter(|_| !self.begun);
        let Some(cut) = cut.or_else(clause) else {
            return vec![];
        };
        self.begun = true;
        let done: String = self.pending[..cut].to_string();
        self.pending = self.pending[cut..].trim_start().to_string();
        split_sentences(&done)
    }

    /// The unfinished tail, once the stream has ended.
    pub fn finish(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.pending);
        split_sentences(&rest)
    }
}

/// Speak the final answer (or failure) of `session` when it ends.
pub fn announce(speaker: &Arc<Speaker>, session: &veilrig_agent::Session) {
    announce_with(speaker, session, false);
}

/// Like [`announce`]. With `narrate`, the model's commentary is also spoken, sentence by
/// sentence, while it is still streaming; the final answer is then only added if it says
/// something the commentary did not.
pub fn announce_with(speaker: &Arc<Speaker>, session: &veilrig_agent::Session, narrate: bool) {
    use veilrig_core::event::Event;
    let speaker = speaker.clone();
    let (past, mut rx) = session.subscribe();
    tokio::spawn(async move {
        let mut buf = SentenceBuffer::default();
        let mut narrated = String::new();
        let mut aloud = Aloud {
            speaker: speaker.clone(),
            said: 0,
            cut: false,
        };
        let mut handle = |e: &Event| match e {
            Event::Thinking { text } if narrate => {
                narrated.push_str(text);
                for s in buf.push(text) {
                    aloud.say(&s);
                }
                false
            }
            Event::ActionStarted { .. } if narrate => {
                // A new step starts a new thought: speak what is left of the last one.
                for s in buf.finish() {
                    aloud.say(&s);
                }
                false
            }
            Event::Finished { summary } => {
                if narrate {
                    for s in buf.finish() {
                        aloud.say(&s);
                    }
                    if veilrig_core::audio::echo_overlap(summary, &narrated) < 0.9
                        && !veilrig_core::audio::is_piece_of(summary, &narrated)
                    {
                        for s in split_sentences(summary) {
                            aloud.say(&s);
                        }
                    }
                } else {
                    // After what is being said, not over it.
                    speaker.enqueue_text(summary);
                }
                true
            }
            Event::Error { message } => {
                speaker.enqueue_text(&format!("Something went wrong. {message}"));
                true
            }
            // The person added or corrected something: what was still to be said is out of date,
            // and what comes now is a new answer.
            Event::UserMessage { .. } => {
                speaker.stop();
                buf = SentenceBuffer::default();
                (aloud.said, aloud.cut) = (0, false);
                false
            }
            Event::Stopped { .. } => {
                speaker.stop(); // also what was queued while it was being stopped
                true
            }
            _ => false,
        };
        for e in &past {
            if handle(e) {
                return;
            }
        }
        while let Ok(e) = rx.recv().await {
            if handle(&e) {
                return;
            }
        }
    });
}

/// Reads an answer sentence by sentence, but not a long one to the end: it is on the screen.
struct Aloud {
    speaker: Arc<Speaker>,
    said: usize,
    cut: bool,
}

impl Aloud {
    fn say(&mut self, sentence: &str) {
        if self.cut {
            return;
        }
        let n = sentence.chars().count();
        if self.said > 0 && self.said + n > self.speaker.max_chars {
            self.cut = true;
            self.speaker.enqueue("The rest is on the screen.");
            return;
        }
        self.said += n;
        self.speaker.enqueue(sentence);
    }
}

/// What the speaker is doing; one lock so the queue and the "is a worker running" flag can never
/// disagree (a sentence queued just as the worker finishes is never stranded).
#[derive(Default)]
struct Core {
    queue: VecDeque<String>,
    running: bool,
    worker: Option<JoinHandle<()>>,
    /// Sentences that were played, newest last, with the time each was last heard (for
    /// recognising our own echo).
    recent: VecDeque<(String, Instant)>,
    /// Quiet since, with the place kept.
    paused: Option<Instant>,
}

/// Speaks one sentence at a time, in order; `say` replaces whatever is playing, `enqueue` adds to
/// it, `stop` cuts everything off.
pub struct Speaker {
    tts: Arc<dyn Tts>,
    max_chars: usize,
    core: Arc<Mutex<Core>>,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
    clean: Option<Clean>,
}

type Clean = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// How long a spoken sentence still counts as "what we just said" for echo detection. Long enough
/// to cover playback plus the delay of transcribing it.
pub const ECHO_WINDOW: Duration = Duration::from_secs(10);

impl Speaker {
    pub fn new(tts: Arc<dyn Tts>, max_chars: usize) -> Self {
        Self {
            tts,
            max_chars,
            core: Arc::new(Mutex::new(Core::default())),
            on_error: Arc::new(|e| tracing::warn!("speech failed: {e}")),
            clean: None,
        }
    }

    /// Rewrite every text before it is spoken. `f` gets the whole text as it was given, before
    /// symbols are dropped and it is cut into sentences. An empty result is not spoken.
    pub fn with_clean(mut self, f: Arc<dyn Fn(&str) -> String + Send + Sync>) -> Self {
        self.clean = Some(f);
        self
    }

    fn sentences(&self, text: &str) -> Vec<String> {
        let clean = self.clean.as_ref().map(|f| f(text));
        split_sentences(&prepare_speech(
            clean.as_deref().unwrap_or(text),
            self.max_chars,
        ))
    }

    pub fn on_error(mut self, f: impl Fn(String) + Send + Sync + 'static) -> Self {
        self.on_error = Arc::new(f);
        self
    }

    /// Replace anything being said with `text`. Must be called inside a tokio runtime. A text
    /// with nothing to say in it changes nothing.
    pub fn say(&self, text: &str) {
        let sentences = self.sentences(text);
        if sentences.is_empty() {
            return;
        }
        let mut core = self.core.lock().unwrap();
        // Somebody is talking: the new text waits until they are done, like the old one did.
        let paused = core.paused;
        self.stop_locked(&mut core);
        if paused.is_some() {
            core.paused = paused;
            self.tts.pause();
        }
        self.push_locked(&mut core, sentences);
    }

    /// Add `text` after whatever is already being said.
    pub fn enqueue_text(&self, text: &str) {
        let sentences = self.sentences(text);
        let mut core = self.core.lock().unwrap();
        self.push_locked(&mut core, sentences);
    }

    /// Add one sentence after whatever is already being said.
    pub fn enqueue(&self, sentence: &str) {
        self.enqueue_text(sentence);
    }

    fn push_locked(&self, core: &mut Core, sentences: Vec<String>) {
        let was_empty = core.queue.is_empty();
        let mut sentences = sentences;
        if !core.running
            && let Some(first) = sentences.first_mut().filter(|s| s.len() > LONG_FIRST)
            && let Some(end) = first_clause(first)
        {
            let rest = first.split_off(end).trim_start().to_string();
            sentences.insert(1, rest);
        }
        core.queue
            .extend(sentences.into_iter().filter(|s| !s.is_empty()));
        let Some(next) = core.queue.front() else {
            return;
        };
        if core.running {
            if was_empty {
                self.tts.prepare(next); // the text goes on while the sentence before is heard
            }
            return;
        }
        core.running = true;
        let (tts, state, on_error) = (self.tts.clone(), self.core.clone(), self.on_error.clone());
        core.worker = Some(tokio::spawn(async move {
            loop {
                let (next, then) = {
                    let mut c = state.lock().unwrap();
                    let next = match c.queue.pop_front() {
                        Some(s) => {
                            c.recent.push_back((s.clone(), Instant::now()));
                            while c.recent.len() > 12 {
                                c.recent.pop_front();
                            }
                            s
                        }
                        None => {
                            c.running = false;
                            if c.paused.take().is_some() {
                                tts.resume(); // paused in the very last moment
                            }
                            return;
                        }
                    };
                    (next, c.queue.front().cloned())
                };
                // Speaking is started first, so that it is not kept waiting by the one after it.
                let (spoken, ()) = tokio::join!(biased; tts.speak(&next), async {
                    if let Some(t) = &then {
                        tts.prepare(t);
                    }
                });
                if let Err(e) = spoken {
                    on_error(e.to_string());
                }
                if let Some(last) = state.lock().unwrap().recent.back_mut() {
                    last.1 = Instant::now();
                }
            }
        }));
    }

    /// True while something is queued or being spoken.
    pub fn is_speaking(&self) -> bool {
        self.core.lock().unwrap().running
    }

    /// Go quiet at once and keep the place, if something is being said. False: nothing is.
    pub fn pause(&self) -> bool {
        let mut core = self.core.lock().unwrap();
        if core.running && core.paused.is_none_or(|t| t.elapsed() >= MAX_HOLD) {
            core.paused = Some(Instant::now());
            self.tts.pause();
        }
        core.running
    }

    /// Go on after [`Speaker::pause`].
    pub fn resume(&self) {
        let mut core = self.core.lock().unwrap();
        if core.paused.take().is_some() {
            self.tts.resume();
        }
    }

    /// Quiet in the middle of something ([`Speaker::is_speaking`] stays true).
    pub fn is_paused(&self) -> bool {
        let core = self.core.lock().unwrap();
        core.running && core.paused.is_some_and(|t| t.elapsed() < MAX_HOLD)
    }

    /// See [`Tts::take_played`].
    pub fn take_played(&self, out: &mut Vec<Played>) -> bool {
        self.tts.take_played(out)
    }

    /// The sentence that is playing or was played last.
    pub fn last_sentence(&self) -> Option<String> {
        self.core
            .lock()
            .unwrap()
            .recent
            .back()
            .map(|(s, _)| s.clone())
    }

    /// What was said (still playing at some moment) within `within`, oldest first, as one text. The microphone
    /// can hear this back: see [`veilrig_core::audio::echo_overlap`].
    pub fn recent_speech(&self, within: Duration) -> String {
        let core = self.core.lock().unwrap();
        core.recent
            .iter()
            .filter(|(_, t)| t.elapsed() <= within)
            .map(|(s, _)| s.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn stop_locked(&self, core: &mut Core) {
        core.queue.clear();
        // Before the pause ends, or a moment of the old text would be heard.
        if core.running {
            self.tts.stop();
        }
        if core.paused.take().is_some() {
            self.tts.resume();
        }
        if core.running
            && let Some(last) = core.recent.back_mut()
        {
            last.1 = Instant::now();
        }
        core.running = false;
        if let Some(h) = core.worker.take() {
            h.abort(); // dropping the player kills it
        }
    }

    /// Cut off any speech in progress and forget what was queued.
    pub fn stop(&self) {
        self.stop_locked(&mut self.core.lock().unwrap());
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_text() {
        assert_eq!(
            prepare_speech("**Done**:  opened `calc`.\n", 100),
            "Done: opened calc."
        );
        let long = "First sentence. Second sentence goes on and on and on.";
        assert_eq!(prepare_speech(long, 30), "First sentence.");
        assert_eq!(prepare_speech("abcdefghij klmnop", 8), "abcdefgh…");
    }

    #[test]
    fn sentences_split_at_real_boundaries_only() {
        assert_eq!(
            split_sentences("Opening the app. It costs 3.5 dollars! Is that ok? Yes"),
            [
                "Opening the app.",
                "It costs 3.5 dollars!",
                "Is that ok?",
                "Yes"
            ]
        );
        assert_eq!(
            split_sentences("  one sentence without end "),
            ["one sentence without end"]
        );
        assert_eq!(
            split_sentences("Hello there. Ok."),
            ["Hello there. Ok."],
            "a tiny tail joins the sentence before"
        );
        assert_eq!(
            split_sentences("see e.g.this and v1.2.3 now"),
            ["see e.g.this and v1.2.3 now"]
        );
        assert!(split_sentences("   ").is_empty());
        assert_eq!(
            split_sentences("Wait… what? Fine."),
            ["Wait…", "what?", "Fine."]
        );
    }

    #[test]
    fn an_answer_begins_with_its_first_clause_and_only_that_is_cut() {
        let mut b = SentenceBuffer::default();
        assert!(b.push("Right, sir").is_empty(), "too short to stand alone");
        assert_eq!(b.push(", the horse is"), Vec::<String>::new());
        assert_eq!(b.push(" ready, and "), ["Right, sir, the horse is ready,"]);
        assert!(b.push("it has a saddle, a rider and").is_empty());
        assert_eq!(
            b.push(" a hat. Next"),
            ["and it has a saddle, a rider and a hat."]
        );
        assert_eq!(first_clause("It costs 1,000 pesos, all in,"), Some(21));
        assert_eq!(first_clause("One two three,"), None, "nothing follows yet");
    }

    #[test]
    fn streamed_text_yields_sentences_as_they_complete() {
        let mut b = SentenceBuffer::default();
        assert!(b.push("Opening the ap").is_empty());
        assert!(b.push("p. Then typ").iter().eq(["Opening the app."].iter()));
        assert!(b.push("ing the number").is_empty());
        // The end of the buffer is not a boundary until something follows it: "3." may be "3.5".
        assert!(
            b.push(". Done.")
                .iter()
                .eq(["Then typing the number."].iter())
        );
        assert_eq!(b.finish(), ["Done."]);
        assert!(b.finish().is_empty());
        // Several sentences in one delta.
        let mut b = SentenceBuffer::default();
        assert_eq!(
            b.push("One two three. Four five six. Sev"),
            ["One two three.", "Four five six."]
        );
        assert_eq!(b.finish(), ["Sev"]);
    }

    #[tokio::test]
    async fn speaker_queues_in_order_say_replaces_and_stop_forgets() {
        let m = MockTts::default();
        let said = m.said.clone();
        let sp = Speaker::new(Arc::new(m), 500);
        sp.enqueue("First sentence here.");
        sp.enqueue("Second sentence here.");
        sp.enqueue_text("Third one. And a fourth.");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            *said.lock().unwrap(),
            [
                "First sentence here.",
                "Second sentence here.",
                "Third one.",
                "And a fourth."
            ]
        );
        assert!(!sp.is_speaking(), "the worker ends when the queue is empty");
        // It can be used again after it went idle (nothing is stranded).
        sp.enqueue("Fifth sentence here.");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(said.lock().unwrap().len(), 5);
        // Recent speech is what was started, oldest first, and ages out.
        let recent = sp.recent_speech(Duration::from_secs(5));
        assert!(
            recent.starts_with("First sentence here.") && recent.ends_with("Fifth sentence here.")
        );
        assert_eq!(sp.recent_speech(Duration::from_nanos(1)), "");
    }

    struct Gate(Arc<Mutex<Vec<String>>>);
    #[async_trait]
    impl Tts for Gate {
        fn name(&self) -> &str {
            "gate"
        }
        async fn speak(&self, text: &str) -> Result<()> {
            self.0.lock().unwrap().push(text.to_string());
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn stop_cuts_the_current_sentence_and_drops_the_rest() {
        let log = Arc::new(Mutex::new(vec![]));
        let sp = Speaker::new(Arc::new(Gate(log.clone())), 500);
        sp.say("Alpha beta gamma. Delta epsilon zeta. Eta theta iota.");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(sp.is_speaking());
        sp.stop();
        assert!(!sp.is_speaking());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            *log.lock().unwrap(),
            ["Alpha beta gamma."],
            "nothing after the cut"
        );
        // `say` replaces what is playing with the new text.
        sp.say("One two three. Four five six.");
        tokio::time::sleep(Duration::from_millis(50)).await;
        sp.say("Seven eight nine.");
        tokio::time::sleep(Duration::from_millis(600)).await;
        let l = log.lock().unwrap().clone();
        assert_eq!(
            l,
            ["Alpha beta gamma.", "One two three.", "Seven eight nine."]
        );
    }

    #[tokio::test]
    async fn texts_are_cleaned_whole_before_they_are_cut_up() {
        let m = MockTts::default();
        let said = m.said.clone();
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        let sp = Speaker::new(Arc::new(m), 500).with_clean(Arc::new(move |t: &str| {
            s2.lock().unwrap().push(t.to_string());
            if t.contains("[jv:not_signed_in]") {
                "Please sign in again.".into()
            } else if t.contains("os error") {
                String::new()
            } else {
                t.to_string()
            }
        }));
        sp.say("Oh no. [jv:not_signed_in] Try later.");
        sp.enqueue_text("It broke. platform error: os error 5. Sorry.");
        sp.enqueue_text("All done now.");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            *said.lock().unwrap(),
            ["Please sign in again.", "All done now."]
        );
        assert_eq!(
            seen.lock().unwrap()[0],
            "Oh no. [jv:not_signed_in] Try later."
        );
        assert_eq!(sp.last_sentence().as_deref(), Some("All done now."));
        sp.say("os error 1");
        assert_eq!(sp.last_sentence().as_deref(), Some("All done now."));
    }

    #[tokio::test]
    async fn a_long_sentence_counts_as_recent_from_its_end() {
        let sp = Speaker::new(Arc::new(Gate(Arc::default())), 500);
        sp.say("One long sentence.");
        tokio::time::sleep(Duration::from_millis(280)).await;
        assert!(!sp.is_speaking());
        assert_eq!(
            sp.recent_speech(Duration::from_millis(180)),
            "One long sentence."
        );
    }

    #[tokio::test]
    async fn speaker_speaks_and_stops() {
        let m = MockTts::default();
        let said = m.said.clone();
        let sp = Speaker::new(Arc::new(m), 100);
        sp.say("hello  there");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*said.lock().unwrap(), vec!["hello there".to_string()]);
        sp.say("   ");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(said.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn command_tts_runs_program() {
        assert!(
            CommandTts::new(vec!["true".into()])
                .speak("x")
                .await
                .is_ok()
        );
        assert!(
            CommandTts::new(vec!["false".into()])
                .speak("x")
                .await
                .is_err()
        );
    }
}
