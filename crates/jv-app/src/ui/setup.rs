//! First run: names, terms, permissions, voice, ChatGPT, done.
//!
//! Before the terms are accepted nothing but `Save` (the names) and `Quit` is ever sent, so no
//! microphone, download or connection can start.

use super::docs::{Doc, Reader};
use super::theme::*;
use super::widgets::*;
use super::{App, PLAN_TEXT, coloured, name_of, padded, picture, text};
use crate::contract::*;
use eframe::egui::{
    self, Align, Checkbox, FontId, Layout, Rect, RichText, ScrollArea, Sense, Ui, Vec2, pos2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Names,
    Terms,
    Permissions,
    Voice,
    ChatGpt,
    Done,
}

const ORDER: [Step; 6] = [
    Step::Names,
    Step::Terms,
    Step::Permissions,
    Step::Voice,
    Step::ChatGpt,
    Step::Done,
];

pub struct Setup {
    pub step: Step,
    names: Option<(String, String)>,
    /// Never ticked for the person.
    agreed: bool,
}

fn terms_ok(v: &View) -> bool {
    v.settings.terms_accepted == TERMS_VERSION
}

/// Setup is on the screen instead of the app: on the first run, and for the terms alone when
/// they changed.
pub fn needed(v: &View) -> bool {
    !terms_ok(v) || !v.settings.setup_done
}

fn finished(v: &View, s: Step) -> bool {
    match s {
        Step::Names => {
            terms_ok(v) || v.settings.setup_done || !v.settings.user_name.trim().is_empty()
        }
        Step::Terms => terms_ok(v),
        Step::Permissions => [&v.microphone, &v.screen, &v.control]
            .into_iter()
            .all(|p| *p == Permission::Allowed),
        Step::Voice => v.speech == Download::Ready,
        Step::ChatGpt => matches!(v.account, Account::SignedIn { .. }),
        Step::Done => false,
    }
}

/// Where to begin, also after macOS asked to reopen the app in the middle.
pub fn first_unfinished(v: &View) -> Step {
    ORDER
        .into_iter()
        .find(|s| !finished(v, *s))
        .unwrap_or(Step::Done)
}

/// The step after `s`, leaving out what is already in place.
pub fn after(v: &View, s: Step) -> Step {
    ORDER
        .into_iter()
        .skip_while(|x| *x != s)
        .skip(1)
        .find(|x| !finished(v, *x))
        .unwrap_or(Step::Done)
}

impl Setup {
    pub fn new(v: &View) -> Self {
        Self {
            step: first_unfinished(v),
            names: None,
            agreed: false,
        }
    }

    /// Keep the step and the backend in agreement.
    pub fn follow(&mut self, v: &View) {
        if terms_ok(v) {
            if self.step == Step::Terms {
                self.agreed = false;
                self.step = after(v, Step::Terms);
            }
        } else if !matches!(self.step, Step::Names | Step::Terms) {
            // new terms, or "Delete my data": nothing goes on without a yes
            self.step = first_unfinished(v);
            self.names = None;
            self.agreed = false;
        }
    }
}

/// What the terms and the privacy notice come down to.
const KEY_POINTS: [(&str, &str); 7] = [
    (
        "I use your computer for you.",
        "I move the mouse, type and open apps when you ask. I am made to ask before I send, delete \
         or pay, but that can fail and I make mistakes. Watch me work, and do not use me for \
         payments, banking or passwords.",
    ),
    (
        "ChatGPT sees your screen while I work.",
        "Your requests, pictures of your screen, and what I read in apps you connect go to OpenAI \
         through your own ChatGPT account, under OpenAI's terms. Close private things first.",
    ),
    (
        "I listen while the microphone is on.",
        "Speech is turned into text on this computer. Sound is not saved or sent. Tell the people \
         around you, or mute me.",
    ),
    (
        "Your data stays with you.",
        "What I remember and what I did are files on this computer. The makers of this app do not \
         receive them, and there is no tracking. You can delete everything in Options.",
    ),
    (
        "Use it fairly.",
        "Nothing unlawful, no spying on people, no getting around the rules of other services. You \
         must be 13 or older, or have the age your country or OpenAI asks for.",
    ),
    (
        "Free, open source, no warranty.",
        "You are responsible for how you use it. As far as the law allows, its makers are not \
         liable for damage.",
    ),
    (
        "Independent.",
        "Not made, endorsed or sponsored by OpenAI, Apple or Microsoft.",
    ),
];

