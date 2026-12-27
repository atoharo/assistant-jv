//! Doing things: tasks, the microphone loop, downloads and connections.

use super::{Engine, permissions, speech, words};
use crate::contract::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use veilrig_agent::{Agent, Session, StartOptions};
use veilrig_core::audio::{meanwhile, said_meanwhile};
use veilrig_core::config::{BargeIn, Config, ProviderKind, SttKind};
use veilrig_core::confirm::ConfirmBroker;
use veilrig_core::event::{Event, SessionState};
use veilrig_core::executor::Confirmer;
use veilrig_core::model::ModelProvider;
use veilrig_core::safety::{ConfirmKind, ConfirmRequest};
use veilrig_core::tools::DEFAULT_SYSTEM_PROMPT;
use veilrig_voice::{VoiceCommand, VoiceController, VoiceEvent, mic::Mic, pack};

/// Who is asked before a risky step.
struct Asks {
    person: Arc<ConfirmBroker>,
    full_control: bool,
}

/// With "full control" only these go ahead without a question. Money, deleting, sending and commands
/// always need the person.
fn goes_ahead(kind: ConfirmKind) -> bool {
    matches!(kind, ConfirmKind::Unknown | ConfirmKind::Close)
}

impl Confirmer for Asks {
    fn confirm(&self, action: &veilrig_core::action::Action, reason: &str) -> bool {
        self.person.confirm(action, reason)
    }
    fn confirm_until(
        &self,
        action: &veilrig_core::action::Action,
        reason: &str,
        stop: &AtomicBool,
    ) -> bool {
        self.person.confirm_until(action, reason, stop)
    }
    fn confirm_request(
        &self,
        action: &veilrig_core::action::Action,
        r: &ConfirmRequest,
        stop: &AtomicBool,
    ) -> bool {
        (self.full_control && goes_ahead(r.kind)) || self.person.confirm_request(action, r, stop)
    }
}

/// What was said during a task, so that nothing is said twice.
#[derive(Default)]
pub(super) struct Said {
    /// What ChatGPT wrote since the last step.
    now: String,
}

pub struct Listening {
    task: JoinHandle<()>,
    events: JoinHandle<()>,
    mic: Mic,
}

impl Engine {
    pub(super) fn provider(&self) -> Arc<dyn ModelProvider> {
        #[cfg(test)]
        if let Some(p) = self.pretend.lock().unwrap().clone() {
            return p;
        }
        let m = self.settings().model;
        self.gpt.provider((!m.is_empty()).then_some(m))
    }

    pub(super) fn config(&self) -> Config {
        let s = self.settings();
        let mut c = Config::default();
        // The provider is handed over directly; this only keeps the engine from looking for keys.
        c.provider.kind = ProviderKind::Mock;
        c.agent.show_overlay = false;
        c.agent.confirm_timeout_s = 60;
        c.agent.finish_what_was_asked = true;
        c.agent.resume_after_mouse = true;
        c.agent.max_steps = 150;
        // The picture after each step shows whether it worked, so there is no need for long pauses.
        c.agent.speed = veilrig_core::config::SpeedProfile::Fastest;
        c.agent.settle_max_ms = 700;
        // Small text and buttons stay readable.
        c.agent.max_image_side = 1536;
        // A question is answered sooner without a picture, and each picture is uploaded only once.
        c.agent.picture_when_needed = true;
        c.agent.keep_images = 1;
        c.agent.system_prompt = Some(format!(
            "{}{}",
            DEFAULT_SYSTEM_PROMPT
                .replace("You are Veilrig, an agent that operates", "You operate")
                .replace(
                    "The Veilrig control bar (a pill with a red Stop button) floats at the top of a screen: it is not part of the user's apps, never click it.",
                    "A small blue ring of light may float over the apps: it is you, never click it.",
                ),
            words::persona(&s.assistant_name, &s.user_name, &s.language)
        ));
        c.safety.blocked_window_titles = s.blocked.clone();
        c.safety.confirm_risky = true;
        let v = &mut c.voice;
        v.stt = SttKind::Local;
        v.local_only = true;
        v.model_dir = Some(self.speech_dir().join("hearing"));
        v.language = match s.language.as_str() {
            "en" => Some("en".into()),
            "tl" => Some("tl".into()),
            _ => None,
        };
        v.ignore_unaddressed = true;
        v.wake_words = vec![s.assistant_name.clone()];
        // He goes quiet when somebody talks over him, and listens.
        v.barge_in = BargeIn::Auto;
        // He starts to answer while ChatGPT is still writing.
        v.narrate = true;
        v.speak = true;
        c
    }

