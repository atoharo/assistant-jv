//! Joins everything: the screen agent, ChatGPT, the voice, the microphone, connections and the
//! user interface. The UI only sees [`Backend`].
//!
//! Order matters for privacy: until the terms are accepted nothing is opened, no permission is
//! asked, nothing is downloaded and nothing goes over the network.

mod permissions;
mod run;
mod speech;
mod store;
mod update;
mod voice;
mod words;

use crate::contract::*;
use jv_chatgpt::{ChatGpt, Problem, Status, problem_of};
use jv_connect::Connect;
use run::Listening;
use speech::Mouth;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use veilrig_agent::Session;
use veilrig_core::confirm::ConfirmBroker;
use veilrig_platform::watch::{self, KillSwitch};
use veilrig_voice::Speaker;

/// Longest text that is read aloud.
const SPOKEN_MAX: usize = 600;

/// The changing part of the view.
#[derive(Default)]
struct Live {
    line: String,
    sub: String,
    side_title: String,
    side: Vec<Step>,
    today: Vec<TodayItem>,
    problem: Option<String>,
    usage_limit: bool,
    muted: bool,
    /// The person is talking right now.
    hearing: bool,
    /// They stopped, and it is being worked out what they said.
    understanding: bool,
    /// Between a request and the first action, or while something loads.
    thinking: bool,
    account: Option<Account>,
    models: Vec<ModelChoice>,
    speech: Download,
    known_voice: KnownVoice,
    busy_connections: Vec<String>,
    /// `problem` is about the microphone, and goes away when listening works.
    listening_problem: bool,
    update: Option<update::Newer>,
    /// The version the person said "Later" to, and when.
    update_later: Option<(String, Instant)>,
    pace: String,
    updating: Updating,
    /// When the last task ended, so the list goes back to "Ready" by itself.
    ended: Option<Instant>,
}

/// After "Later" the pop-up stays away this long.
const LATER: Duration = Duration::from_secs(24 * 3600);
/// How often GitHub is asked for a newer version.
const LOOK_EVERY: Duration = Duration::from_secs(30 * 60);

impl Live {
    fn update_due(&self) -> bool {
        self.update.as_ref().is_some_and(|n| {
            self.update_later
                .as_ref()
                .is_none_or(|(v, at)| *v != n.version || at.elapsed() >= LATER)
        })
    }
}

#[derive(Clone)]
struct Slow {
    microphone: Permission,
    screen: Permission,
    control: Permission,
    activity: Vec<(String, String)>,
}

pub struct Engine {
    me: Weak<Engine>,
    rt: tokio::runtime::Runtime,
    dir: PathBuf,
    settings: Mutex<Settings>,
    live: Mutex<Live>,
    wake: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    gpt: ChatGpt,
    connect: Connect,
    mouth: Mouth,
    speaker: Arc<Speaker>,
    confirms: Arc<ConfirmBroker>,
    /// The last minutes of the conversation, for the voice and the typed requests alike.
    talk: veilrig_agent::Talk,
    current: Mutex<Option<Session>>,
    listening: Mutex<Option<Listening>>,
    kill: Mutex<Option<KillSwitch>>,
    signing_in: Mutex<Option<JoinHandle<()>>>,
    /// The microphone is used to learn the voice; ordinary listening waits.
    learning: Mutex<Option<JoinHandle<()>>>,
    downloading: AtomicBool,
    /// Loaded once per start: greeting, briefing.
    greeted: AtomicBool,
    /// One start of the microphone at a time; the number tells an older start that it is outdated.
    starting: tokio::sync::Mutex<()>,
    mic_wanted: AtomicU64,
    /// The background loop is running; the number ends an older one.
    background_on: AtomicBool,
    generation: AtomicU64,
    deleted: AtomicBool,
    /// Who may speak next: a new task or Stop makes an older answer keep quiet.
    turn: AtomicU64,
    /// Permissions at the last try to listen.
    tried: Mutex<Option<(Permission, Permission, Permission)>>,
    /// Work that must end before the data is deleted.
    work: Mutex<Vec<JoinHandle<()>>>,
    /// Slow to read, so not read for every picture on the screen.
    slow: Mutex<Option<(Instant, Slow)>>,
    /// A scripted stand-in for ChatGPT.
    #[cfg(test)]
    pretend: Mutex<Option<Arc<dyn veilrig_core::model::ModelProvider>>>,
}

pub fn start(ctx: eframe::egui::Context) -> anyhow::Result<Arc<dyn Backend>> {
    let e = Engine::open(store::app_dir())?;
    e.on_change(Box::new(move || ctx.request_repaint()));
    e.boot();
    Ok(e)
}

