//! Spoken control of Veilrig: utterances become tasks, steering messages or commands.
//!
//! With a name of the person's own (`VoiceConfig::needs_name`) the microphone can stay on all day:
//! an utterance is looked at just far enough to know whether the name was said, and anything else
//! is dropped without a trace: no transcript in an event, a log or a file.

use crate::echo::Overhear;
use crate::tts::{ECHO_WINDOW, Speaker, announce_with};
use crate::vad::{Vad, VadConfig, VadEvent};
use crate::voiceprint::{VoiceId, VoicePrint};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;
use veilrig_agent::{Agent, Session, StartOptions};
use veilrig_core::audio::{
    Pcm, Quick, Stt, VoiceCommand, echo_overlap, is_full_yes, is_noise, is_piece_of, meanwhile,
    parse_command_with, parse_confirm_answer,
};
use veilrig_core::config::{BargeIn, VoiceConfig};
use veilrig_core::confirm::{ConfirmBroker, PendingConfirm};
use veilrig_core::decide::{
    Answer, Called, Decider, HeuristicDecider, NameGate, is_addition, is_courtesy, is_follow_up,
    sounds_like_request,
};

#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// Ready, nothing is being said. `follow_up`: for a few seconds the name is not needed.
    /// Sent at the start and whenever this changes or an utterance has been dealt with.
    Listening {
        follow_up: bool,
    },
    /// Someone started talking (nobody knows yet to whom).
    SpeechStart,
    /// Someone who is probably talking to the assistant (no name needed now) has stopped, and what
    /// they said is being worked out. Followed by [`VoiceEvent::SpeechStart`] if they go on.
    Understanding,
    /// The assistant was called by name and nothing else ("JV?"): answer "Yes?". What is said
    /// next does not need the name.
    Called,
    /// Running transcript of an utterance still being spoken. Never sent while the name is
    /// required: what is not for the assistant is not shown.
    Partial(String),
    /// What was said. When the name is required: only what was understood as a request to the
    /// assistant, without the name.
    Transcript(String),
    Command(VoiceCommand),
    /// A spoken answer to "Allow?": `true` = allowed, `false` = refused.
    Answered(bool),
    /// Someone said a bare "yes" to the waiting question. With the name required, that is not
    /// enough: it takes the name ("JV, yes") or the whole phrase ("yes, send it"). At most once
    /// per question.
    NeedsName,
    /// A yes to a question that may only be answered with the button
    /// ([`VoiceController::voice_may_approve`]). Nothing was approved.
    NeedsButton,
    /// Heard, but judged not to be addressed to Veilrig (`voice.ignore_unaddressed`). The text is
    /// empty when the name is required: other people's talk is not passed on.
    Ignored(String),
    /// The user started talking over a spoken reply, which was cut off.
    BargeIn,
    /// Somebody talks over him, so he went quiet in the middle of his words to listen. Either
    /// [`VoiceEvent::GoesOn`] follows, or he is stopped for good ([`VoiceEvent::BargeIn`]).
    Hushed,
    /// It was nothing for him: he goes on where he stopped.
    GoesOn,
    /// A transcript that was the agent's own voice coming back through the microphone (dropped).
    Echo(String),
    /// A session was started from speech (`early` = before the speaker finished).
    SessionStarted {
        id: Uuid,
        early: bool,
    },
    /// The utterance was sent to the running session as a steering message.
    Steered,
    /// The request was dealt with by the app itself ([`VoiceController::on_request`]).
    Handled,
    /// A problem, as a sentence for the person that says what to do.
    Error(String),
}

type RequestHook = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type BusyHook = Arc<dyn Fn() -> bool + Send + Sync>;
type ApproveHook = Arc<dyn Fn(&PendingConfirm) -> bool + Send + Sync>;
type SessionHook = Arc<dyn Fn(&Session) + Send + Sync>;

pub struct VoiceController {
    agent: Agent,
    stt: Arc<dyn Stt>,
    cfg: VoiceConfig,
    start_while_speaking: bool,
    start_opts: StartOptions,
    on_session: Option<SessionHook>,
    speaker: Option<Arc<Speaker>>,
    decider: Option<Arc<dyn Decider>>,
    confirms: Option<Arc<ConfirmBroker>>,
    on_request: Option<RequestHook>,
    busy: Option<BusyHook>,
    may_approve: Option<ApproveHook>,
    gate: NameGate,
    owner: Option<Owner>,
}

/// The person whose voice was learned.
type Owner = (Arc<dyn VoiceId>, VoicePrint);

/// How much of an utterance is transcribed to find out whether the name is in it.
const NAME_CHECK_MS: usize = 2_500;
/// The end of an utterance is searched for the name too ("open Chrome, JV"), up to this length.
const NAME_AT_END_MS: u64 = 12_000;
/// While the assistant talks, how often the last seconds are searched for "<name>, stop".
const INTERRUPT_CHECK_MS: usize = 1_000;
/// Digital silence for this long from the start: the microphone delivers nothing.
const NO_SOUND_MS: usize = 5_000;
/// A yes that starts this soon after he stopped talking may be the room's echo of his voice.
const ECHO_TAIL: Duration = Duration::from_millis(700);

/// With the name required, recognition starts after this pause, before the person is surely done.
const PAUSE_MS: u32 = 160;
/// A request that reads complete is acted on after this much silence.
/// Short, because being cut off does no harm: the rest is taken as an addition.
const DONE_MS: u32 = 300;
/// "Open Chrome and ...": they are still thinking.
const UNFINISHED_MS: u32 = 1_100;
/// After a request was taken in a short breath, the rest of it begins within this time.
const CONTINUES: Duration = Duration::from_millis(1_500);
/// Paused for somebody: after this much of their talk it is found out whether it is meant for him,
/// instead of waiting for a long story to end.
const CHECK_MS: u32 = 1_500;
/// Paused, nobody talks, and still no decision: something went wrong, so he goes on.
const STUCK: Duration = Duration::from_secs(10);
/// This much sound after his own voice has died away cannot be an echo of him.
const NOT_ECHO_MS: u32 = 300;
/// With this much of a voice it is known that it is not the one that was learned.
const STRANGER_MS: u64 = 900;
/// The owner of the known voice may answer his question without the name for this long.
const OWNER_WINDOW: Duration = Duration::from_secs(30);

/// A look at an utterance that began in a pause.
struct Early {
    no: u64,
    heard: Option<(Context, Heard)>,
    /// They went on talking: do not bother.
    dropped: Arc<AtomicBool>,
    /// It could not be recognised; said when the person is done, not if they go on.
    failed: Option<String>,
    /// [`VoiceEvent::Understanding`] was sent.
    told: bool,
}

/// What was going on when an utterance began.
#[derive(Debug, Clone, Copy, Default)]
struct Context {
    /// Right after the assistant spoke, worked or was called: no name needed.
    follow_up: bool,
    /// The question that was already waiting for a yes or no.
    asking: Option<u64>,
    /// A task was running.
    working: bool,
    /// The assistant was talking.
    playing: bool,
    /// He had only just stopped talking.
    just_spoke: bool,
    /// He had just asked something, or answered his name: any reply is meant for him.
    expected: bool,
    /// He was used within [`OWNER_WINDOW`].
    recent: bool,
    /// It began right after a request was taken: probably the rest of it.
    continues: bool,
    /// The known voice was heard within [`OWNER_WINDOW`].
    owner_recent: bool,
    /// They talked over him and he went quiet: the beginning may hold some of his own words.
    over: bool,
    /// From here on (ms) his voice is gone.
    clean_from: usize,
    /// How much was said after that.
    clean_ms: u32,
}

