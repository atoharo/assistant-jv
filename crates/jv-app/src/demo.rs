//! A backend that only pretends (`--demo`): it answers a few requests from a script, so every
//! screen can be seen and tried. No microphone, network, screen or files are used.

use crate::contract::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Change = Box<dyn FnOnce(&mut View) + Send>;

struct State {
    view: View,
    /// What happens later, soonest first.
    later: Vec<(Instant, Change)>,
    start: Instant,
}

pub struct Demo {
    state: Mutex<State>,
}

fn step(text: &str, state: StepState) -> Step {
    Step {
        text: text.into(),
        state,
    }
}

fn say(v: &mut View, mode: Mode, line: &str, sub: &str) {
    v.mode = mode;
    v.line = line.into();
    v.sub = sub.into();
}

fn ready(v: &mut View) {
    let name = v.settings.assistant_name.clone();
    let signed = matches!(v.account, Account::SignedIn { .. });
    v.side_title = "Ready".into();
    v.side = vec![
        if v.muted {
            step("Microphone is off", StepState::Waiting)
        } else {
            step(&format!("Listening for \"{name}\""), StepState::Done)
        },
        if signed {
            step("ChatGPT connected", StepState::Done)
        } else {
            step("ChatGPT not connected", StepState::Waiting)
        },
        step("Can see and use your apps", StepState::Done),
        step("Asks before sending, deleting or paying", StepState::Done),
    ];
}

/// A view with everything in place, as after setup.
pub fn ready_view() -> View {
    let mut v = View {
        settings: Settings {
            user_name: "Ana".into(),
            terms_accepted: TERMS_VERSION.into(),
            setup_done: true,
            ..Default::default()
        },
        account: Account::SignedIn {
            email: "ana@example.com".into(),
            plan_enabled: true,
        },
        models: [("model-a", "Model A"), ("model-b", "Model B")]
            .map(|(id, name)| ModelChoice {
                id: id.into(),
                name: name.into(),
            })
            .to_vec(),
        speech: Download::Ready,
        speech_bytes: 412_000_000,
        today: [
            ("Late", "Reel edits", true),
            ("8:30 PM", "Client call", false),
            ("10:00 PM", "Team call", false),
            ("Tonight", "Carousel draft", false),
            ("Tonight", "Website banner", false),
        ]
        .map(|(when, what, urgent)| TodayItem {
            when: when.into(),
            what: what.into(),
            urgent,
        })
        .to_vec(),
        connections: vec![
            Connection {
                id: "notes".into(),
                name: "Team notes".into(),
                url: "https://notes.example.com/mcp".into(),
                connected: true,
                busy: false,
                problem: None,
                needs_google_key: false,
            },
            Connection {
                id: "tasks".into(),
                name: "Task list".into(),
                url: "https://tasks.example.com/mcp".into(),
                connected: false,
                busy: false,
                problem: None,
                needs_google_key: false,
            },
        ],
        memories: vec![
            ("1".into(), "The weekly report goes out on Friday".into()),
            (
                "2".into(),
                "Designs are kept in the folder called Brand".into(),
            ),
        ],
        activity: vec![
            ("Today, 6:02 PM".into(), "Opened Chrome".into()),
            (
                "Today, 6:10 PM".into(),
                "Downloaded the newest homepage design to your desktop".into(),
            ),
        ],
        ..Default::default()
    };
    ready(&mut v);
    say(
        &mut v,
        Mode::Idle,
        "Good evening, Ana.",
        "You have two calls today, and three tasks due. I would suggest starting with the late one.",
    );
    v
}

/// A view before anything was done.
pub fn first_view() -> View {
    View {
        microphone: Permission::Unknown,
        screen: Permission::Missing,
        control: Permission::Missing,
        speech_bytes: 412_000_000,
        ..Default::default()
    }
}

impl Demo {
    fn with(view: View) -> Self {
        Self {
            state: Mutex::new(State {
                view,
                later: vec![],
                start: Instant::now(),
            }),
        }
    }

    /// Everything is set up; he greets.
    pub fn new() -> Self {
        let d = Self::with(ready_view());
        d.act(Action::Hello);
        d
    }

    /// Starts with the setup.
    pub fn first_run() -> Self {
        Self::with(first_view())
    }
}

impl State {
    fn after(&mut self, ms: u64, f: impl FnOnce(&mut View) + Send + 'static) {
        self.later
            .push((Instant::now() + Duration::from_millis(ms), Box::new(f)));
        self.later.sort_by_key(|(t, _)| *t);
    }