impl Engine {
    pub fn open(dir: PathBuf) -> anyhow::Result<Arc<Self>> {
        store::private_dir(&dir)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("jv-engine")
            .enable_all()
            .build()?;
        let gpt = ChatGpt::open(dir.join("account"))?;
        let connect = {
            let _g = rt.enter();
            Connect::open(dir.join("connections"))?
        };
        let settings = store::load(&dir);
        let mouth = Mouth::default();
        let speaker = Arc::new(
            Speaker::new(Arc::new(mouth.clone()), SPOKEN_MAX).with_clean(Arc::new(speech::plain)),
        );
        let confirms = Arc::new(ConfirmBroker::new(Duration::from_secs(60)));
        let e = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            rt,
            dir,
            live: Mutex::new(Live {
                muted: settings.muted,
                ..Default::default()
            }),
            settings: Mutex::new(settings),
            wake: Mutex::new(None),
            gpt,
            connect,
            mouth,
            speaker,
            confirms,
            talk: Default::default(),
            current: Mutex::new(None),
            listening: Mutex::new(None),
            kill: Mutex::new(None),
            signing_in: Mutex::new(None),
            learning: Mutex::new(None),
            downloading: AtomicBool::new(false),
            greeted: AtomicBool::new(false),
            starting: tokio::sync::Mutex::new(()),
            mic_wanted: AtomicU64::new(0),
            background_on: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            deleted: AtomicBool::new(false),
            turn: AtomicU64::new(0),
            tried: Mutex::new(None),
            work: Mutex::new(vec![]),
            slow: Mutex::new(None),
            #[cfg(test)]
            pretend: Mutex::new(None),
        });
        let weak = Arc::downgrade(&e);
        e.confirms.on_change(move |p| {
            let Some(e) = weak.upgrade() else { return };
            if let Some(p) = p {
                // The microphone listens again as soon as the question has been said.
                e.say(&asked(p).said);
            }
            e.changed();
        });
        Ok(e)
    }

    fn arc(&self) -> Arc<Engine> {
        self.me
            .upgrade()
            .expect("the engine is alive while it is used")
    }

    fn changed(&self) {
        if let Some(f) = self.wake.lock().unwrap().as_ref() {
            f();
        }
    }

    fn edit(&self, f: impl FnOnce(&mut Live)) {
        f(&mut self.live.lock().unwrap());
        self.changed();
    }

    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    fn agreed(&self) -> bool {
        self.settings.lock().unwrap().terms_accepted == TERMS_VERSION
    }

    fn speech_dir(&self) -> PathBuf {
        self.dir.join("speech")
    }

    /// Say something aloud, replacing what is being said.
    fn say(&self, text: &str) {
        let _g = self.rt.enter();
        self.speaker.say(text);
    }

    fn next_turn(&self) -> u64 {
        self.turn.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_turn(&self, t: u64) -> bool {
        self.turn.load(Ordering::SeqCst) == t
    }

    fn slow(&self) -> Slow {
        let mut c = self.slow.lock().unwrap();
        if let Some((at, s)) = c.as_ref()
            && at.elapsed() < Duration::from_millis(1000)
        {
            return s.clone();
        }
        let s = Slow {
            microphone: permissions::microphone(),
            screen: permissions::screen(),
            control: permissions::control(),
            activity: self
                .connect
                .activity()
                .into_iter()
                .map(|a| (a.when(), a.text))
                .collect(),
        };
        *c = Some((Instant::now(), s.clone()));
        s
    }

    fn say_next(&self, text: &str) {
        let _g = self.rt.enter();
        self.speaker.enqueue_text(text);
    }

    fn quiet(&self) {
        self.speaker.stop();
        if let Some(v) = self.mouth.get() {
            v.stop();
        }
    }

    /// Show a problem in plain words. Known ones come from `jv_chatgpt`.
    fn fail(&self, message: &str) {
        let known = problem_of(message);
        let text = match &known {
            Some(p) => speech::problem_text(p, message),
            None => message.trim().chars().take(400).collect(),
        };
        self.edit(|l| {
            l.usage_limit = known == Some(Problem::UsageLimit);
            l.problem = Some(text);
            l.thinking = false;
        });
        if matches!(
            known,
            Some(Problem::NotSignedIn | Problem::SignInAgain | Problem::PlanUseOff)
        ) {
            self.refresh_account();
        }
    }

    /// Start whatever may run now. Safe to call again after each setup step.
    pub fn boot(&self) {
        if !self.agreed() {
            return;
        }
        self.refresh_account();
        self.refresh_speech();
        self.refresh_voice();
        if self.kill.lock().unwrap().is_none() {
            let me = self.me.clone();
            // Escape twice stops everything, also while another app is in front.
            match watch::spawn(move |t| {
                if t == watch::Trigger::DoubleEscape
                    && let Some(e) = me.upgrade()
                {
                    e.stop_all();
                }
            }) {
                Ok(k) => *self.kill.lock().unwrap() = Some(k),
                Err(e) => tracing::warn!("no global stop key: {e}"),
            }
        }
        if !self.settings().setup_done {
            return;
        }
        self.load_and_listen();
        self.background();
    }

    /// Load the voice, then the microphone, then greet.
    fn load_and_listen(&self) {
        if jv_speak::pack_status(&self.speech_dir()) != jv_speak::PackStatus::Ready {
            return;
        }
        let me = self.arc();
        self.edit(|l| l.thinking = l.line.is_empty());
        self.rt.spawn(async move {
            if me.mouth.get().is_none() {
                let dir = me.speech_dir();
                match tokio::task::spawn_blocking(move || jv_speak::Voice::load(&dir)).await {
                    Ok(Ok(v)) => {
                        let s = me.settings();
                        v.set_speed(s.voice_speed);
                        v.set_volume(s.voice_volume);
                        me.mouth.set(Some(v));
                    }
                    Ok(Err(e)) => me.fail(&format!("The voice could not be loaded: {e}")),
                    Err(_) => me.fail("The voice could not be loaded. Restart the app."),
                }
            }
            me.start_listening().await;
            me.edit(|l| l.thinking = false);
            if !me.greeted.swap(true, Ordering::SeqCst) {
                me.greet(me.settings().greet_on_start).await;
            }
        });
    }

    async fn greet(&self, aloud: bool) {
        let s = self.settings();
        let turn = self.next_turn();
        let hour = permissions::local_hour();
        let hello = words::greeting(hour, &s.user_name);
        // Without a calendar or a task list there is no day to tell about: a greeting is enough.
        if !self.connect.connections().iter().any(|c| c.connected) {
            let pick = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as usize);
            let rest = words::remark(hour, pick);
            self.edit(|l| {
                l.line = hello.clone();
                l.sub = rest.into();
            });
            if aloud {
                self.say(&format!("{hello} {rest}"));
            }
            return;
        }
        self.edit(|l| {
            l.line = hello.clone();
            l.sub = "One moment while I look at your day.".into();
        });
        if aloud {
            self.say(&hello);
        }
        let b = self.briefing().await;
        if !self.is_turn(turn) {
            return;
        }
        // The greeting has been said already.
        let rest = b
            .strip_prefix(hello.as_str())
            .unwrap_or(&b)
            .trim()
            .to_string();
        self.edit(|l| l.sub = rest.clone());
        if aloud && !rest.is_empty() {
            self.say_next(&rest);
        }
    }

    /// Read today's items from the connections; updates the list on the left.
    async fn briefing(&self) -> String {
        let s = self.settings();
        let provider = matches!(
            self.gpt.status(),
            Status::SignedIn {
                plan_enabled: true,
                ..
            }
        )
        .then(|| self.provider());
        let b = match tokio::time::timeout(
            Duration::from_secs(25),
            self.connect.today(&s.user_name, provider),
        )
        .await
        {
            Ok(b) => b,
            Err(_) => return "I could not reach your connected apps in time.".into(),
        };
        if self.deleted.load(Ordering::SeqCst) {
            return String::new();
        }
        self.edit(|l| {
            l.today = b
                .items
                .iter()
                .map(|i| TodayItem {
                    when: i.when.clone(),
                    what: i.what.clone(),
                    urgent: i.urgent,
                })
                .collect()
        });
        b.spoken
    }

    /// Alerts, the update check and going back to "Ready" after a while.
    fn background(&self) {
        if self.background_on.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.me.clone();
        let gen_now = self.generation.load(Ordering::SeqCst);
        self.rt.spawn(async move {
            // This version works: what is left of the one before can go.
            if let Some(e) = me.upgrade() {
                let dir = e.dir.join("update");
                let _ = tokio::task::spawn_blocking(move || update::tidy(&dir)).await;
            }
            let mut looked: Option<Instant> = None;
            let mut refresh = Instant::now();
            let mut round = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(4)).await;
                if let Some(e) = me.upgrade()
                    && e.generation.load(Ordering::SeqCst) == gen_now
                {
                    e.listen_when_possible();
                }
                round += 1;
                // The first look is right after the start, so that an update is noticed at once.
                if let Some(e) = me.upgrade()
                    && e.settings().check_updates
                    && looked.is_none_or(|t| t.elapsed() > LOOK_EVERY)
                {
                    looked = Some(Instant::now());
                    if let Ok(Some(n)) = update::check().await {
                        e.edit(|l| l.update = Some(n));
                    }
                }
                if !round.is_multiple_of(5) {
                    continue;
                }
                let Some(e) = me.upgrade() else { return };
                if e.generation.load(Ordering::SeqCst) != gen_now || !e.agreed() {
                    return;
                }
                if e.is_running() || e.speaker.is_speaking() || e.is_learning() {
                    continue;
                }
                if refresh.elapsed() > Duration::from_secs(600) {
                    refresh = Instant::now();
                    let _ = e.briefing().await;
                    e.connect.refresh().await;
                }
                if let Some(a) = e.connect.next_alert(std::time::SystemTime::now()) {
                    e.edit(|l| {
                        l.line = "A reminder.".into();
                        l.sub = a.text.clone();
                    });
                    e.say(&a.text);
                }
                let stale = e
                    .live
                    .lock()
                    .unwrap()
                    .ended
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(90));
                if stale {
                    e.edit(|l| {
                        l.ended = None;
                        l.side.clear();
                        l.side_title.clear();
                    });
                }
            }
        });
    }

    fn refresh_account(&self) {
        let account = match self.gpt.status() {
            Status::SignedOut => Account::SignedOut,
            Status::SignedIn {
                email,
                plan_enabled,
                ..
            } => Account::SignedIn {
                email,
                plan_enabled,
            },
        };
        let usable = matches!(
            account,
            Account::SignedIn {
                plan_enabled: true,
                ..
            }
        );
        self.edit(|l| l.account = Some(account));
        if !usable {
            return;
        }
        let me = self.arc();
        self.rt.spawn(async move {
            match me.gpt.models().await {
                Ok(m) => me.edit(|l| {
                    l.models = m
                        .into_iter()
                        .map(|m| ModelChoice {
                            id: m.slug,
                            name: m.name,
                        })
                        .collect()
                }),
                Err(e) => tracing::warn!("model list: {}", e.problem().marker()),
            }
        });
    }

    fn sign_in(&self) {
        if !self.agreed() {
            return;
        }
        let mut slot = self.signing_in.lock().unwrap();
        if let Some(t) = slot.take() {
            t.abort();
        }
        self.edit(|l| {
            l.account = Some(Account::SigningIn);
            l.problem = None;
        });
        let me = self.arc();
        *slot = Some(self.rt.spawn(async move {
            match me.gpt.sign_in(permissions::open_url).await {
                Ok(_) => {
                    me.refresh_account();
                    me.restart_listening();
                }
                Err(e) => me.edit(|l| {
                    l.account = Some(Account::Failed(speech::problem_text(
                        &e.problem(),
                        &e.to_string(),
                    )))
                }),
            }
        }));
    }

    fn save(&self, new: Settings) {
        let new = store::tidy(new);
        let old = {
            let mut s = self.settings.lock().unwrap();
            let mut new = new.clone();
            // Only `AcceptTerms` and `FinishSetup` may change these.
            new.terms_accepted = s.terms_accepted.clone();
            new.setup_done = s.setup_done;
            // Only `Mute` changes this one.
            new.muted = s.muted;
            std::mem::replace(&mut *s, new)
        };
        self.write_settings();
        if let Some(v) = self.mouth.get() {
            v.set_speed(new.voice_speed);
            v.set_volume(new.voice_volume);
        }
        let needs_restart = old.assistant_name != new.assistant_name
            || old.user_name != new.user_name
            || old.name_free != new.name_free
            || old.full_control != new.full_control
            || old.language != new.language
            || old.model != new.model
            || old.blocked != new.blocked;
        if needs_restart {
            self.restart_listening();
        }
        self.changed();
    }

    fn write_settings(&self) {
        if self.deleted.load(Ordering::SeqCst) {
            return;
        }
        let s = self.settings();
        if let Err(e) = store::save(&self.dir, &s) {
            self.fail(&format!("Your settings could not be saved: {e}"));
        }
    }

    /// Escape twice, the Stop button, or "stop".
    fn stop_all(&self) {
        self.next_turn();
        self.quiet();
        self.confirms.resolve(false);
        self.edit(|l| l.thinking = false);
        if let Some(s) = self.live_session() {
            s.stop("stopped by the person");
            self.quiet();
            self.edit(|l| {
                l.line = "Stopped.".into();
                l.sub = "Nothing more will be done until you ask.".into();
                l.thinking = false;
            });
        }
        self.changed();
    }

    fn is_running(&self) -> bool {
        self.live_session().is_some()
    }

    fn mode(&self, l: &Live) -> Mode {
        if self.confirms.pending().is_some() {
            Mode::Asking
        } else if self.speaker.is_paused() {
            // Somebody talks over him: he listens.
            Mode::Listening
        } else if self.speaker.is_speaking() {
            Mode::Speaking
        } else if self.is_running() && !l.thinking {
            Mode::Working
        } else if l.thinking || (l.understanding && !l.muted) {
            Mode::Thinking
        } else if l.muted {
            Mode::Muted
        } else if l.hearing {
            Mode::Listening
        } else {
            Mode::Idle
        }
    }

    fn delete_my_data(&self) {
        self.stop_all();
        self.stop_listening();
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.background_on.store(false, Ordering::SeqCst);
        self.deleted.store(true, Ordering::SeqCst);
        if let Some(t) = self.signing_in.lock().unwrap().take() {
            t.abort();
        }
        if let Some(t) = self.learning.lock().unwrap().take() {
            t.abort();
        }
        let work: Vec<_> = self.work.lock().unwrap().drain(..).collect();
        let me = self.arc();
        self.rt.spawn(async move {
            for w in work {
                w.abort();
                let _ = w.await;
            }
            me.downloading.store(false, Ordering::SeqCst);
            // First what matters most: the agreement, the settings and the sign-in.
            me.talk.forget();
            store::forget_settings(&me.dir);
            let _ = store::forget_voice(&me.dir);
            me.gpt.use_another_account().await;
            me.connect.forget_everything().await;
            me.mouth.set(None);
            // Windows keeps files that are still in use; they are let go within moments.
            let mut gone = store::empty_dir(&me.dir);
            for _ in 0..20 {
                if gone.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                gone = store::empty_dir(&me.dir);
            }
            *me.settings.lock().unwrap() = Settings::default();
            me.greeted.store(false, Ordering::SeqCst);
            *me.slow.lock().unwrap() = None;
            *me.live.lock().unwrap() = Live::default();
            let _ = store::private_dir(&me.dir);
            me.connect.start_again();
            me.deleted.store(false, Ordering::SeqCst);
            if gone.is_err() {
                me.fail(&format!(
                    "Some files could not be deleted. You can delete this folder yourself: {}",
                    me.dir.display()
                ));
            }
            me.changed();
        });
    }
}