    fn agent(&self) -> Result<Agent, String> {
        if permissions::screen() == Permission::Missing {
            return Err("I cannot see your screen yet. Allow Screen Recording for Assistant JV in System Settings, then open the app again.".into());
        }
        if permissions::control() == Permission::Missing {
            return Err("I cannot click or type yet. Allow Accessibility for Assistant JV in System Settings.".into());
        }
        let platform = veilrig_platform::default_platform()
            .map_err(|_| "I cannot reach the screen of this computer.".to_string())?;
        let confirmer = Arc::new(Asks {
            person: self.confirms.clone(),
            full_control: self.settings().full_control,
        });
        let pointer = crate::pointer::shared(&platform);
        Ok(Agent::new(platform, self.provider(), self.config())
            .with_overlay(pointer)
            .with_talk(self.talk.clone())
            .with_confirmer(confirmer)
            .with_extra_tools(self.connect.tools()))
    }

    /// The task that is under way, whoever started it.
    pub(super) fn live_session(&self) -> Option<Session> {
        let c = self.current.lock().unwrap().clone();
        c.filter(|s| !s.state().is_terminal())
    }

    /// Something asked by typing (or by one of the examples).
    pub(super) fn request(&self, text: String) {
        let text: String = text.trim().chars().take(4000).collect();
        if text.is_empty() {
            return;
        }
        // His answer would be heard as the voice that is being learned.
        if self.is_learning() {
            self.cancel_learning();
        }
        if let Some(s) = self.live_session() {
            s.send_message(text);
            return;
        }
        if self.handled_here(&text) {
            return;
        }
        match self.agent() {
            Ok(a) => {
                let session = {
                    let _g = self.rt.enter();
                    a.start(text, StartOptions::default())
                };
                self.follow(&session, true);
            }
            Err(e) => {
                self.say(&e);
                self.fail(&e);
            }
        }
    }

    /// Requests the app answers itself.
    pub(super) fn handled_here(&self, text: &str) -> bool {
        if !veilrig_core::grammar::asks_for_today(text) {
            return false;
        }
        let me = self.arc();
        let turn = self.next_turn();
        self.edit(|l| {
            l.thinking = true;
            l.line = "Your day.".into();
            l.sub = String::new();
            l.problem = None;
        });
        self.rt.spawn(async move {
            let b = me.briefing().await;
            if !me.is_turn(turn) {
                return;
            }
            me.edit(|l| {
                l.thinking = false;
                l.sub = b.clone();
            });
            me.say(&b);
        });
        true
    }