impl App {
    pub(super) fn setup_screen(&mut self, ui: &mut Ui, rect: Rect) {
        let inner = padded(rect);
        let mut bar = inner;
        bar.set_height(44.0);
        self.window.drag_bar(ui, bar);
        at(ui, bar, "setup-bar", |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new("Assistant JV")
                        .font(FontId::new(24.0, semibold()))
                        .color(WHITE),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, "Quit", Look::Ghost).clicked() {
                        self.quit(ui.ctx());
                    }
                    let only_terms = self.view.settings.setup_done;
                    let n = ORDER
                        .iter()
                        .position(|s| *s == self.setup.step)
                        .unwrap_or(0);
                    if !only_terms {
                        ui.add_space(8.0);
                        small(ui, &format!("Step {} of {}", n + 1, ORDER.len()));
                    }
                });
            });
        });

        let mut body = inner;
        body.min.y = bar.max.y + 14.0;
        let form_w = (body.width() * 0.62).clamp(520.0, 640.0);
        let form = Rect::from_min_max(pos2(body.max.x - form_w, body.min.y), body.max);
        let left = Rect::from_min_max(body.min, pos2(form.min.x - 24.0, body.max.y));
        let side = left.width().min(left.height()).min(520.0);
        let holo = Rect::from_center_size(left.center(), Vec2::splat(side));
        let now = ui.input(|i| i.time);
        // dimmed until the person agreed: it is not listening yet
        let mode = match (terms_ok(&self.view), &self.view.speech, &self.view.account) {
            (true, Download::Running { .. }, _) | (true, _, Account::SigningIn) => Mode::Thinking,
            _ => Mode::Idle,
        };
        self.holo
            .paint(ui.painter(), holo, None, mode, 0.0, now, self.still);
        picture(ui, holo, "Hologram");
        at(ui, form, "setup-form", |ui| {
            card(ui, |ui| {
                ui.set_height(form.height() - 32.0);
                match self.setup.step {
                    Step::Names => self.names_step(ui),
                    Step::Terms => self.terms_step(ui),
                    Step::Permissions => self.permissions_step(ui),
                    Step::Voice => self.voice_step(ui),
                    Step::ChatGpt => self.chatgpt_step(ui),
                    Step::Done => self.done_step(ui),
                }
            });
        });
    }

    fn next(&mut self) {
        self.setup.step = after(&self.view, self.setup.step);
    }

    fn names_step(&mut self, ui: &mut Ui) {
        let s = &self.view.settings;
        let (user, name) = self
            .setup
            .names
            .get_or_insert_with(|| (s.user_name.clone(), s.assistant_name.clone()));
        let (mut enter, mut go) = (false, false);
        page(
            ui,
            "Welcome",
            |ui| {
                ui.label(
                    "I am a voice assistant for your computer. Tell me what you need, and I open \
                     the apps, click and type for you.",
                );
                ui.add_space(14.0);
                for (label, value, hint) in [
                    ("What should I call you?", user, "Your first name"),
                    ("What do you want to call me?", name, "JV"),
                ] {
                    ui.label(RichText::new(label).size(18.0).color(WHITE));
                    let w = ui.available_width().min(360.0) - 28.0;
                    let r = field(ui, value, label, hint, w);
                    enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(10.0);
                }
                small(
                    ui,
                    "Say my name to wake me. You can change both names in Options.",
                );
            },
            |ui| go = button(ui, "Continue", Look::Main).clicked(),
        );
        if go || enter {
            let (user, name) = self.setup.names.clone().unwrap_or_default();
            let mut s = self.view.settings.clone();
            s.user_name = text::clean(&user, 40);
            s.assistant_name = text::clean(&name, 24);
            if s.assistant_name.is_empty() {
                s.assistant_name = "JV".into();
            }
            self.act(Action::Save(s));
            // always next, also when the first field was left empty
            self.setup.step = if terms_ok(&self.view) {
                after(&self.view, Step::Terms)
            } else {
                Step::Terms
            };
        }
    }

    fn terms_step(&mut self, ui: &mut Ui) {
        let again = self.view.settings.setup_done;
        let mut open = None;
        let (mut agree, mut quit) = (false, false);
        let ticked = &mut self.setup.agreed;
        let head = if again {
            "The terms have changed"
        } else {
            "Terms and privacy"
        };
        page_with(
            ui,
            head,
            44.0 + 98.0,
            |ui| {
                let intro =
                    "In short. Nothing is listened to, downloaded or sent before you agree.";
                ui.label(coloured(intro, BODY, TEXT));
                ui.add_space(4.0);
                for (head, more) in KEY_POINTS {
                    ui.label(
                        RichText::new(head)
                            .font(FontId::new(BODY, semibold()))
                            .color(WHITE),
                    );
                    ui.add_space(-6.0);
                    ui.label(coloured(more, 15.0, SOFT));
                }
            },
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    for (t, d) in [
                        ("Read the full terms", Doc::Terms),
                        ("Read the privacy notice", Doc::Privacy),
                        ("Disclaimer", Doc::Disclaimer),
                    ] {
                        if button(ui, t, Look::Link).clicked() {
                            open = Some(d);
                        }
                    }
                });
                let t = "I have read and agree to the terms and the privacy notice.";
                let c = ui.add(Checkbox::new(ticked, RichText::new(t).color(WHITE)));
                focus_ring(ui, &c, 6);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    agree =
                        button_as(ui, "Agree and continue", None, Look::Main, *ticked).clicked();
                    quit = button(ui, "Quit", Look::Ghost).clicked();
                });
            },
        );
        if let Some(d) = open {
            self.doc = Some(Reader::new(d));
        }
        if agree && self.setup.agreed {
            self.act(Action::AcceptTerms);
        }
        if quit {
            self.quit(ui.ctx());
        }
    }

    fn permissions_step(&mut self, ui: &mut Ui) {
        let v = &self.view;
        // Windows asks only for the microphone.
        let all = !cfg!(windows);
        let list = [
            (
                "Microphone",
                "To hear you. Speech is turned into text on this computer.",
                &v.microphone,
                Action::AskMicrophone,
                true,
            ),
            (
                "Screen recording",
                "To see the app I am working in. Pictures are taken only during a task.",
                &v.screen,
                Action::AskScreen,
                all,
            ),
            (
                "Accessibility",
                "To move the mouse and type for you.",
                &v.control,
                Action::AskControl,
                all,
            ),
        ];
        let ready = list.iter().all(|l| !l.4 || *l.2 == Permission::Allowed);
        let (mut ask, mut go) = (None, false);
        page(
            ui,
            "What I need to help you",
            |ui| {
                for (name, why, state, action, show) in list {
                    if !show {
                        continue;
                    }
                    card(ui, |ui| {
                        let (word, c, m) = match state {
                            Permission::Allowed => ("Allowed", ACCENT, StepState::Done),
                            Permission::Missing => ("Not allowed yet", WARN, StepState::Waiting),
                            Permission::Unknown => ("Not checked yet", MUTED, StepState::Waiting),
                        };
                        let done = *state == Permission::Allowed;
                        let label = format!("Allow {}", name.to_lowercase());
                        let bw = if done {
                            0.0
                        } else {
                            button_width(ui, "Allow", Look::Ghost) + 8.0
                        };
                        let w = ui.available_width() - bw - 16.0;
                        let h = 30.0 + text_size(ui, why, font(15.0), w).y;
                        split(
                            ui,
                            h,
                            bw,
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.spacing_mut().interact_size.y = 26.0;
                                ui.horizontal(|ui| {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                                    mark(ui, r.center(), m);
                                    ui.label(RichText::new(name).size(18.0).color(WHITE));
                                    ui.label(coloured(word, SMALL, c));
                                });
                                ui.label(coloured(why, 15.0, SOFT));
                            },
                            |ui| {
                                if !done
                                    && button_as(ui, "Allow", Some(&label), Look::Ghost, true)
                                        .clicked()
                                {
                                    ask = Some(action);
                                }
                            },
                        );
                    });
                }
                if cfg!(target_os = "macos") {
                    small(
                        ui,
                        "macOS may open System Settings, and may ask to quit and reopen me. That \
                         is normal: I continue here.",
                    );
                }
            },
            |ui| {
                let look = if ready { Look::Main } else { Look::Ghost };
                let t = if ready {
                    "Continue"
                } else {
                    "Continue without them"
                };
                go = button(ui, t, look).clicked();
            },
        );
        if let Some(a) = ask {
            self.act(a);
        }
        if go {
            self.next();
        }
    }

    fn voice_step(&mut self, ui: &mut Ui) {
        let state = self.view.speech.clone();
        let size = self.view.speech_bytes;
        let (mut start, mut go) = (false, false);
        page(
            ui,
            "My voice and ears",
            |ui| {
                ui.label(
                    "Speaking and understanding speech both run on this computer. They need one \
                     download from GitHub and Hugging Face.",
                );
                ui.add_space(10.0);
                match &state {
                    Download::Needed => {
                        let t = if size > 0 {
                            format!("Download size: about {}.", text::size(size))
                        } else {
                            "It can take a few minutes. Wi-Fi is best.".into()
                        };
                        ui.label(RichText::new(t).color(WHITE));
                    }
                    Download::Running { done, total, label } => {
                        let part = *done as f32 / (*total).max(1) as f32;
                        progress(ui, part, "Download");
                        let t = if *total > 0 {
                            format!("{} of {}", text::size(*done), text::size(*total))
                        } else {
                            text::size(*done)
                        };
                        ui.label(RichText::new(t).color(WHITE));
                        small(ui, &text::clean(label, 90));
                    }
                    Download::Ready => {
                        ui.label(RichText::new("Ready.").color(WHITE));
                    }
                    Download::Failed(why) => {
                        ui.label(coloured("The download did not finish.", BODY, BAD));
                        ui.label(text::clean(why, 400));
                    }
                }
            },
            |ui| match &state {
                Download::Needed => {
                    start = button(ui, "Download", Look::Main).clicked();
                    go = button(ui, "Later", Look::Ghost).clicked();
                }
                Download::Running { .. } => {
                    go = button(ui, "Continue while it downloads", Look::Main).clicked();
                }
                Download::Ready => go = button(ui, "Continue", Look::Main).clicked(),
                Download::Failed(_) => {
                    start = button(ui, "Try again", Look::Main).clicked();
                    go = button(ui, "Later", Look::Ghost).clicked();
                }
            },
        );
        if start {
            self.act(Action::DownloadSpeech);
        }
        if go {
            self.next();
        }
    }

    fn chatgpt_step(&mut self, ui: &mut Ui) {
        let account = self.view.account.clone();
        let (mut sign_in, mut cancel, mut go, mut switch) = (false, false, false, false);
        let head = match &account {
            Account::SignedIn {
                plan_enabled: true, ..
            } => "You're using your ChatGPT plan",
            Account::SignedIn { .. } => "ChatGPT plan is not turned on",
            Account::SigningIn => "Continue in your browser",
            _ => "Use your ChatGPT account",
        };
        page(
            ui,
            head,
            |ui| match &account {
                Account::SignedIn {
                    email,
                    plan_enabled,
                } => {
                    if *plan_enabled {
                        ui.label(PLAN_TEXT);
                    } else {
                        ui.label(
                            "You are signed in, but using your plan here was not allowed. Sign in \
                             again and allow it, or continue with simple commands.",
                        );
                    }
                    small(ui, &format!("Signed in as {}", text::clean(email, 80)));
                }
                Account::SigningIn => {
                    ui.label(
                        "I opened a page from OpenAI. Sign in there and allow access, then come \
                         back. I am waiting.",
                    );
                }
                other => {
                    if let Account::Failed(why) = other {
                        ui.label(coloured(text::clean(why, 400), BODY, BAD));
                        switch = button(ui, SWITCH, Look::Link).clicked();
                        ui.add_space(6.0);
                    }
                    ui.label(CHATGPT_TEXT[0]);
                    ui.label(CHATGPT_TEXT[1]);
                    ui.label(CHATGPT_TEXT[2]);
                }
            },
            |ui| match &account {
                Account::SignedIn {
                    plan_enabled: true, ..
                } => {
                    go = button(ui, "Got it", Look::Main).clicked();
                }
                Account::SignedIn { .. } => {
                    sign_in = button(ui, "Sign in again", Look::Main).clicked();
                    go = button(ui, "Continue without it", Look::Ghost).clicked();
                }
                Account::SigningIn => cancel = button(ui, "Cancel", Look::Ghost).clicked(),
                _ => {
                    sign_in = button(ui, "Continue with ChatGPT", Look::Main).clicked();
                    go = button(ui, "Not now", Look::Ghost).clicked();
                }
            },
        );
        if sign_in {
            self.act(Action::SignIn);
        }
        if switch {
            self.act(Action::SwitchAccount);
        }
        if cancel {
            self.act(Action::CancelSignIn);
        }
        if go {
            self.next();
        }
    }

    fn done_step(&mut self, ui: &mut Ui) {
        let v = &self.view;
        let name = name_of(&v.settings);
        let user = text::clean(&v.settings.user_name, 40);
        let head = if user.is_empty() {
            "Ready".into()
        } else {
            format!("Ready, {user}")
        };
        let mut go = false;
        page(
            ui,
            &head,
            |ui| {
                ui.label("Try saying:");
                let t = format!("\"{name}, open Chrome\"");
                ui.label(
                    RichText::new(t)
                        .font(FontId::new(30.0, light()))
                        .color(WHITE),
                );
                ui.add_space(8.0);
                if let Download::Running { done, total, .. } = &v.speech {
                    let t = format!(
                        "My voice is still downloading ({} of {}). You can type until then.",
                        text::size(*done),
                        text::size(*total)
                    );
                    ui.label(coloured(t, BODY, WARN));
                } else if v.speech != Download::Ready {
                    ui.label(coloured(
                        "You can type until you download my voice, in Options.",
                        BODY,
                        WARN,
                    ));
                }
                for t in [
                    "While I work I become a small hologram in the corner. Click it to open me again.",
                    "Press Escape twice, or say \"stop\", and I stop at once.",
                ] {
                    ui.label(t);
                }
            },
            |ui| go = button(ui, "Start", Look::Main).clicked(),
        );
        if go {
            self.act(Action::FinishSetup);
            self.act(Action::Hello);
        }
    }
}