/// The question to ask for a pending confirmation, and the yes button.
fn asked(p: &veilrig_core::confirm::PendingConfirm) -> words::Asked {
    if p.action == "extra_tool" {
        // Built by jv-connect from the tool's name and arguments; already a plain question.
        return words::Asked {
            shown: p.reason.clone(),
            said: p.reason.clone(),
            yes: "Yes, go ahead".into(),
        };
    }
    words::question(p)
}

impl Backend for Engine {
    fn view(&self) -> View {
        let settings = self.settings();
        let running = self.is_running();
        let slow = self.slow();
        let speech_bytes = self.speech_bytes();
        let l = self.live.lock().unwrap();
        let mode = self.mode(&l);
        let level = match mode {
            Mode::Speaking => self.mouth.level(),
            Mode::Muted => 0.0,
            _ => self.mic_level(),
        };
        let ready = l.side.is_empty();
        View {
            mode,
            level,
            line: l.line.clone(),
            sub: l.sub.clone(),
            side_title: if ready {
                "Ready".into()
            } else {
                l.side_title.clone()
            },
            side: if ready {
                self.ready_list(&settings, &l)
            } else {
                l.side.clone()
            },
            today: l.today.clone(),
            question: self.confirms.pending().map(|p| {
                let a = asked(&p);
                Question {
                    text: a.shown,
                    yes: a.yes,
                }
            }),
            problem: l.problem.clone(),
            usage_limit: l.usage_limit,
            muted: l.muted,
            running,
            account: l.account.clone().unwrap_or_default(),
            models: l.models.clone(),
            microphone: slow.microphone,
            screen: slow.screen,
            control: slow.control,
            speech: l.speech.clone(),
            known_voice: l.known_voice.clone(),
            speech_bytes,
            connections: if settings.terms_accepted == TERMS_VERSION {
                self.connect
                    .connections()
                    .into_iter()
                    .map(|c| Connection {
                        busy: l.busy_connections.contains(&c.id),
                        id: c.id,
                        name: c.name,
                        url: c.url,
                        connected: c.connected,
                        problem: c.problem,
                        needs_google_key: c.needs_google_key,
                    })
                    .collect()
            } else {
                vec![]
            },
            update: l.update.as_ref().map(|n| n.version.clone()),
            update_due: l.update_due(),
            updating: l.updating.clone(),
            pace: l.pace.clone(),
            activity: slow.activity,
            memories: self
                .connect
                .memories()
                .into_iter()
                .map(|m| (m.id, m.text))
                .collect(),
            settings,
        }
    }

    fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>) {
        *self.wake.lock().unwrap() = Some(wake);
    }

    fn act(&self, action: Action) {
        if !self.agreed()
            && !matches!(
                action,
                Action::AcceptTerms | Action::Save(_) | Action::Quit | Action::DeleteMyData
            )
        {
            return;
        }
        match action {
            Action::AcceptTerms => {
                self.settings.lock().unwrap().terms_accepted = TERMS_VERSION.into();
                self.write_settings();
                self.boot();
            }
            Action::AskMicrophone => permissions::ask_microphone(self.me.clone()),
            Action::AskScreen => {
                self.rt.spawn_blocking(permissions::ask_screen);
            }
            Action::AskControl => {
                self.rt.spawn_blocking(permissions::ask_control);
            }
            Action::Restart => match update::restart() {
                Ok(()) => self.edit(|l| l.updating = Updating::Restart),
                Err(e) => self.fail(&e),
            },
            Action::DownloadSpeech => self.download_speech(),
            Action::LearnVoice => self.learn_voice(),
            Action::CancelLearnVoice => self.cancel_learning(),
            Action::ForgetVoice => self.forget_voice(),
            Action::SignIn => self.sign_in(),
            Action::CancelSignIn => {
                if let Some(t) = self.signing_in.lock().unwrap().take() {
                    t.abort();
                }
                self.refresh_account();
            }
            Action::SignOut => {
                self.talk.forget();
                let me = self.arc();
                self.rt.spawn(async move {
                    me.gpt.sign_out().await;
                    me.edit(|l| l.models.clear());
                    me.refresh_account();
                });
            }
            Action::SwitchAccount => {
                let me = self.arc();
                self.rt.spawn(async move {
                    me.gpt.use_another_account().await;
                    me.edit(|l| l.models.clear());
                    me.sign_in();
                });
            }
            Action::FinishSetup => {
                self.settings.lock().unwrap().setup_done = true;
                self.write_settings();
                self.boot();
            }
            Action::Save(s) => self.save(s),
            Action::Mute(on) => {
                self.edit(|l| {
                    l.muted = on;
                    l.hearing = false;
                });
                self.settings.lock().unwrap().muted = on;
                self.write_settings();
                if on {
                    if self.is_learning() {
                        self.cancel_learning();
                    }
                    self.stop_listening();
                } else {
                    self.restart_listening();
                }
            }
            Action::Stop => self.stop_all(),
            Action::Answer(yes) => {
                self.confirms.resolve(yes);
                self.quiet();
            }
            Action::Ask(text) => self.request(text),
            Action::Hello => {
                // At the end of the setup the voice is still loading: it greets when it is ready.
                let ready = self.mouth.get().is_some();
                let coming =
                    jv_speak::pack_status(&self.speech_dir()) == jv_speak::PackStatus::Ready;
                if ready || !coming {
                    self.greeted.store(true, Ordering::SeqCst);
                    let me = self.arc();
                    self.rt.spawn(async move { me.greet(true).await });
                }
            }
            Action::Connect(id) => self.connect_to(id),
            Action::Disconnect(id) => {
                let me = self.arc();
                self.rt.spawn(async move {
                    if let Err(e) = me.connect.disconnect(&id).await {
                        me.fail(&e.to_string());
                    }
                    me.restart_listening();
                    me.changed();
                });
            }
            Action::AddConnection { name, url } => {
                match self.connect.add(&name, &url) {
                    Ok(_) => self.edit(|l| l.problem = None),
                    Err(e) => self.fail(&e.to_string()),
                };
            }
            Action::GoogleKey { id, secret } => match self.connect.set_google_key(&id, &secret) {
                Ok(first) => {
                    self.edit(|l| l.problem = None);
                    if let Some(id) = first {
                        self.connect_to(id);
                    }
                }
                Err(e) => self.fail(&e.to_string()),
            },
            Action::RemoveConnection(id) => {
                if let Err(e) = self.connect.remove(&id) {
                    self.fail(&e.to_string());
                }
                self.restart_listening();
                self.changed();
            }
            Action::Forget(id) => {
                if let Err(e) = self.connect.forget(&id) {
                    self.fail(&e.to_string());
                }
                self.changed();
            }
            Action::ClearActivity => {
                if let Err(e) = self.connect.clear_activity() {
                    self.fail(&e.to_string());
                }
                *self.slow.lock().unwrap() = None;
                self.changed();
            }
            Action::DeleteMyData => self.delete_my_data(),
            Action::OpenUrl(u) => {
                if u.starts_with("https://") || u.starts_with("mailto:") {
                    let _ = permissions::open_url(&u);
                }
            }
            Action::DismissProblem => self.edit(|l| {
                l.problem = None;
                l.usage_limit = false;
            }),
            Action::CheckUpdate => self.check_update(),
            Action::InstallUpdate => self.install_update(),
            Action::LaterUpdate => self.edit(|l| {
                l.update_later = l
                    .update
                    .as_ref()
                    .map(|n| (n.version.clone(), Instant::now()));
                l.updating = Updating::No;
            }),
            Action::OpenUpdate => {
                let _ = permissions::open_url(update::RELEASES);
            }
            Action::Quit => {
                if let Some(t) = self.learning.lock().unwrap().take() {
                    t.abort();
                }
                self.stop_all();
                self.stop_listening();
            }
        }
    }
}