    /// Show and speak what a task does. `announce` is false when the microphone loop already
    /// speaks the answer.
    pub(super) fn follow(&self, session: &Session, announce: bool) {
        self.next_turn();
        *self.current.lock().unwrap() = Some(session.clone());
        if announce {
            let _g = self.rt.enter();
            veilrig_voice::announce_with(&self.speaker, session, true);
        }
        self.edit(|l| {
            l.line = "Right away.".into();
            l.sub = short(session.task(), 160);
            l.side.clear();
            l.side_title = "What I am doing".into();
            l.problem = None;
            l.usage_limit = false;
            l.thinking = true;
            l.hearing = false;
            l.ended = None;
        });
        let me = self.arc();
        let id = session.id();
        let session = session.clone();
        let (past, mut rx) = session.subscribe();
        self.rt.spawn(async move {
            let mut last_said = Said::default();
            let mut done = false;
            for e in past {
                done |= me.event(&e, &mut last_said);
            }
            while !done {
                match rx.recv().await {
                    Ok(e) => done = me.event(&e, &mut last_said),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            let mut c = me.current.lock().unwrap();
            if c.as_ref().is_some_and(|s| s.id() == id) {
                *c = None;
            }
            drop(c);
            me.edit(|l| {
                if session.state() == SessionState::Finished {
                    l.pace = words::pace(&session.pace());
                }
                l.thinking = false;
                l.ended = Some(Instant::now());
            });
        });
    }

    /// Returns true when the task has ended.
    fn event(&self, e: &Event, said: &mut Said) -> bool {
        match e {
            Event::State { state } => {
                match state {
                    SessionState::Paused => self.edit(|l| {
                        l.thinking = false;
                        l.line = "Paused.".into();
                        l.sub = "Say continue, or type what to do.".into();
                    }),
                    SessionState::Running => self.edit(|l| {
                        if l.line == "Paused." {
                            l.line = "Right away.".into();
                            l.sub = String::new();
                        }
                        l.thinking = true;
                    }),
                    _ => {}
                }
                return state.is_terminal();
            }
            // The answer appears as it is written, like it is spoken.
            Event::Thinking { text } => {
                said.now.push_str(text);
                let words = short(&said.now, 400);
                if !words.is_empty() {
                    self.edit(|l| {
                        l.sub = words;
                        l.thinking = false;
                    });
                }
            }
            Event::UserMessage { text } => {
                said.now.clear();
                self.edit(|l| {
                    l.sub = short(said_meanwhile(text), 160);
                    l.thinking = true;
                })
            }
            Event::ActionStarted { action, .. } => {
                let shown = match action {
                    veilrig_core::action::Action::ExtraTool { what, .. } => Some(what.clone()),
                    a if words::worth_showing(a) => Some(words::step(a)),
                    _ => None,
                };
                if let Some(text) = shown {
                    self.edit(|l| push_step(l, text));
                } else {
                    self.edit(|l| l.thinking = false);
                }
                // The list shows the step. Saying it too would keep him from listening.
                said.now.clear();
            }
            Event::ActionFinished {
                action, outcome, ..
            } => {
                let ok = outcome.ok;
                self.edit(|l| {
                    if let Some(s) = l.side.last_mut().filter(|s| s.state == StepState::Now) {
                        s.state = if ok {
                            StepState::Done
                        } else {
                            StepState::Failed
                        };
                    }
                    // Back to ChatGPT for the next step.
                    l.thinking = true;
                });
                if ok
                    && (words::worth_showing(action)
                        || matches!(action, veilrig_core::action::Action::ExtraTool { .. }))
                {
                    self.connect.log(&match action {
                        veilrig_core::action::Action::ExtraTool { what, .. } => what.clone(),
                        a => words::step(a),
                    });
                }
            }
            Event::Finished { summary } => {
                let text = speech::plain(summary);
                self.edit(|l| {
                    l.line = "Done.".into();
                    l.sub = short(&text, 400);
                    finish_steps(l, StepState::Done);
                });
            }
            Event::Stopped { .. } => self.edit(|l| {
                l.line = "Stopped.".into();
                l.sub = "Nothing more will be done until you ask.".into();
                finish_steps(l, StepState::Failed);
            }),
            Event::Error { message } => {
                self.edit(|l| {
                    l.line = "I could not finish that.".into();
                    l.sub = String::new();
                    finish_steps(l, StepState::Failed);
                });
                self.fail(message);
            }
            Event::Frame { .. } => {}
        }
        false
    }

    pub(super) fn ready_list(&self, s: &Settings, l: &super::Live) -> Vec<Step> {
        let st = |ok: bool| {
            if ok {
                StepState::Done
            } else {
                StepState::Waiting
            }
        };
        let item = |text: String, ok: bool| Step {
            text,
            state: st(ok),
        };
        let listening = self.listening.lock().unwrap().is_some();
        let signed = matches!(
            l.account,
            Some(Account::SignedIn {
                plan_enabled: true,
                ..
            })
        );
        let apps = permissions::screen() == Permission::Allowed
            && permissions::control() == Permission::Allowed;
        vec![
            item(
                if l.muted {
                    "Microphone is off".into()
                } else if listening && s.name_free && l.known_voice == KnownVoice::Yes {
                    "Listening for your voice".into()
                } else if listening {
                    format!("Listening for \"{}\"", s.assistant_name)
                } else {
                    "Not listening yet".into()
                },
                listening && !l.muted,
            ),
            item(
                if signed {
                    "ChatGPT connected"
                } else {
                    "ChatGPT not connected"
                }
                .into(),
                signed,
            ),
            item(
                if apps {
                    "Can see and use your apps"
                } else {
                    "Cannot use your apps yet"
                }
                .into(),
                apps,
            ),
            item("Asks before sending, deleting or paying".into(), true),
        ]
    }

    // ---- microphone ----

    pub(super) fn mic_level(&self) -> f32 {
        self.listening
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0.0, |l| l.mic.level())
    }

    pub(super) fn stop_listening(&self) {
        // A start that is still loading must not open the microphone afterwards.
        self.mic_wanted.fetch_add(1, Ordering::SeqCst);
        self.close_microphone();
    }

    fn close_microphone(&self) {
        if let Some(mut l) = self.listening.lock().unwrap().take() {
            l.mic.stop();
            l.task.abort();
            l.events.abort();
        }
    }

    pub(super) fn restart_listening(&self) {
        let me = self.arc();
        self.rt.spawn(async move { me.start_listening().await });
    }

    pub(super) async fn start_listening(&self) {
        let wanted = self.mic_wanted.fetch_add(1, Ordering::SeqCst) + 1;
        let current = || {
            self.mic_wanted.load(Ordering::SeqCst) == wanted
                && self.agreed()
                && self.settings().setup_done
                && !self.live.lock().unwrap().muted
                && !self.is_learning()
        };
        let _one = self.starting.lock().await;
        if !current() {
            return;
        }
        self.close_microphone();
        *self.tried.lock().unwrap() = Some(permissions::all());
        // Still being downloaded: listening starts by itself when it is there.
        if !pack::installed(&self.speech_dir().join("hearing")) {
            return;
        }
        if permissions::microphone() == Permission::Missing {
            return self.cannot_listen("I cannot hear you: the microphone is not allowed. Allow it for Assistant JV in your system settings.");
        }
        let agent = match self.agent() {
            Ok(a) => a,
            Err(e) => return self.cannot_listen(&e),
        };
        let cfg = self.config().voice;
        let stt = {
            let cfg = cfg.clone();
            match tokio::task::spawn_blocking(move || veilrig_voice::build_stt(&cfg)).await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    return self
                        .cannot_listen(&format!("The speech files could not be loaded: {e}"));
                }
                Err(_) => {
                    return self
                        .cannot_listen("The speech files could not be loaded. Restart the app.");
                }
            }
        };
        let owner = {
            let me = self.arc();
            tokio::task::spawn_blocking(move || me.owner())
                .await
                .ok()
                .flatten()
        };
        if !current() {
            return;
        }
        let (mic, audio) = match Mic::start(None) {
            Ok(m) => m,
            Err(e) => {
                return self.cannot_listen(&format!(
                    "I cannot use the microphone: {e}. Check that one is connected."
                ));
            }
        };
        let (hook, mine, busy) = (self.me.clone(), self.me.clone(), self.me.clone());
        let mut controller = VoiceController::new(agent, stt, cfg);
        if let Some((id, print)) = owner {
            controller = controller.with_owner(id, print);
        }
        let controller = controller
            .with_speaker(self.speaker.clone())
            .with_confirms(self.confirms.clone())
            .busy_when(move || busy.upgrade().is_some_and(|e| e.is_running()))
            .voice_may_approve(|p| !words::needs_button(p))
            .on_request(move |t| {
                mine.upgrade().is_some_and(|e| {
                    // One task at a time: words said meanwhile belong to the one under way.
                    if let Some(s) = e.live_session() {
                        s.send_message(meanwhile(s.task(), t));
                        return true;
                    }
                    e.handled_here(t)
                })
            })
            .on_session(move |s| {
                if let Some(e) = hook.upgrade() {
                    e.follow(s, false);
                }
            });
        let (tx, mut rx) = mpsc::unbounded_channel();
        let me = self.me.clone();
        let events = self.rt.spawn(async move {
            while let Some(e) = rx.recv().await {
                let Some(me) = me.upgrade() else { return };
                me.heard(e);
            }
        });
        let task = self.rt.spawn(async move {
            controller.run(audio, tx).await;
        });
        *self.listening.lock().unwrap() = Some(Listening { task, events, mic });
        self.edit(|l| {
            if l.listening_problem {
                l.problem = None;
                l.listening_problem = false;
            }
        });
        if !current() {
            self.close_microphone();
        }
        self.changed();
    }

    fn cannot_listen(&self, why: &str) {
        self.fail(why);
        self.edit(|l| l.listening_problem = true);
    }

    /// Try again when something changed since the last try (a permission, a microphone).
    pub(super) fn listen_when_possible(&self) {
        if self.listening.lock().unwrap().is_some()
            || !self.settings().setup_done
            || self.live.lock().unwrap().muted
        {
            return;
        }
        let now = permissions::all();
        let changed = self
            .tried
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|t| *t != now);
        let no_microphone = self.live.lock().unwrap().listening_problem
            && permissions::microphone() == Permission::Allowed
            && veilrig_voice::mic::native_input_name().is_some();
        if changed || no_microphone {
            self.restart_listening();
        }
    }

    pub(super) fn heard(&self, e: VoiceEvent) {
        if !matches!(e, VoiceEvent::SpeechStart | VoiceEvent::Understanding) {
            self.live.lock().unwrap().understanding = false;
        }
        match e {
            // Nobody knows yet to whom, so no word of it is shown; the hologram moves with the sound.
            VoiceEvent::SpeechStart => self.edit(|l| {
                if std::mem::take(&mut l.understanding) {
                    l.hearing = true;
                }
            }),
            VoiceEvent::Understanding => self.edit(|l| {
                l.understanding = true;
                l.hearing = false;
            }),
            // He has just gone quiet to listen; `mode` sees that he is paused.
            VoiceEvent::Hushed => self.edit(|l| l.hearing = true),
            VoiceEvent::GoesOn => self.edit(|l| l.hearing = false),
            VoiceEvent::Called => {
                self.edit(|l| {
                    l.hearing = true;
                    l.line = "Yes?".into();
                    l.sub = "I am listening.".into();
                });
                self.say("Yes?");
            }
            VoiceEvent::Partial(_) => self.edit(|l| l.hearing = true),
            VoiceEvent::Transcript(t) => self.edit(|l| {
                l.hearing = false;
                l.sub = short(&format!("\"{t}\""), 160);
            }),
            VoiceEvent::Command(c) => {
                match c {
                    VoiceCommand::Stop => self.stop_all(),
                    VoiceCommand::Pause => {
                        if let Some(s) = self.live_session() {
                            s.pause();
                        }
                    }
                    VoiceCommand::Resume => {
                        if let Some(s) = self.live_session() {
                            s.resume();
                        }
                    }
                }
                self.edit(|l| l.hearing = false);
            }
            VoiceEvent::Listening { follow_up } => self.edit(|l| {
                l.hearing = follow_up;
                if !follow_up && l.sub == "I am listening." {
                    l.line.clear();
                    l.sub.clear();
                }
            }),
            // Not an example of the exact words: those would count as an echo of his own voice.
            VoiceEvent::NeedsName => self.say("Please say my name together with your answer."),
            VoiceEvent::NeedsButton => {
                self.say("For this one, please press the button on the screen.")
            }
            VoiceEvent::Error(e) => {
                self.edit(|l| l.hearing = false);
                self.fail(&e);
            }
            // What other people say is not kept or shown.
            _ => self.edit(|l| l.hearing = false),
        }
    }

    // ---- downloads ----

    pub(super) fn speech_bytes(&self) -> u64 {
        jv_speak::PACK_BYTES + pack::bytes(pack::recommended())
    }

    pub(super) fn refresh_speech(&self) {
        if self.downloading.load(Ordering::SeqCst) {
            return;
        }
        let dir = self.speech_dir();
        let ready = jv_speak::pack_status(&dir) == jv_speak::PackStatus::Ready
            && pack::status(pack::recommended(), &dir.join("hearing"))
                == veilrig_voice::models::Status::Installed;
        self.edit(|l| {
            l.speech = if ready {
                Download::Ready
            } else {
                Download::Needed
            }
        });
    }

    pub(super) fn download_speech(&self) {
        if self.downloading.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.arc();
        let total = self.speech_bytes();
        self.edit(|l| {
            l.speech = Download::Running {
                done: 0,
                total,
                label: "Starting".into(),
            }
        });
        let work = self.rt.spawn(async move {
            let dir = me.speech_dir();
            let show = |done: u64, label: &str| {
                me.edit(|l| {
                    l.speech = Download::Running {
                        done: done.min(total),
                        total,
                        label: label.into(),
                    }
                })
            };
            let r: anyhow::Result<()> = async {
                super::store::private_dir(&dir)?;
                if jv_speak::pack_status(&dir) != jv_speak::PackStatus::Ready {
                    jv_speak::install_pack(&dir, &|d, _| show(d, "The voice")).await?;
                }
                pack::install(pack::recommended(), &dir.join("hearing"), &|d, _| {
                    show(jv_speak::PACK_BYTES + d, "Understanding speech")
                })
                .await?;
                Ok(())
            }
            .await;
            me.downloading.store(false, Ordering::SeqCst);
            match r {
                Ok(()) => {
                    me.edit(|l| l.speech = Download::Ready);
                    if me.settings().setup_done {
                        me.load_and_listen();
                    }
                }
                Err(e) => me.edit(|l| l.speech = Download::Failed(short(&e.to_string(), 300))),
            }
        });
        self.work.lock().unwrap().push(work);
    }

    // ---- connections ----

    pub(super) fn connect_to(&self, id: String) {
        self.edit(|l| l.busy_connections.push(id.clone()));
        let me = self.arc();
        self.rt.spawn(async move {
            let r = me.connect.connect(&id, jv_connect::open_in_browser).await;
            me.edit(|l| l.busy_connections.retain(|b| b != &id));
            match r {
                Ok(_) => {
                    me.restart_listening();
                    let _ = me.briefing().await;
                }
                Err(e) => me.fail(&e.to_string()),
            }
        });
    }
}