/// He is paused in the middle of his words.
struct Held {
    since: Instant,
    /// Because of the comparison with his own voice, which can be wrong.
    guessed: bool,
    checked: bool,
}

/// Lets him go on when the loop ends for any reason, also when its task is aborted.
struct LetGo(Option<Arc<Speaker>>);

impl Drop for LetGo {
    fn drop(&mut self) {
        if let Some(sp) = &self.0 {
            sp.resume();
        }
    }
}

/// What the recognisers made of an utterance when the name matters.
enum Heard {
    /// No speech, or nothing that concerns the assistant.
    NotMine,
    Called,
    /// `sure`: the quick look already found the name being used to call.
    Text {
        text: String,
        sure: bool,
        /// It is the voice that was learned.
        owner: bool,
        /// It is certainly another one.
        stranger: bool,
    },
}

enum Job {
    /// What an early look (by number) found; acted on when the person is done.
    Look(u64, Context, Heard),
    /// It could not be recognised.
    LookFailed(u64, String),
    Heard(Context, Heard),
    /// "<name>, stop" was heard while the assistant was talking.
    Interrupt(u64),
    /// While he is paused and they go on talking: is it meant for him?
    Check(u64, bool),
    Partial(u64, String),
    Final(String),
    /// The recogniser failed; `true` when this was the utterance's last chance.
    Failed(String, bool),
    /// The engine skipped a partial (it was busy).
    Skipped,
}

impl VoiceController {
    pub fn new(agent: Agent, stt: Arc<dyn Stt>, cfg: VoiceConfig) -> Self {
        let start_while_speaking = agent.config().agent.start_while_speaking;
        Self {
            gate: NameGate::new(&cfg.wake_words),
            on_request: None,
            busy: None,
            may_approve: None,
            agent,
            stt,
            cfg,
            start_while_speaking,
            start_opts: StartOptions::default(),
            on_session: None,
            speaker: None,
            decider: None,
            confirms: None,
            owner: None,
        }
    }

    /// Let spoken "yes" / "no" answer the question "Allow?" while one is pending (see
    /// [`ConfirmBroker`]). With none pending those words are ordinary speech.
    pub fn with_confirms(mut self, b: Arc<ConfirmBroker>) -> Self {
        self.confirms = Some(b);
        self
    }

    /// Know this voice: its owner may ask for something without saying the name first.
    pub fn with_owner(mut self, id: Arc<dyn VoiceId>, print: VoicePrint) -> Self {
        self.owner = Some((id, print));
        self
    }

    pub fn start_while_speaking(mut self, on: bool) -> Self {
        self.start_while_speaking = on;
        self
    }

    /// Who decides whether speech is addressed to us (only used with `voice.ignore_unaddressed`;
    /// the rule-based decider is used if none is given).
    pub fn with_decider(mut self, d: Arc<dyn Decider>) -> Self {
        self.decider = Some(d);
        self
    }

    /// Called with every understood request (the name already taken out) when no task is running,
    /// before one is started. `true` means the app dealt with it itself, such as "what's our plan
    /// for today" or "mute yourself": no session starts, and the follow-up window opens as usual.
    /// Runs on the voice loop: return quickly.
    pub fn on_request(mut self, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.on_request = Some(Arc::new(f));
        self
    }

    /// `true` while a task runs that this controller did not start (typed, or from before the
    /// microphone was restarted). A bare "stop" then works as well ([`VoiceEvent::Command`], the
    /// app stops the task), and requests go to [`VoiceController::on_request`].
    pub fn busy_when(mut self, f: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.busy = Some(Arc::new(f));
        self
    }

    /// May this question be approved by voice at all? For `false` (money, deleting for good) a
    /// spoken yes only gives [`VoiceEvent::NeedsButton`]; a spoken no still works.
    pub fn voice_may_approve(
        mut self,
        f: impl Fn(&PendingConfirm) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.may_approve = Some(Arc::new(f));
        self
    }

    /// Called with every session the controller starts (to attach UI, kill switches, printers).
    pub fn on_session(mut self, f: impl Fn(&Session) + Send + Sync + 'static) -> Self {
        self.on_session = Some(Arc::new(f));
        self
    }

    /// Speak each session's final answer aloud. The microphone is ignored while speaking.
    pub fn with_speaker(mut self, speaker: Arc<Speaker>) -> Self {
        self.speaker = Some(speaker);
        self
    }

    fn started(&self, s: &Session) {
        if let Some(f) = &self.on_session {
            f(s);
        }
        if let Some(sp) = &self.speaker {
            announce_with(sp, s, self.cfg.narrate);
        }
    }

    pub fn with_start_options(mut self, o: StartOptions) -> Self {
        self.start_opts = o;
        self
    }

    /// Is `text` just the agent's own voice, heard again?
    fn is_echo(&self, text: &str) -> bool {
        self.speaker.as_ref().is_some_and(|sp| {
            echo_overlap(text, &sp.recent_speech(ECHO_WINDOW)) >= self.cfg.echo_overlap
        })
    }

    fn vad_config(&self) -> VadConfig {
        let strict = self.cfg.needs_name();
        VadConfig {
            threshold: self.cfg.vad_threshold,
            silence_ms: if strict {
                self.cfg.silence_ms.max(UNFINISHED_MS)
            } else {
                self.cfg.silence_ms
            },
            pause_ms: if strict { PAUSE_MS } else { 0 },
            ..Default::default()
        }
    }