    fn catch_up(&mut self) {
        let now = Instant::now();
        while self.later.first().is_some_and(|(t, _)| *t <= now) {
            let (_, f) = self.later.remove(0);
            f(&mut self.view);
        }
        let s = self.start.elapsed().as_secs_f32();
        self.view.level = match self.view.mode {
            Mode::Speaking => 0.35 + 0.65 * ((s * 5.1).sin() * (s * 2.3 + 1.0).sin()).abs(),
            Mode::Listening => 0.5 * ((s * 4.0).sin() * (s * 1.7).sin()).abs(),
            _ => 0.0,
        };
    }

    fn rest(&mut self, ms: u64) {
        self.after(ms, |v| {
            v.mode = if v.muted { Mode::Muted } else { Mode::Idle };
            v.running = false;
        });
    }

    fn ask(&mut self, words: String) {
        self.later.clear();
        let low = words.to_lowercase();
        say(&mut self.view, Mode::Listening, &format!("\"{words}\""), "");
        self.after(900, |v| v.mode = Mode::Thinking);
        if low.contains("mail") || low.contains("send") {
            self.after(2200, |v| {
                say(
                    v,
                    Mode::Asking,
                    "The email to the team is ready.",
                    "Shall I send it?",
                );
                v.side_title = "Email to the team".into();
                v.side = vec![
                    step("Attached the report", StepState::Done),
                    step("Wrote the message", StepState::Done),
                    step("Send, after you say yes", StepState::Now),
                ];
                v.question = Some(Question {
                    text: "The email to the team is ready. Shall I send it?".into(),
                    yes: "Yes, send it".into(),
                });
            });
        } else if low.contains("open") || low.contains("get") || low.contains("download") {
            const STEPS: [&str; 4] = [
                "Open Chrome",
                "Look up what you asked",
                "Read the page",
                "Tell you the answer",
            ];
            for i in 0..=STEPS.len() {
                self.after(2000 + 1800 * i as u64, move |v| {
                    v.side_title = "What I am doing".into();
                    v.running = i < STEPS.len();
                    v.side = STEPS
                        .iter()
                        .enumerate()
                        .map(|(j, t)| {
                            step(
                                t,
                                match j.cmp(&i) {
                                    std::cmp::Ordering::Less => StepState::Done,
                                    std::cmp::Ordering::Equal => StepState::Now,
                                    std::cmp::Ordering::Greater => StepState::Waiting,
                                },
                            )
                        })
                        .collect();
                    if v.running {
                        say(
                            v,
                            Mode::Working,
                            "Working on it.",
                            "You can keep talking to me while I do this.",
                        );
                    } else {
                        say(v, Mode::Speaking, "Done.", "It is open on your screen.");
                        v.activity
                            .push(("Now".into(), "Opened Chrome and read a page".into()));
                    }
                });
            }
            self.rest(13_000);
        } else {
            self.after(2200, |v| {
                say(
                    v,
                    Mode::Speaking,
                    "The late task comes first.",
                    "Finish the reel edits before your 8:30 call. The other two can wait until after 10.",
                );
            });
            self.rest(8000);
        }
    }
}

impl Backend for Demo {
    fn view(&self) -> View {
        let mut s = self.state.lock().unwrap();
        s.catch_up();
        s.view.clone()
    }