pub(super) const SWITCH: &str = "Use a different ChatGPT account";

pub(super) const CHATGPT_TEXT: [&str; 3] = [
    "Sign in with OpenAI, and eligible requests use the ChatGPT plan you already have. The plan is \
     separate from this app, which is free.",
    "Your words, and pictures of your screen during a task, go to OpenAI so ChatGPT can answer and \
     work.",
    "Without it, simple commands such as \"open Chrome\" still work.",
];

/// One step: a title, content that scrolls when it is long, and buttons that stay in view.
fn page(ui: &mut Ui, head: &str, body: impl FnOnce(&mut Ui), foot: impl FnOnce(&mut Ui)) {
    page_with(ui, head, 44.0, body, |ui| {
        ui.horizontal(foot);
    });
}

fn page_with(
    ui: &mut Ui,
    head: &str,
    foot_h: f32,
    body: impl FnOnce(&mut Ui),
    foot: impl FnOnce(&mut Ui),
) {
    let all = ui.available_rect_before_wrap();
    heading(ui, head);
    ui.add_space(4.0);
    let top = ui.cursor().min.y;
    let mid = Rect::from_min_max(
        pos2(all.min.x, top),
        pos2(all.max.x, all.max.y - foot_h - 14.0),
    );
    at(ui, mid, "step-body", |ui| {
        ScrollArea::vertical()
            .id_salt(head)
            .auto_shrink([false, false])
            .max_height(mid.height())
            .show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                body(ui)
            });
    });
    let low = Rect::from_min_max(pos2(all.min.x, all.max.y - foot_h), all.max);
    at(ui, low, "step-foot", foot);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> View {
        View {
            microphone: Permission::Unknown,
            screen: Permission::Missing,
            control: Permission::Missing,
            ..Default::default()
        }
    }

    #[test]
    fn a_first_run_goes_through_every_step() {
        let mut v = fresh();
        assert!(needed(&v));
        assert_eq!(first_unfinished(&v), Step::Names);
        v.settings.user_name = "Ana".into();
        assert_eq!(first_unfinished(&v), Step::Terms);
        v.settings.terms_accepted = TERMS_VERSION.into();
        assert_eq!(first_unfinished(&v), Step::Permissions);
        v.microphone = Permission::Allowed;
        assert_eq!(first_unfinished(&v), Step::Permissions);
        v.screen = Permission::Allowed;
        v.control = Permission::Allowed;
        assert_eq!(first_unfinished(&v), Step::Voice);
        v.speech = Download::Ready;
        assert_eq!(first_unfinished(&v), Step::ChatGpt);
        v.account = Account::SignedIn {
            email: String::new(),
            plan_enabled: true,
        };
        assert_eq!(first_unfinished(&v), Step::Done);
        assert!(needed(&v));
        v.settings.setup_done = true;
        assert!(!needed(&v));
    }

    #[test]
    fn an_empty_name_does_not_send_an_accepted_person_back() {
        let mut v = fresh();
        v.settings.terms_accepted = TERMS_VERSION.into();
        assert_eq!(first_unfinished(&v), Step::Permissions);
    }

    #[test]
    fn next_leaves_out_what_is_done() {
        let mut v = fresh();
        v.settings.terms_accepted = TERMS_VERSION.into();
        assert_eq!(after(&v, Step::Terms), Step::Permissions);
        assert_eq!(after(&v, Step::Permissions), Step::Voice);
        v.speech = Download::Ready;
        assert_eq!(after(&v, Step::Permissions), Step::ChatGpt);
        assert_eq!(after(&v, Step::ChatGpt), Step::Done);
        assert_eq!(after(&v, Step::Done), Step::Done);
    }

    #[test]
    fn new_terms_are_asked_again_and_only_they() {
        let mut v = fresh();
        v.settings.setup_done = true;
        v.settings.terms_accepted = "2020-01-01".into();
        assert!(needed(&v));
        assert_eq!(first_unfinished(&v), Step::Terms);
        let mut s = Setup::new(&v);
        s.agreed = true;
        v.settings.terms_accepted = TERMS_VERSION.into();
        s.follow(&v);
        assert!(!needed(&v));
        assert!(!s.agreed);
    }

    #[test]
    fn nothing_goes_on_without_accepted_terms() {
        let mut v = fresh();
        v.settings.terms_accepted = TERMS_VERSION.into();
        let mut s = Setup::new(&v);
        assert_eq!(s.step, Step::Permissions);
        v.settings = Settings::default();
        s.follow(&v);
        assert_eq!(s.step, Step::Names);
        s.step = Step::ChatGpt;
        s.follow(&v);
        assert_eq!(s.step, Step::Names);
        assert!(!s.agreed);
    }
}