    /// Process audio until the channel closes. `on_session` is told about each session started.
    /// Returns the last session (if any) so callers can wait on it.
    pub async fn run(
        &self,
        mut audio: mpsc::UnboundedReceiver<Vec<i16>>,
        events: mpsc::UnboundedSender<VoiceEvent>,
    ) -> Option<Session> {
        let emit = |e: VoiceEvent| {
            let _ = events.send(e);
        };
        let detector = {
            let stt = self.stt.clone();
            tokio::task::spawn_blocking(move || stt.detector())
                .await
                .ok()
                .flatten()
        };
        let mut vad = Vad::new(self.vad_config()).with_detector(detector);
        let mut early: Option<Early> = None;
        let mut look_no = 0u64;
        // Looks at utterances that are over: acted on as soon as they are ready.
        let mut over: Vec<u64> = vec![];
        let mut owner_heard: Option<Instant> = None;
        let mut taken: Option<Instant> = None;
        let (jobs_tx, mut jobs) = mpsc::unbounded_channel::<Job>();
        let mut session: Option<Session> = None;
        let mut utterance_no = 0u64;
        let mut finished_no = 0u64;
        let mut samples_since_partial = 0usize;
        let mut early_text: Option<String> = None;
        let partial_every = (self.cfg.partial_interval_ms as usize * 16).max(1); // samples at 16 kHz
        let mut audio_open = true;
        let mut pending_jobs = 0usize;
        // The last moment Veilrig was working or talking: speech soon after is a follow-up.
        let mut last_active: Option<Instant> = None;
        let follow_up = Duration::from_secs(u64::from(self.cfg.follow_up_secs));
        let strict = self.cfg.needs_name();
        let mut context = Context::default();
        // What the last `Listening` event said; `None` while something is being said or decided.
        let mut shown: Option<bool> = None;
        let mut undecided = 0usize;
        let mut was_busy = false;
        let mut was_playing = false;
        // Does what he is saying belong to something the person asked for?
        let mut in_turn = false;
        let mut expected = false;
        let mut spoke_until: Option<Instant> = None;
        let mut nagged: Option<u64> = None;
        let mut since_check = 0usize;
        let mut interrupted_no = 0u64;
        let mut dead_samples = Some(0usize);
        let mut overhear = Overhear::default();
        let mut played = vec![];
        let mut held: Option<Held> = None;
        let _let_go = LetGo(self.speaker.clone());
        // He is talking and the microphone is only watched for somebody else.
        let mut over_him = false;
        {
            // Load the models in the background, so the first request does not wait for them.
            let (stt, tx) = (self.stt.clone(), events.clone());
            tokio::spawn(async move {
                if let Err(e) = stt.prepare().await {
                    let _ = tx.send(VoiceEvent::Error(plain_error(&e)));
                }
            });
        }

        loop {
            if !audio_open && pending_jobs == 0 {
                break;
            }
            if let (Some(h), Some(sp)) = (&held, &self.speaker) {
                // Whatever became of what was heard: unless it stopped him, he goes on. Being here
                // and not at each decision, this cannot be forgotten.
                let deciding = undecided > 0 || early.is_some() || !over.is_empty();
                if !sp.is_paused() {
                    held = None;
                } else if !vad.is_speaking() && (!deciding || h.since.elapsed() > STUCK) {
                    if h.guessed {
                        overhear.false_alarm(Instant::now());
                    }
                    held = None;
                    sp.resume();
                    emit(VoiceEvent::GoesOn);
                }
            }
            // `talking`: he is in the middle of something; `playing`: he can be heard.
            let talking = self.speaker.as_ref().is_some_and(|s| s.is_speaking());
            let playing = talking && held.is_none();
            let working = session.as_ref().is_some_and(|s| !s.state().is_terminal());
            let elsewhere = self.busy.as_ref().is_some_and(|f| f());
            let is_open = |t: Option<Instant>| t.is_some_and(|t| t.elapsed() < follow_up);
            if strict {
                // The window opens when he is done with something that was asked of him, not for
                // the whole time he works (a phone call next to a long task would steer it), and
                // not after a reminder or a greeting, unless he ended with a question.
                let at_work = working || elsewhere;
                if was_busy && !at_work {
                    last_active = Some(Instant::now());
                }
                if talking && !was_playing {
                    in_turn = at_work || was_busy || is_open(last_active);
                }
                if was_playing && !talking {
                    spoke_until = Some(Instant::now());
                    let asked = self
                        .speaker
                        .as_ref()
                        .and_then(|s| s.last_sentence())
                        .is_some_and(|s| s.trim_end().ends_with('?'));
                    if asked || in_turn {
                        last_active = Some(Instant::now());
                        expected = asked;
                    }
                }
                was_busy = at_work;
            } else if playing || working {
                last_active = Some(Instant::now());
            }
            was_playing = talking;
            let window = is_open(last_active);
            if !vad.is_speaking() && undecided == 0 && audio_open && !(strict && talking) {
                let open = !strict || window;
                if shown != Some(open) {
                    shown = Some(open);
                    emit(VoiceEvent::Listening { follow_up: open });
                }
            }
            // Wake up when the window closes, also when no sound arrives.
            let closes = last_active.map_or_else(Instant::now, |t| t + follow_up);
            tokio::select! {
                                                        _ = tokio::time::sleep_until(closes.into()), if strict && window => {}
                                                        chunk = audio.recv(), if audio_open => match chunk {
                                                            None => {
                                                                audio_open = false;
                                                                if let Some(e) = early.take() {
                                                                    match e.heard {
                                                                        Some((c, h)) => {
                                                                            pending_jobs += 1;
                                                                            undecided += 1;
                                                                            let _ = jobs_tx.send(Job::Heard(c, h));
                                                                        }
                                                                        None => over.push(e.no),
                                                                    }
                                                                }
                                                            }
                                                            // While the agent talks, either ignore the microphone (the original behaviour)
                                                            // or listen with a higher bar so it does not hear itself.
                                                            Some(_) if playing && self.cfg.barge_in == BargeIn::Off => {
                                                                if strict {
                                                                    // What was finished before he began to talk still counts.
                                                        if vad.silent_ms() >= DONE_MS && let Some(e) = early.take() {
                                                            match e.heard {
                                                                Some((c, h)) => {
                                                                    pending_jobs += 1;
                                                                    undecided += 1;
                                                                    let _ = jobs_tx.send(Job::Heard(c, h));
                                                                }
                                                                None => over.push(e.no),
                                                            }
                                                        }
                                                        drop_look(&mut early);
                                                                    vad.reset(); // half a sentence from before does not join the next one
                                                                }
                                                            }
                                                            // The microphone was closed or changed.
                                                            Some(samples) if samples.is_empty() => {
                                                                drop_look(&mut early);
                                                                vad.reset();
                                                                dead_samples = Some(0);
                                                                overhear.new_microphone();
                                                            }
                                                            Some(samples) => {
                                                                if let Some(n) = dead_samples {
                                                                    if samples.iter().any(|s| *s != 0) {
                                                                        dead_samples = None;
                                                                    } else if n + samples.len() >= NO_SOUND_MS * 16 {
                                                                        dead_samples = None;
                                                                        emit(VoiceEvent::Error("The microphone is on, but no sound comes in. Allow the microphone for this app in your system's privacy settings, or choose another microphone, then turn listening off and on again.".into()));
                                                                    } else {
                                                                        dead_samples = Some(n + samples.len());
                                                                    }
                                                                }

            if let Some(sp) = self.speaker.as_ref().filter(|_| strict && self.cfg.barge_in != BargeIn::Off)
                && sp.take_played(&mut played)
            {
                overhear.played(&played);
                played.clear();
                let playing = sp.is_speaking() && !sp.is_paused();
                // He finished in the moment somebody began: what they said so far is not lost.
                let begun = over_him && !playing && held.is_none() && overhear.suspects();
                let sound = if begun { overhear.sound() } else { vec![] };
                let voice = !playing || vad.hears_voice(&samples);
                let somebody = overhear.microphone(&samples, Instant::now(), playing, voice);
                let first = playing && !over_him;
                over_him = playing;
                // They were talking before he began: he lets them finish.
                let waits = first && vad.is_speaking() && vad.silent_ms() < DONE_MS && !context.just_spoke && !context.over;
                if waits && sp.pause() {
                    (context.over, context.just_spoke) = (true, true);
                    held = Some(Held { since: Instant::now(), guessed: false, checked: false });
                    over_him = false;
                    emit(VoiceEvent::Hushed);
                } else {
                    if first {
                        // What was finished before he began to talk still counts.
                        if vad.silent_ms() >= DONE_MS && let Some(e) = early.take() {
                            match e.heard {
                                Some((c, h)) => {
                                    pending_jobs += 1;
                                    undecided += 1;
                                    let _ = jobs_tx.send(Job::Heard(c, h));
                                }
                                None => over.push(e.no),
                            }
                        }
                        drop_look(&mut early);
                        vad.reset();
                        overhear.start();
                    }
                    if somebody || begun {
                        let sound = if begun { sound } else { overhear.sound() };
                        utterance_no += 1;
                        samples_since_partial = 0;
                        early_text = None;
                        self.agent.note_activity();
                        shown = None;
                        since_check = 0;
                        let settle = overhear.echo_ms();
                        context = Context {
                            asking: self.confirms.as_ref().and_then(|b| b.pending()).map(|p| p.id),
                            working: working || elsewhere,
                            just_spoke: true,
                            over: true,
                            clean_from: sound.len() / 16 + settle as usize,
                            recent: last_active.is_some_and(|t| t.elapsed() < OWNER_WINDOW),
                            continues: taken.is_some_and(|t| t.elapsed() < CONTINUES),
                            owner_recent: owner_heard.is_some_and(|t| t.elapsed() < OWNER_WINDOW),
                            ..Context::default()
                        };
                        drop_look(&mut early);
                        vad.begin(sound, settle as u32);
                        overhear.start();
                        over_him = false;
                        emit(VoiceEvent::SpeechStart);
                        if somebody && sp.pause() {
                            held = Some(Held { since: Instant::now(), guessed: true, checked: false });
                            emit(VoiceEvent::Hushed);
                        }
                        if somebody {
                            continue; // these samples are part of what was handed over
                        }
                    } else if playing {
                        continue;
                    }
                }
                }
                                                                    let was_speaking = vad.is_speaking();
                                                                    let n = samples.len();
                                                                    vad.set_threshold(match (playing, self.cfg.barge_in) {
                                                                        (true, BargeIn::Auto) => self.cfg.vad_threshold * self.cfg.barge_in_factor.max(1.0),
                                                                        _ => self.cfg.vad_threshold,
                                                                    });
                                                                    for ev in vad.push(&samples) {
                                                                        match ev {
                                                                            VadEvent::SpeechStart => {
                                                                                utterance_no += 1;
                                                                                samples_since_partial = 0;
                                                                                early_text = None;
                                                                                // Wake the screen sampler (if enabled) so a recent frame is ready.
                                                                                self.agent.note_activity();
                                                                                shown = None;
                                                                                since_check = 0;
                                                                                context = Context {
                                                                                    follow_up: window && !playing,
                                                                                    asking: self.confirms.as_ref().and_then(|b| b.pending()).map(|p| p.id),
                                                                                    working: working || elsewhere,
                                                                                    playing,
                                                                                    just_spoke: talking || spoke_until.is_some_and(|t| t.elapsed() < ECHO_TAIL),
                                                                                    expected,
                                                                                    recent: last_active.is_some_and(|t| t.elapsed() < OWNER_WINDOW),
                                                                                    continues: taken.is_some_and(|t| t.elapsed() < CONTINUES),
                    owner_recent: owner_heard.is_some_and(|t| t.elapsed() < OWNER_WINDOW),
                                                                                    ..Context::default()
                                                                                };
                                                                                if playing && strict {
                                                                                    // Only "<name>, stop" interrupts; see Job::Interrupt.
                                                                                } else if playing {
                                                                                    if let Some(sp) = &self.speaker {
                                                                                        sp.stop();
                                                                                    }
                                                                                    emit(VoiceEvent::BargeIn);
                                                                                }
                                                                                emit(VoiceEvent::SpeechStart);
                                                                            }
                                                                            VadEvent::Pause(pcm) => {
                                                                                drop_look(&mut early);
                                                                                look_no += 1;
                                                                                pending_jobs += 1;
                                                                                undecided += 1;
                                                                                context.clean_ms = vad.clean_ms();
                                                                                let dropped = Arc::new(AtomicBool::new(false));
                                                                                early = Some(Early { no: look_no, heard: None, dropped: dropped.clone(), told: false, failed: None, });
                                                                                self.spawn_look(look_no, pcm, context, dropped, jobs_tx.clone());
                                                                            }
                                                                            VadEvent::Resume => {
                                                                                if early.as_ref().is_some_and(|e| e.told) {
                                                                                    emit(VoiceEvent::SpeechStart);
                                                                                }
                                                                                drop_look(&mut early);
                                                                            }
                                                                            VadEvent::End(_) if early.is_some() => {
                                                                                finished_no = utterance_no;
                                                                                if let Some(e) = early.take() {
                                                                                    match e.heard {
                                                                                        Some((c, h)) => {
                                                                                            pending_jobs += 1;
                                                                                            undecided += 1;
                                                                                            let _ = jobs_tx.send(Job::Heard(c, h));
                                                                                        }
                                                                                        None => over.push(e.no),
                                                                                    }
                                                                                }
                                                                            }
                                                                            VadEvent::End(pcm) => {
                                                                                finished_no = utterance_no;
                                                                                pending_jobs += 1;
                                                                                undecided += 1;
                                                                                context.clean_ms = vad.clean_ms();
                                                                                if strict {
                                                                                    self.spawn_hear(pcm, context, jobs_tx.clone());
                                                                                } else {
                                                                                    self.spawn_final(pcm, jobs_tx.clone());
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                    if early.as_ref().is_some_and(|e| e.failed.is_some()) && vad.silent_ms() >= DONE_MS
                                                && let Some(why) = early.take().and_then(|e| e.failed)
                                            {
                                                vad.finish();
                                                finished_no = utterance_no;
                                                emit(VoiceEvent::Error(why));
                                            }
                                            if let Some(e) = early.as_mut()
                                                                        && !e.told && e.heard.is_none() && !playing
                                                                        && (context.follow_up || context.owner_recent || context.over)
                                                                    {
                                                                        e.told = true;
                                                                        emit(VoiceEvent::Understanding);
                                                                    }
                                if early.as_ref().and_then(|e| e.heard.as_ref()).is_some_and(|(c, h)| vad.silent_ms() >= self.wait_for(c, h))
                                                                        && let Some((c, h)) = early.take().and_then(|e| e.heard)
                                                                    {
                                                                        vad.finish();
                                                                        finished_no = utterance_no;
                                                                        pending_jobs += 1;
                                                                        undecided += 1;
                                                                        let _ = jobs_tx.send(Job::Heard(c, h));
                                                                    }
                                                                    if let Some(h) = held.as_mut().filter(|h| !h.checked)
                                                                        && vad.is_speaking() && vad.clean_ms() >= CHECK_MS
                                                                        && let Some(snap) = vad.snapshot()
                                                                    {
                                                                        h.checked = true;
                                                                        pending_jobs += 1;
                                                                        context.clean_ms = vad.clean_ms();
                                                                        self.spawn_check(utterance_no, snap, context, jobs_tx.clone());
                                                                    }
                                                                    if strict && was_speaking && vad.is_speaking() {
                                                                        // His own voice through the speakers may never let an utterance end,
                                                                        // so look for "<name>, stop" in the last seconds while it goes on.
                                                                        since_check += n;
                                                                        if context.playing && playing && since_check >= INTERRUPT_CHECK_MS * 16
                                                                            && let Some(snap) = vad.snapshot() {
                                                                                since_check = 0;
                                                                                pending_jobs += 1;
                                                                                self.spawn_interrupt(utterance_no, tail(&snap, NAME_CHECK_MS), jobs_tx.clone());
                                                                        }
                                                                    } else if was_speaking && vad.is_speaking() {
                                                                        samples_since_partial += n;
                                                                        if samples_since_partial >= partial_every {
                                                                            samples_since_partial = 0;
                                                                            if let Some(snap) = vad.snapshot() {
                                                                                pending_jobs += 1;
                                                                                self.spawn_partial(utterance_no, snap, jobs_tx.clone());
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                            Some(job) = jobs.recv() => {
                                                                pending_jobs -= 1;
                                                                match job {
                                                                    Job::Failed(e, last) => {
                                                                        if last {
                                                                            undecided = undecided.saturating_sub(1);
                                                                        }
                                                                        emit(VoiceEvent::Error(e));
                                                                    }
                                                                    Job::Skipped => {}
                                                                    Job::LookFailed(no, why) => {
                                                            undecided = undecided.saturating_sub(1);
                                                            if let Some(i) = over.iter().position(|n| *n == no) {
                                                                over.remove(i);
                                                                emit(VoiceEvent::Error(why));
                                                            } else if let Some(e) = early.as_mut().filter(|e| e.no == no) {
                                                    e.failed = Some(why);
                                                    if vad.silent_ms() >= DONE_MS && let Some(e) = early.take().and_then(|e| e.failed) {
                                                        vad.finish();
                                                        finished_no = utterance_no;
                                                        emit(VoiceEvent::Error(e));
                                                    }
                                                }
                                            }
                                            Job::Look(no, ctx, heard) => {
                                                                        undecided = undecided.saturating_sub(1);
                                                                        let ended = over.iter().position(|n| *n == no).map(|i| over.remove(i)).is_some();
                                                                        let current = early.as_ref().is_some_and(|e| e.no == no);
                                                                        if ended || (current && vad.silent_ms() >= self.wait_for(&ctx, &heard)) {
                                                                            if current {
                                                                                early = None;
                                                                                vad.finish();
                                                                                finished_no = utterance_no;
                                                                            }
                                                                            pending_jobs += 1;
                                                                            undecided += 1;
                                                                            let _ = jobs_tx.send(Job::Heard(ctx, heard));
                                                                        } else if let Some(e) = early.as_mut().filter(|_| current) {
                                                                            e.heard = Some((ctx, heard));
                                                                        }
                                                                    }
                                                                    Job::Interrupt(no) => {
                                                                        if no == interrupted_no || !self.speaker.as_ref().is_some_and(|s| s.is_speaking()) {
                                                                            continue;
                                                                        }
                                                                        interrupted_no = no;
                                                                        if let Some(sp) = &self.speaker {
                                                                            sp.stop();
                                                                        }
                                                                        if let Some(s) = session.as_ref().filter(|s| !s.state().is_terminal()) {
                                                                            s.stop("stopped by voice");
                                                                        }
                                                                        drop_look(&mut early);
                                                                        vad.reset();
                                                                        finished_no = utterance_no;
                                                                        last_active = Some(Instant::now());
                                                                        emit(VoiceEvent::BargeIn);
                                                                        emit(VoiceEvent::Command(VoiceCommand::Stop));
                                                                    }
                                                                    Job::Check(no, meant) => {
                                                                        // A television, or people talking to each other.
                                                                        if !meant && no == utterance_no && vad.is_speaking()
                                                                            && let (Some(h), Some(sp)) = (&held, &self.speaker) {
                                                                            if h.guessed {
                                                                                overhear.false_alarm(Instant::now());
                                                                            }
                                                                            held = None;
                                                                            drop_look(&mut early);
                                                                            vad.reset();
                                                                            finished_no = utterance_no;
                                                                            sp.resume();
                                                                            emit(VoiceEvent::Ignored(String::new()));
                                                                            emit(VoiceEvent::GoesOn);
                                                                        }
                                                                    }
                                                                    Job::Heard(ctx, heard) => {
                                                                        undecided = undecided.saturating_sub(1);
                                                                        let (text, sure, owner, stranger) = match heard {
                                                                            Heard::NotMine => {
                                                                                emit(VoiceEvent::Ignored(String::new()));
                                                                                continue;
                                                                            }
                                                                            Heard::Called => {
                                                                                expected = true;
                                                                                last_active = Some(Instant::now());
                                                                                self.cut_off(held.is_some(), &emit);
                                                                                emit(VoiceEvent::Called);
                                                                                continue;
                                                                            }
                                                                            Heard::Text { text, sure, owner, stranger } => (text, sure, owner, stranger),
                                                                        };
                                                                        if owner {
                                                                            owner_heard = Some(Instant::now());
                                                                        }
                                                                        let recent = self.speaker.as_ref().map(|sp| sp.recent_speech(ECHO_WINDOW)).unwrap_or_default();
                                                                        let maybe_him = !ctx.over || ctx.clean_ms < NOT_ECHO_MS;
                                                                        if maybe_him && (self.is_echo(&text) || ((ctx.playing || ctx.over) && is_piece_of(&text, &recent))) {
                                                                            emit(VoiceEvent::Echo(String::new()));
                                                                            continue;
                                                                        }
                                                                        let text = if ctx.over { self.without_his_words(text, &recent) } else { text };
                                                                        let called = self.gate.judge(&text);
                                                                        let bare = match &called {
                                                                            Called::Request(r) => r.as_str(),
                                                                            _ => text.as_str(),
                                                                        };
                                                                        // A no counts at any time. A yes counts only for the question that was
                                                                        // already there when the person began to speak, only with the name or
                                                                        // as a whole phrase, and never when it may be his own voice.
                                                                        if let Some((b, q)) = self.confirms.as_ref().and_then(|b| Some((b, b.pending()?)))
                                                                            && let Some(allow) = parse_confirm_answer(bare, &self.cfg.approve_words, &self.cfg.deny_words)
                                                                        {
                                                                            if !allow {
                                                                                if b.resolve(false) {
                                                                                    self.cut_off(held.is_some(), &emit);
                                                                                    last_active = Some(Instant::now());
                                                                                    emit(VoiceEvent::Answered(false));
                                                                                }
                                                                                continue;
                                                                            }
                                                                            if ctx.just_spoke || is_piece_of(&text, &recent) {
                                                                                emit(VoiceEvent::Echo(String::new()));
                                                                                continue;
                                                                            }
                                                                            if ctx.asking != Some(q.id) {
                                                                                emit(VoiceEvent::Ignored(String::new()));
                                                                                continue;
                                                                            }
                                                                            let clear = matches!(called, Called::Request(_)) || is_full_yes(&text);
                                                                            let by_voice = self.may_approve.as_ref().is_none_or(|f| f(&q));
                                                                            if clear && by_voice {
                                                                                if b.pending().is_some_and(|p| p.id == q.id) && b.resolve(true) {
                                                                                    last_active = Some(Instant::now());
                                                                                    emit(VoiceEvent::Answered(true));
                                                                                }
                                                                            } else if clear || nagged != Some(q.id) {
                                                                                nagged = Some(q.id);
                                                                                emit(if by_voice { VoiceEvent::NeedsName } else { VoiceEvent::NeedsButton });
                                                                            } else {
                                                                                emit(VoiceEvent::Ignored(String::new()));
                                                                            }
                                                                            continue;
                                                                        }
                                            let live = session.clone().filter(|s| !s.state().is_terminal());
                                                                        let named = called != Called::No || sure;
                                                                        if let Some(cmd) = parse_command_with(bare, &self.cfg.cancel_words) {
                                                                            // Without the name only what makes him do less: stop and pause.
                                                                            let waiting = self.confirms.as_ref().filter(|b| b.pending().is_some());
                                                                            let busy = live.is_some() || elsewhere || waiting.is_some();
                                                                            let allowed = named || owner || ctx.follow_up || (ctx.over && !stranger) || (busy && cmd != VoiceCommand::Resume);
                                                                            if !allowed || (ctx.playing && !named) {
                                                                                emit(VoiceEvent::Ignored(String::new()));
                                                                                continue;
                                                                            }
                                                                            if let Some(b) = waiting.filter(|_| cmd == VoiceCommand::Stop) {
                                                                                b.resolve(false);
                                                                            }
                                                                            if let Some(sp) = self.speaker.as_ref().filter(|sp| sp.is_speaking() && cmd != VoiceCommand::Resume) {
                                                                                sp.stop();
                                                                                emit(VoiceEvent::BargeIn);
                                                                            }
                                                                            if let Some(s) = &live {
                                                                                match cmd {
                                                                                    VoiceCommand::Stop => s.stop("stopped by voice"),
                                                                                    VoiceCommand::Pause => s.pause(),
                                                                                    VoiceCommand::Resume => s.resume(),
                                                                                }
                                                                            }
                                                                            last_active = Some(Instant::now());
                                                                            emit(VoiceEvent::Command(cmd));
                                                                            continue;
                                                                        }
                                                                        let request = match called {
                                                                            Called::NameOnly => {
                                                                                expected = true;
                                                                                last_active = Some(Instant::now());
                                                                                self.cut_off(held.is_some(), &emit);
                                                                                emit(VoiceEvent::Called);
                                                                                continue;
                                                                            }
                                                                            Called::Request(r) if !is_courtesy(&r) && !is_noise(&r) => r,
                                                                            Called::Request(_) => {
                                                                                last_active = Some(Instant::now()); // "salamat, JV"
                                                                                continue;
                                                                            }
                                                                            // The quick look heard the call; the better one only spelled the
                                                                            // name in a way nobody knows.
                                                                            Called::No if sure && !is_noise(&text) => {
                                                                                match text.split_once(char::is_whitespace) {
                                                                                    Some((name, rest)) if self.gate.maybe(name) => rest.trim().to_string(),
                                                                                    _ => text,
                                                                                }
                                                                            }
                                                                            Called::No
                                                                                if ctx.follow_up
                                                                                    && !ctx.playing
                                                                                    && is_follow_up(&text)
                                                                                    && (ctx.expected || sounds_like_request(&text)) => text,
                                                                            // Said over his voice, or while he works: the person
                                                                            // himself may say anything, others what adds or changes.
                                                                            Called::No
                                                                                if (ctx.over || ctx.working)
                                                                                    && !ctx.playing
                                                                                    && !stranger
                                                                                    && is_follow_up(&text)
                                                                                    && (owner || is_addition(&text, ctx.over)
                                                                                        || (ctx.over && sounds_like_request(&text))) => text,
                                                                            // "... to Ana, about the invoice": the rest of what is being done.
                                                                Called::No
                                                                    if ctx.continues
                                                                        && (live.is_some() || owner)
                                                                        && !ctx.playing
                                                                        && is_follow_up(&text) => text,
                                                                // The person himself: no name needed for a request, a question, or the
                    // answer to one of his own.
                                                                            Called::No
                                                                                if owner
                                                                                    && !ctx.playing
                                                                                    && is_follow_up(&text)
                                                                                    && ((ctx.recent && ctx.expected) || sounds_like_request(&text)) => text,
                                                                            Called::No => {
                                                                                emit(VoiceEvent::Ignored(String::new()));
                                                                                continue;
                                                                            }
                                                                        };
                                                                        last_active = Some(Instant::now());
                                                                        expected = false;
                    taken = Some(Instant::now());
                                                                        emit(VoiceEvent::Transcript(request.clone()));
                                                                        if let Some(sp) = self.speaker.as_ref().filter(|sp| sp.is_speaking()) {
                                                                            sp.stop();
                                                                            emit(VoiceEvent::BargeIn);
                                                                        }
                                                                        if let Some(s) = live {
                                                                            s.send_message(meanwhile(s.task(), &request));
                                                                            emit(VoiceEvent::Steered);
                                                                        } else if self.on_request.as_ref().is_some_and(|f| f(&request)) {
                                                                            emit(VoiceEvent::Handled);
                                                                        } else {
                                                                            let s = self.agent.start(request, self.start_opts.clone());
                                                                            self.started(&s);
                                                                            emit(VoiceEvent::SessionStarted { id: s.id(), early: false });
                                                                            session = Some(s);
                                                                        }
                                                                    }
                                                                    Job::Partial(no, text) => {
                                                                        // Stale partials (older utterance, or after speech ended) are dropped.
                                                                        if no != utterance_no || no <= finished_no || is_noise(&text) {
                                                                            continue;
                                                                        }
                                                                        if self.is_echo(&text) {
                                                                            continue; // never start a task from our own voice
                                                                        }
                                                                        emit(VoiceEvent::Partial(text.clone()));
                                                                        let idle = session.as_ref().is_none_or(|s| s.state().is_terminal());
                                                                        // With filtering on, only first words that are clearly a request (called
                                                                        // by name, a command, "can you ...") may start a task early.
                                                                        let sure = !self.cfg.ignore_unaddressed
                                                                            || HeuristicDecider::new(self.cfg.wake_words.clone()).judge(&text)
                                                                                == Answer::Yes;
                                                                        if self.start_while_speaking
                                                                            && self.on_request.is_none()
                                                                            && sure
                                                                            && idle
                                                                            && early_text.is_none() && text.split_whitespace().count() >= 3 {
                                                                            // A partial transcript may be the start of a longer request: never an instant command.
                                                                            let opts = StartOptions { no_instant: true, ..self.start_opts.clone() };
                                                                            let s = self.agent.start(text.clone(), opts);
                                                                            self.started(&s);
                                                                            emit(VoiceEvent::SessionStarted { id: s.id(), early: true });
                                                                            early_text = Some(text);
                                                                            last_active = Some(Instant::now());
                                                                            session = Some(s);
                                                                        }
                                                                    }
                                                                    Job::Final(text) => {
                                                                        undecided = undecided.saturating_sub(1);
                                                                        if is_noise(&text) {
                                                                            continue;
                                                                        }
                                                                        if self.is_echo(&text) {
                                                                            emit(VoiceEvent::Echo(text));
                                                                            continue;
                                                                        }
                                                                        emit(VoiceEvent::Transcript(text.clone()));
                                                                        // While a question is waiting, a bare "yes" / "no" answers it. It is
                                                                        // never also a task or a correction.
                                                                        if let Some(b) = self.confirms.as_ref().filter(|b| b.pending().is_some()) {
                                                                            let said = parse_confirm_answer(
                                                                                &text,
                                                                                &self.cfg.approve_words,
                                                                                &self.cfg.deny_words,
                                                                            );
                                                                            if said == Some(true)
                                                                                && let Some(f) = &self.may_approve
                                                                                && b.pending().is_some_and(|p| !f(&p))
                                                                            {
                                                                                emit(VoiceEvent::NeedsButton);
                                                                                continue;
                                                                            }
                                                                            if let Some(allow) = said
                                                                                && b.resolve(allow) {
                                                                                    emit(VoiceEvent::Answered(allow));
                                                                                    continue;
                                                                                }
                                                                        }
                                                                        let live = session.clone().filter(|s| !s.state().is_terminal());
                                                                        let command = parse_command_with(&text, &self.cfg.cancel_words);
                                                                        if let (Some(cmd), Some(s)) = (command.clone(), live.as_ref()) {
                                                                            match cmd {
                                                                                VoiceCommand::Stop => s.stop("stopped by voice"),
                                                                                VoiceCommand::Pause => s.pause(),
                                                                                VoiceCommand::Resume => s.resume(),
                                                                            }
                                                                            emit(VoiceEvent::Command(cmd));
                                                                            continue;
                                                                        }
                                                                        if let Some(cmd) = command {
                                                                            if elsewhere {
                                                                                emit(VoiceEvent::Command(cmd)); // the app's own task
                                                                            }
                                                                            continue; // a bare command with nothing running is not a task
                                                                        }
                                                                        // A task already started from these words was judged a request then.
                                                                        if self.cfg.ignore_unaddressed && early_text.is_none() {
                                                                            let decider: Arc<dyn Decider> = self.decider.clone().unwrap_or_else(|| {
                                                                                Arc::new(HeuristicDecider::new(self.cfg.wake_words.clone()))
                                                                            });
                                                                            let in_conversation = last_active.is_some_and(|t| t.elapsed() < follow_up);
                                                                            let act = match decider.addressed_to_me(&text).await {
                                                                                Answer::Yes => true,
                                                                                Answer::No => false,
                                                                                // Cannot tell: a follow-up to what we just did, or background talk.
                                                                                Answer::Unsure => in_conversation,
                                                                            };
                                                                            if !act {
                                                                                emit(VoiceEvent::Ignored(text));
                                                                                continue;
                                                                            }
                                                                        }
                                                                        last_active = Some(Instant::now());
                                                                        match (live, early_text.take()) {
                                                                            (Some(s), Some(early)) => {
                                                                                if early.trim() != text.trim() {
                                                                                    s.send_message(format!("The complete request (supersedes the partial one): {text}"));
                                                                                }
                                                                                emit(VoiceEvent::Steered);
                                                                            }
                                                                            (Some(s), None) => {
                                                                                // A correction: keep what was asked, add what changed.
                                                                                if let Some(sp) = &self.speaker {
                                                                                    sp.stop();
                                                                                }
                                                                                s.send_message(meanwhile(s.task(), &text));
                                                                                emit(VoiceEvent::Steered);
                                                                            }
                                                                            (None, _) if self.on_request.as_ref().is_some_and(|f| f(&text)) => {
                                                                                emit(VoiceEvent::Handled);
                                                                            }
                                                                            (None, _) => {
                                                                                let s = self.agent.start(text, self.start_opts.clone());
                                                                                self.started(&s);
                                                                                emit(VoiceEvent::SessionStarted { id: s.id(), early: false });
                                                                                session = Some(s);
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
        }
        session
    }

    fn spawn_final(&self, pcm: Pcm, tx: mpsc::UnboundedSender<Job>) {
        let stt = self.stt.clone();
        tokio::spawn(async move {
            let job = match stt.transcribe(&pcm).await {
                Ok(t) => Job::Final(t),
                Err(e) => Job::Failed(plain_error(&e), true),
            };
            let _ = tx.send(job);
        });
    }

    /// Find out, as cheaply as possible, whether an utterance concerns the assistant, and what it
    /// says if so.
    fn spawn_hear(&self, pcm: Pcm, ctx: Context, tx: mpsc::UnboundedSender<Job>) {
        let look = self.look(pcm, ctx, Arc::default());
        tokio::spawn(async move {
            let _ = tx.send(match look.await {
                Ok(h) => Job::Heard(ctx, h),
                Err(e) => Job::Failed(plain_error(&e), true),
            });
        });
    }

    /// [`Self::spawn_hear`] in a pause, before it is known whether the person is done.
    fn spawn_look(
        &self,
        no: u64,
        pcm: Pcm,
        ctx: Context,
        dropped: Arc<AtomicBool>,
        tx: mpsc::UnboundedSender<Job>,
    ) {
        let look = self.look(pcm, ctx, dropped);
        tokio::spawn(async move {
            let _ = tx.send(match look.await {
                Ok(h) => Job::Look(no, ctx, h),
                Err(e) => Job::LookFailed(no, plain_error(&e)),
            });
        });
    }

    fn look(
        &self,
        pcm: Pcm,
        ctx: Context,
        dropped: Arc<AtomicBool>,
    ) -> impl Future<Output = veilrig_core::Result<Heard>> + Send + 'static {
        let (stt, gate, cancel, owner) = (
            self.stt.clone(),
            self.gate.clone(),
            self.cfg.cancel_words.clone(),
            self.owner.clone(),
        );
        let recent = self
            .speaker
            .as_ref()
            .filter(|_| ctx.over)
            .map(|sp| sp.recent_speech(ECHO_WINDOW))
            .unwrap_or_default();
        async move { hear(&*stt, &gate, &cancel, &pcm, ctx, owner, &recent, &dropped).await }
    }

    /// They have something to say to him: the rest of what he was saying is dropped.
    fn cut_off(&self, held: bool, emit: &impl Fn(VoiceEvent)) {
        if let Some(sp) = self.speaker.as_ref().filter(|_| held) {
            sp.stop();
            emit(VoiceEvent::BargeIn);
        }
    }

    /// "... second one is I also want a rider": the last words he said before he went quiet are
    /// taken off the front, when what follows then makes sense.
    fn without_his_words(&self, text: String, recent: &str) -> String {
        let makes_sense = |t: &str| {
            self.gate.judge(t) != Called::No
                || parse_command_with(t, &self.cfg.cancel_words).is_some()
                || sounds_like_request(t)
                || is_addition(t, true)
        };
        let mut rest = text.as_str();
        for _ in 0..6 {
            if makes_sense(rest) {
                return rest.to_string();
            }
            let Some((word, more)) = rest.split_once(char::is_whitespace) else {
                break;
            };
            if !is_piece_of(word, recent) {
                break;
            }
            rest = more.trim_start();
        }
        text
    }

    /// See [`Job::Check`].
    fn spawn_check(&self, no: u64, pcm: Pcm, ctx: Context, tx: mpsc::UnboundedSender<Job>) {
        let (stt, gate, cancel, owner) = (
            self.stt.clone(),
            self.gate.clone(),
            self.cfg.cancel_words.clone(),
            self.owner.clone(),
        );
        tokio::spawn(async move {
            let who = who(owner, &pcm, &ctx).await;
            let meant = who == Who::Owner || {
                let from = pcm.duration_ms().saturating_sub(NAME_CHECK_MS as u64) as usize;
                let text = stt
                    .transcribe_quick(&skip(&pcm, from))
                    .await
                    .unwrap_or_default();
                gate.maybe(&text)
                    || (who == Who::Unknown
                        && (parse_command_with(&text, &cancel).is_some()
                            || sounds_like_request(&text)
                            || is_addition(&text, true)))
            };
            let _ = tx.send(Job::Check(no, meant));
        });
    }

    /// A yes to a waiting question cannot be taken back, so there is time for "... no, wait".
    fn approves(&self, text: &str) -> bool {
        let called = self.gate.judge(text);
        let bare = match &called {
            Called::Request(r) => r.as_str(),
            _ => text,
        };
        self.confirms
            .as_ref()
            .is_some_and(|b| b.pending().is_some())
            && parse_confirm_answer(bare, &self.cfg.approve_words, &self.cfg.deny_words)
                == Some(true)
    }

    /// How much silence shows that the person is done, given what they said.
    fn wait_for(&self, ctx: &Context, h: &Heard) -> u32 {
        match h {
            // He is waiting in the middle of a sentence for nothing.
            Heard::NotMine if ctx.over => DONE_MS,
            Heard::Text { text, .. } if unfinished(text) || self.approves(text) => UNFINISHED_MS,
            Heard::Text { .. } => DONE_MS.min(self.cfg.silence_ms),
            // The name alone is often the start of a sentence, and so is what made no sense yet.
            Heard::Called | Heard::NotMine => self.cfg.silence_ms,
        }
    }

    fn spawn_interrupt(&self, no: u64, pcm: Pcm, tx: mpsc::UnboundedSender<Job>) {
        let me = (
            self.stt.clone(),
            self.gate.clone(),
            self.cfg.cancel_words.clone(),
        );
        let recent = self
            .speaker
            .as_ref()
            .map(|sp| sp.recent_speech(ECHO_WINDOW))
            .unwrap_or_default();
        tokio::spawn(async move {
            let (stt, gate, cancel) = me;
            let text = stt.transcribe_quick(&pcm).await.unwrap_or_default();
            let hit = match gate.judge(&text) {
                Called::Request(rest) => {
                    parse_command_with(&rest, &cancel) == Some(VoiceCommand::Stop)
                        || last_words_stop(&gate, &text, &cancel)
                }
                _ => last_words_stop(&gate, &text, &cancel),
            };
            let job = if hit && !is_piece_of(&text, &recent) {
                Job::Interrupt(no)
            } else {
                Job::Skipped
            };
            let _ = tx.send(job);
        });
    }

    fn spawn_partial(&self, no: u64, pcm: Pcm, tx: mpsc::UnboundedSender<Job>) {
        let stt = self.stt.clone();
        tokio::spawn(async move {
            let job = match stt.transcribe_partial(&pcm).await {
                Ok(Some(t)) => Job::Partial(no, t),
                Ok(None) => Job::Skipped,
                Err(e) => Job::Failed(plain_error(&e), false),
            };
            let _ = tx.send(job);
        });
    }
}

fn drop_look(early: &mut Option<Early>) {
    if let Some(e) = early.take() {
        e.dropped.store(true, Ordering::Relaxed);
    }
}

/// Does it stop in the middle of a thought ("open Chrome and", "buksan mo yung")?
fn unfinished(text: &str) -> bool {
    const MORE: &[&str] = &[
        "and", "or", "but", "then", "the", "a", "an", "to", "of", "in", "on", "at", "for", "from",
        "with", "my", "your", "is", "are", "because", "if", "so", "um", "uh", "at", "ang", "ng",
        "i", "want", "need", "can", "could", "would", "also", "gusto", "pati", //
        "sa", "si", "yung", "tapos", "kasi", "mga", "para", "pero", "kung", "saka", "o",
    ];
    let t = text.trim_end();
    t.ends_with([',', '-', '\u{2026}'])
        || t.ends_with("...")
        || t.rsplit(|c: char| !c.is_alphanumeric())
            .find(|w| !w.is_empty())
            .is_some_and(|w| MORE.contains(&w.to_lowercase().as_str()))
}

/// The first `ms` of a clip.
fn head(pcm: &Pcm, ms: usize) -> Pcm {
    let n = (pcm.sample_rate as usize * ms / 1000).min(pcm.samples.len());
    Pcm::new(pcm.sample_rate, pcm.samples[..n].to_vec())
}

/// The last `ms` of a clip.
fn tail(pcm: &Pcm, ms: usize) -> Pcm {
    let n = (pcm.sample_rate as usize * ms / 1000).min(pcm.samples.len());
    Pcm::new(
        pcm.sample_rate,
        pcm.samples[pcm.samples.len() - n..].to_vec(),
    )
}

/// The clip without its first `ms`.
fn skip(pcm: &Pcm, ms: usize) -> Pcm {
    let n = (pcm.sample_rate as usize * ms / 1000).min(pcm.samples.len());
    Pcm::new(pcm.sample_rate, pcm.samples[n..].to_vec())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Who {
    /// The voice that was learned.
    Owner,
    Stranger,
    Unknown,
}

/// Whose voice is it? Only sound without his own voice in it is looked at.
async fn who(owner: Option<Owner>, pcm: &Pcm, ctx: &Context) -> Who {
    let Some((id, print)) = owner.filter(|_| !ctx.playing) else {
        return Who::Unknown;
    };
    let (pcm, speech) = if ctx.over {
        (skip(pcm, ctx.clean_from), u64::from(ctx.clean_ms))
    } else {
        let speech = pcm.duration_ms().saturating_sub(300 + u64::from(PAUSE_MS));
        (pcm.clone(), speech)
    };
    let mine = tokio::task::spawn_blocking(move || print.is_mine(&*id, &pcm, speech))
        .await
        .unwrap_or(false);
    match mine {
        true => Who::Owner,
        false if speech >= STRANGER_MS => Who::Stranger,
        false => Who::Unknown,
    }
}

/// "... and the second one is JV, stop": his own words first, then the person over them.
fn last_words_stop(gate: &NameGate, text: &str, cancel: &[String]) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    (2..=5.min(words.len())).any(|n| {
        let end = words[words.len() - n..].join(" ");
        matches!(gate.judge(&end), Called::Request(r)
            if parse_command_with(&r, cancel) == Some(VoiceCommand::Stop))
    })
}

#[allow(clippy::too_many_arguments)]
async fn hear(
    stt: &dyn Stt,
    gate: &NameGate,
    cancel: &[String],
    pcm: &Pcm,
    ctx: Context,
    owner: Option<Owner>,
    recent: &str,
    dropped: &AtomicBool,
) -> veilrig_core::Result<Heard> {
    if !stt.is_speech(pcm).await {
        return Ok(Heard::NotMine);
    }
    let who = who(owner, pcm, &ctx).await;
    let (owner, stranger) = (who == Who::Owner, who == Who::Stranger);
    if ctx.over && ctx.clean_ms < NOT_ECHO_MS && stt.quick() == Quick::Separate {
        // Short: a cough, or his own voice after all? Then he should go on soon.
        let text = stt.transcribe_quick(&head(pcm, NAME_CHECK_MS)).await?;
        if is_noise(&text) || is_piece_of(&text, recent) {
            return Ok(Heard::NotMine);
        }
    }
    let long = pcm.duration_ms() > NAME_CHECK_MS as u64 + 1_000;
    let over = ctx.over && !stranger;
    let name_needed = (!ctx.follow_up && ctx.asking.is_none() && !owner && !over) || ctx.playing;
    let mut sure = false;
    if name_needed && (stt.quick() == Quick::Separate || (stt.quick() == Quick::Same && long)) {
        let first = if long {
            head(pcm, NAME_CHECK_MS)
        } else {
            pcm.clone()
        };
        let text = stt.transcribe_quick(&first).await?;
        let called = gate.judge(&text);
        if !long && called == Called::NameOnly {
            return Ok(Heard::Called);
        }
        let unnamed_stop = !long && ctx.working && parse_command_with(&text, cancel).is_some();
        sure = called != Called::No;
        let adds = ctx.working && !ctx.playing && !stranger && is_addition(&text, false);
        if !sure && !unnamed_stop && !adds && !gate.maybe(&text) {
            let at_end = long
                && pcm.duration_ms() <= NAME_AT_END_MS
                && gate.maybe(&stt.transcribe_quick(&tail(pcm, NAME_CHECK_MS)).await?);
            if !at_end {
                return Ok(Heard::NotMine);
            }
        }
    }
    if dropped.load(Ordering::Relaxed) {
        return Ok(Heard::NotMine);
    }
    let text = stt.transcribe(pcm).await?;
    if is_noise(&text) {
        return Ok(Heard::NotMine);
    }
    Ok(Heard::Text {
        text,
        sure,
        owner,
        stranger,
    })
}

/// A recogniser problem as a sentence for a person. The technical text goes to the log (it holds
/// paths, addresses and status codes, never speech).
fn plain_error(e: &veilrig_core::Error) -> String {
    use veilrig_core::Error;
    tracing::warn!("speech recognition: {e}");
    let t = e.to_string();
    if matches!(e, Error::Config(_)) {
        "The speech files on this computer are missing or damaged. Open Settings and download the speech pack again.".into()
    } else if t.contains("request failed") || t.contains("returned ") {
        "I could not reach the speech service. Check your connection, then say it again.".into()
    } else {
        "I could not understand that because the speech engine had a problem. Say it again; if it keeps happening, restart the app.".into()
    }
}