    fn act(&self, action: Action) {
        let mut s = self.state.lock().unwrap();
        let v = &mut s.view;
        match action {
            Action::AcceptTerms => v.settings.terms_accepted = TERMS_VERSION.into(),
            Action::AskMicrophone => v.microphone = Permission::Allowed,
            Action::AskScreen => v.screen = Permission::Allowed,
            Action::AskControl => v.control = Permission::Allowed,
            Action::DownloadSpeech => {
                let total = v.speech_bytes;
                for i in 0..=60u64 {
                    s.after(i * 100, move |v| {
                        v.speech = if i == 60 {
                            Download::Ready
                        } else {
                            Download::Running {
                                done: total / 60 * i,
                                total,
                                label: if i < 35 {
                                    "Voice"
                                } else {
                                    "Speech recognition"
                                }
                                .into(),
                            }
                        }
                    });
                }
            }
            Action::LearnVoice => {
                v.known_voice = KnownVoice::Reading {
                    sentence: "Good morning. Please open my calendar and tell me the plan for today.",
                    done: 0,
                    of: 4,
                    again: false,
                };
                s.after(6000, |v| v.known_voice = KnownVoice::Yes);
            }
            Action::CancelLearnVoice | Action::ForgetVoice => v.known_voice = KnownVoice::No,
            Action::SignIn => {
                v.account = Account::SigningIn;
                s.after(3500, |v| {
                    if v.account == Account::SigningIn {
                        v.account = Account::SignedIn {
                            email: "ana@example.com".into(),
                            plan_enabled: true,
                        };
                        ready(v);
                    }
                });
            }
            Action::CancelSignIn | Action::SignOut | Action::SwitchAccount => {
                v.account = Account::SignedOut;
                ready(v);
            }
            Action::FinishSetup => {
                let settings = Settings {
                    setup_done: true,
                    ..v.settings.clone()
                };
                let account = v.account.clone();
                *v = View {
                    settings,
                    account,
                    ..ready_view()
                };
                v.today.clear();
                v.connections.iter_mut().for_each(|c| c.connected = false);
                ready(v);
            }
            Action::Save(new) => {
                v.settings = new;
                if v.side_title == "Ready" {
                    ready(v);
                }
            }
            Action::Mute(on) => {
                v.muted = on;
                if on {
                    say(
                        v,
                        Mode::Muted,
                        "I am not listening.",
                        "Turn the microphone on to talk to me.",
                    );
                } else {
                    say(v, Mode::Idle, "I am listening again.", "");
                }
                ready(v);
            }
            Action::Stop => {
                s.later.clear();
                let v = &mut s.view;
                v.running = false;
                v.question = None;
                say(
                    v,
                    Mode::Idle,
                    "I have stopped.",
                    "Say my name when you need me.",
                );
                ready(v);
            }
            Action::Answer(yes) => {
                v.question = None;
                if let Some(last) = v.side.last_mut() {
                    *last = if yes {
                        step("Sent", StepState::Done)
                    } else {
                        step("Not sent", StepState::Waiting)
                    };
                }
                if yes {
                    say(
                        v,
                        Mode::Speaking,
                        "Sent.",
                        "I will tell you when they reply.",
                    );
                } else {
                    say(v, Mode::Speaking, "Kept as a draft.", "Nothing was sent.");
                }
                s.rest(3000);
            }
            Action::Ask(words) => s.ask(words),
            Action::Hello => {
                let hello = format!("Good evening, {}.", v.settings.user_name);
                let hello = if v.settings.user_name.is_empty() {
                    "Good evening.".into()
                } else {
                    hello
                };
                let sub = if v.today.is_empty() {
                    "What can I do for you?"
                } else {
                    "You have two calls today, and three tasks due. I would suggest starting with the late one."
                };
                say(v, Mode::Speaking, &hello, sub);
                s.rest(6000);
            }
            Action::Connect(id) => {
                for c in v.connections.iter_mut().filter(|c| c.id == id) {
                    c.busy = true;
                    c.problem = None;
                }
                s.after(2000, move |v| {
                    for c in v.connections.iter_mut().filter(|c| c.id == id) {
                        (c.busy, c.connected) = (false, true);
                    }
                });
            }
            Action::Disconnect(id) => {
                for c in v.connections.iter_mut().filter(|c| c.id == id) {
                    c.connected = false;
                }
            }
            Action::AddConnection { name, url } => v.connections.push(Connection {
                id: url.clone(),
                name,
                url,
                connected: false,
                busy: false,
                problem: None,
                needs_google_key: false,
            }),
            Action::GoogleKey { .. } => {
                for c in &mut v.connections {
                    c.connected |= c.needs_google_key;
                    c.needs_google_key = false;
                }
            }
            Action::RemoveConnection(id) => v.connections.retain(|c| c.id != id),
            Action::Forget(id) => v.memories.retain(|(i, _)| *i != id),
            Action::ClearActivity => v.activity.clear(),
            Action::DeleteMyData => {
                s.later.clear();
                s.view = first_view();
            }
            Action::DismissProblem => {
                v.problem = None;
                v.usage_limit = false;
            }
            Action::LaterUpdate => {
                v.update_due = false;
                v.updating = Updating::No;
            }
            Action::CheckUpdate => {
                v.update = Some("9.9.9".into());
                v.update_due = true;
            }
            // It only looks like an update, and does not work, to show that too.
            Action::InstallUpdate => {
                for i in 0..=50u64 {
                    s.after(i * 80, move |v| {
                        v.updating = if i < 50 {
                            Updating::Downloading(i as f32 / 50.0)
                        } else {
                            Updating::Failed(
                                "This is only a demo, so nothing was installed.".into(),
                            )
                        };
                    });
                }
            }
            // The demo opens nothing outside itself.
            Action::OpenUrl(_) | Action::OpenUpdate | Action::Restart | Action::Quit => {}
        }
    }

    /// The window draws often enough to see every scripted change by itself.
    fn on_change(&self, _wake: Box<dyn Fn() + Send + Sync>) {}
}