fn push_step(l: &mut super::Live, text: String) {
    l.thinking = false;
    finish_steps(l, StepState::Done);
    // Ten clicks in a row are one line, not ten.
    if let Some(last) = l.side.last_mut().filter(|s| s.text == text) {
        last.state = StepState::Now;
        return;
    }
    l.side.push(Step {
        text,
        state: StepState::Now,
    });
    let n = l.side.len();
    if n > 7 {
        l.side.drain(..n - 7);
    }
}

fn finish_steps(l: &mut super::Live, to: StepState) {
    for s in l.side.iter_mut().filter(|s| s.state == StepState::Now) {
        s.state = to;
    }
}

fn short(t: &str, max: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let cut: String = t.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_control_still_asks_about_what_cannot_be_taken_back() {
        let ask = |kind, full_control| {
            let a = Asks {
                person: Arc::new(ConfirmBroker::new(std::time::Duration::from_millis(1))),
                full_control,
            };
            let action = veilrig_core::action::Action::Key { keys: "a".into() };
            let r = ConfirmRequest {
                kind,
                control: None,
                app: None,
                reason: "?".into(),
                text: None,
            };
            a.confirm_request(&action, &r, &AtomicBool::new(false))
        };
        for k in [ConfirmKind::Unknown, ConfirmKind::Close] {
            assert!(ask(k, true) && !ask(k, false));
        }
        for k in [
            ConfirmKind::Pay,
            ConfirmKind::Delete,
            ConfirmKind::Send,
            ConfirmKind::Command,
            ConfirmKind::Other,
        ] {
            assert!(!ask(k, true));
        }
    }
}