impl Engine {
    fn check_update(&self) {
        let me = self.arc();
        self.edit(|l| l.updating = Updating::Checking);
        self.rt.spawn(async move {
            let found = update::check().await;
            me.edit(|l| {
                l.updating = match found {
                    Ok(Some(n)) => {
                        l.update = Some(n);
                        Updating::No
                    }
                    Ok(None) => Updating::Newest,
                    Err(e) => Updating::Failed(e),
                }
            });
        });
    }

    fn install_update(&self) {
        let newer = {
            let mut l = self.live.lock().unwrap();
            if matches!(
                l.updating,
                Updating::Downloading(_) | Updating::Installing | Updating::Restart
            ) {
                return;
            }
            let Some(n) = l.update.clone() else { return };
            l.updating = Updating::Downloading(0.0);
            n
        };
        self.edit(|_| {});
        let me = self.arc();
        self.rt.spawn(async move {
            let done = async {
                let shown = std::sync::atomic::AtomicU32::new(0);
                let file = update::download(&newer, &me.dir.join("update"), |part| {
                    let percent = (part * 100.0) as u32;
                    if shown.swap(percent, Ordering::Relaxed) != percent {
                        me.edit(|l| l.updating = Updating::Downloading(part));
                    }
                })
                .await?;
                if me.is_running() || me.is_learning() {
                    return Err("I am still working on something. Update when I am done.".into());
                }
                me.edit(|l| l.updating = Updating::Installing);
                let v = newer.version.clone();
                tokio::task::spawn_blocking(move || update::install(&file, &v))
                    .await
                    .map_err(|e| e.to_string())?
            }
            .await;
            me.edit(|l| {
                l.updating = match done {
                    Ok(()) => Updating::Restart,
                    Err(e) => Updating::Failed(e),
                }
            });
        });
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.quiet();
        self.stop_listening();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> (Arc<Engine>, PathBuf) {
        let d = std::env::temp_dir().join(format!("jv-engine-{}", uuid::Uuid::new_v4()));
        (Engine::open(d.clone()).unwrap(), d)
    }

    fn agree(e: &Engine) {
        e.settings.lock().unwrap().terms_accepted = TERMS_VERSION.into();
    }

    #[test]
    fn nothing_starts_before_the_terms_are_accepted() {
        let (e, _) = engine();
        e.boot();
        for a in [
            Action::SignIn,
            Action::DownloadSpeech,
            Action::Mute(false),
            Action::Ask("open the calculator".into()),
            Action::Hello,
            Action::FinishSetup,
            Action::AddConnection {
                name: "x".into(),
                url: "https://example.com/mcp".into(),
            },
        ] {
            e.act(a);
        }
        let v = e.view();
        assert_eq!(v.account, Account::SignedOut);
        assert_eq!(v.speech, Download::Needed);
        assert!(!v.running && !v.settings.setup_done && v.connections.is_empty());
        assert!(e.listening.lock().unwrap().is_none());
        assert!(e.kill.lock().unwrap().is_none(), "no key watcher either");
    }

    #[test]
    fn saving_settings_cannot_accept_the_terms_or_finish_setup() {
        let (e, d) = engine();
        e.act(Action::Save(Settings {
            user_name: "Sam".into(),
            terms_accepted: TERMS_VERSION.into(),
            setup_done: true,
            ..Default::default()
        }));
        let s = store::load(&d);
        assert_eq!(s.user_name, "Sam");
        assert!(s.terms_accepted.is_empty() && !s.setup_done);
    }

    #[test]
    fn an_update_keeps_the_setup_and_the_microphone_off() {
        let (e, d) = engine();
        agree(&e);
        e.settings.lock().unwrap().setup_done = true;
        e.act(Action::Mute(true));
        // Saving other settings from an older copy does not turn it on again.
        e.act(Action::Save(Settings {
            user_name: "Sam".into(),
            full_control: true,
            ..Default::default()
        }));
        // The next version has other terms.
        e.settings.lock().unwrap().terms_accepted = "2020-01-01".into();
        e.write_settings();
        drop(e);
        let e = Engine::open(d.clone()).unwrap();
        assert!(e.view().muted && !e.agreed());
        e.act(Action::AcceptTerms);
        let s = store::load(&d);
        assert_eq!(s.terms_accepted, TERMS_VERSION);
        assert!(s.setup_done && s.full_control && s.muted && s.user_name == "Sam");
    }

    #[test]
    fn a_question_is_shown_and_only_a_yes_allows() {
        let (e, _) = engine();
        agree(&e);
        for answer in [true, false] {
            let c = e.confirms.clone();
            let t = std::thread::spawn(move || {
                use veilrig_core::executor::Confirmer;
                c.confirm(
                    &veilrig_core::action::Action::Key {
                        keys: "Return".into(),
                    },
                    "this presses the button \"Send\"",
                )
            });
            let start = Instant::now();
            while e.view().question.is_none() {
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }
            let v = e.view();
            assert_eq!(v.mode, Mode::Asking);
            assert_eq!(v.question.unwrap().yes, "Yes, send it");
            e.act(Action::Answer(answer));
            assert_eq!(t.join().unwrap(), answer);
        }
    }

    #[test]
    fn stop_answers_no() {
        let (e, _) = engine();
        agree(&e);
        let c = e.confirms.clone();
        let t = std::thread::spawn(move || {
            use veilrig_core::executor::Confirmer;
            c.confirm(
                &veilrig_core::action::Action::Key {
                    keys: "Return".into(),
                },
                "delete",
            )
        });
        while e.view().question.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        e.act(Action::Stop);
        assert!(!t.join().unwrap());
    }

    #[test]
    fn delete_my_data_leaves_nothing() {
        let (e, d) = engine();
        agree(&e);
        e.write_settings();
        e.connect.log("Open the calendar");
        std::fs::create_dir_all(e.speech_dir()).unwrap();
        std::fs::write(e.speech_dir().join("model.onnx"), b"x").unwrap();
        e.act(Action::DeleteMyData);
        let start = Instant::now();
        while std::fs::read_dir(&d).is_ok_and(|mut r| r.next().is_some())
            || !e.view().settings.terms_accepted.is_empty()
        {
            assert!(start.elapsed() < Duration::from_secs(12), "files are left");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(e.view().activity.is_empty());
    }

    #[test]
    fn problems_are_shown_in_plain_words() {
        let (e, _) = engine();
        let marker = Problem::UsageLimit.marker();
        e.fail(&format!("something technical {marker}"));
        let v = e.view();
        assert!(v.usage_limit);
        assert!(!v.problem.unwrap().contains('['));
        e.act(Action::DismissProblem); // ignored before the terms, on purpose
        agree(&e);
        e.act(Action::DismissProblem);
        assert!(e.view().problem.is_none());
    }

    /// The assembled engine with the real voice and speech files (several hundred MB), so it only
    /// runs when `JV_REAL` names a folder that holds `speech/` and a screen is available.
    #[test]
    fn real_files_greet_run_a_command_and_explain_a_missing_sign_in() {
        let Some(d) = std::env::var_os("JV_REAL").map(PathBuf::from) else {
            return;
        };
        store::save(
            &d,
            &Settings {
                user_name: "Sam".into(),
                terms_accepted: TERMS_VERSION.into(),
                setup_done: true,
                check_updates: false,
                ..Default::default()
            },
        )
        .unwrap();
        let e = Engine::open(d).unwrap();
        let wait = |what: &str, secs: u64, f: &dyn Fn(&View) -> bool| {
            let t = Instant::now();
            loop {
                let v = e.view();
                if f(&v) {
                    eprintln!("{what}: after {:.2} s", t.elapsed().as_secs_f32());
                    return v;
                }
                assert!(t.elapsed() < Duration::from_secs(secs), "{what}: {v:#?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        if e.view().speech != Download::Ready {
            // An empty folder: the same download a person starts in the setup.
            e.refresh_speech();
            if e.view().speech != Download::Ready {
                e.act(Action::DownloadSpeech);
                let v = wait("downloaded", 1200, &|v| {
                    matches!(v.speech, Download::Ready | Download::Failed(_))
                });
                assert_eq!(v.speech, Download::Ready);
            }
        }
        e.boot();
        let v = wait("greets aloud", 40, &|v| v.mode == Mode::Speaking);
        assert!(v.line.ends_with("Sam."), "{}", v.line);
        assert_eq!(v.speech, Download::Ready);
        wait("quiet again", 60, &|v| v.mode != Mode::Speaking);
        e.act(Action::DismissProblem);
        if v.screen == Permission::Allowed && v.control == Permission::Allowed {
            e.act(Action::Ask("scroll down".into()));
            let v = wait("simple command done", 10, &|v| v.line == "Done.");
            assert!(v.problem.is_none(), "{:?}", v.problem);
            assert_eq!(v.side.last().map(|s| s.state), Some(StepState::Done));
        } else {
            eprintln!(
                "no permission to use apps here: {:?} {:?}",
                v.screen, v.control
            );
        }
        wait("free", 20, &|v| !v.running && v.mode != Mode::Speaking);
        e.act(Action::DismissProblem);
        e.act(Action::Ask(
            "write a friendly note about the weather".into(),
        ));
        let known = |v: &View| v.problem.as_ref().is_some_and(|p| p.contains("ChatGPT"));
        let allowed = v.screen == Permission::Allowed && v.control == Permission::Allowed;
        let v = wait("asks to sign in", 20, &|v| {
            if allowed {
                known(v)
            } else {
                v.problem.is_some()
            }
        });
        let p = v.problem.unwrap();
        assert!(!p.contains('['), "{p}");
        wait("free", 30, &|v| !v.running && v.mode != Mode::Speaking);
        e.act(Action::Ask("what's our plan for today?".into()));
        let v = wait("today", 30, &|v| v.mode == Mode::Speaking);
        eprintln!("{} | {}", v.line, v.sub);
        e.act(Action::Stop);
        wait("stops at once", 1, &|v| v.mode != Mode::Speaking);
        e.act(Action::Mute(true));
        assert!(e.view().muted);
    }

    /// A whole task as a person sees it, with a scripted ChatGPT. Needs a screen (Xvfb is enough).
    #[test]
    fn a_task_runs_shows_its_steps_asks_first_and_reports() {
        if std::env::var_os("DISPLAY").is_none() || !cfg!(target_os = "linux") {
            return;
        }
        let (e, _) = engine();
        agree(&e);
        let wait = |what: &str, f: &dyn Fn(&View) -> bool| {
            let t = Instant::now();
            loop {
                let v = e.view();
                if f(&v) {
                    return v;
                }
                assert!(t.elapsed() < Duration::from_secs(15), "{what}: {v:#?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        for allow in [false, true] {
            let model = Arc::new(
                veilrig_models::mock::MockProvider::from_json(
                    r#"[
                {"text": "I will scroll down.", "tool_calls": [{"name": "scroll", "input": {"x": 200, "y": 200, "direction": "down", "amount": 3}}]},
                {"tool_calls": [{"name": "remember", "input": {"text": "The report goes out on Friday."}}]},
                {"text": "All done, the report is noted."},
                {"tool_calls": [{"name": "done", "input": {"summary": ""}}]}
            ]"#,
                )
                .unwrap(),
            );
            *e.pretend.lock().unwrap() = Some(model.clone());
            e.act(Action::Ask("please look at the report for me".into()));
            // Nobody asked to remember anything, so this step needs a yes.
            let v = wait("question", &|v| v.question.is_some());
            assert_eq!(v.mode, Mode::Asking);
            assert!(v.running);
            assert!(
                v.side
                    .iter()
                    .any(|s| s.text == "Scroll" && s.state == StepState::Done),
                "{:?}",
                v.side
            );
            e.act(Action::Answer(allow));
            let v = wait("done", &|v| v.line == "Done." && !v.running);
            assert_eq!(v.sub, "All done, the report is noted.");
            assert!(v.pace.starts_with("Last answer: first word after"));
            assert_eq!(v.memories.len(), usize::from(allow));
            assert!(v.problem.is_none());
            assert!(v.activity.iter().any(|a| a.1 == "Scroll"));
            let sent = model.requests();
            let rules = sent[0].system.clone().unwrap_or_default();
            assert!(rules.contains("You are JV"), "it knows its name");
            assert!(!rules.contains("Veilrig"));
        }
        // Stop in the middle.
        *e.pretend.lock().unwrap() = Some(Arc::new(
            veilrig_models::mock::MockProvider::from_json(
                r#"[{"tool_calls": [{"name": "wait", "input": {"ms": 9000}}]}, {"tool_calls": [{"name": "wait", "input": {"ms": 9000}}]}, {"tool_calls": [{"name": "wait", "input": {"ms": 9000}}]}, {"tool_calls": [{"name": "wait", "input": {"ms": 9000}}]}, {"text": "Finished."}]"#,
            )
            .unwrap(),
        ));
        e.act(Action::Ask("wait for it please".into()));
        wait("running", &|v| v.running);
        std::thread::sleep(Duration::from_millis(400));
        // "JV, wait", then "JV, continue", then "JV, stop", for a task that was typed.
        e.heard(veilrig_voice::VoiceEvent::Command(
            veilrig_voice::VoiceCommand::Pause,
        ));
        let v = wait("paused", &|v| v.line == "Paused.");
        assert!(v.running && v.mode != Mode::Thinking, "{:?}", v.mode);
        e.heard(veilrig_voice::VoiceEvent::Command(
            veilrig_voice::VoiceCommand::Resume,
        ));
        wait("resumed", &|v| v.line != "Paused.");
        let t = Instant::now();
        e.heard(veilrig_voice::VoiceEvent::Command(
            veilrig_voice::VoiceCommand::Stop,
        ));
        wait("stopped", &|v| !v.running && v.line == "Stopped.");
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}
