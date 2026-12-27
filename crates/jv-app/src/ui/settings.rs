//! The options: what can be done right now, what is going on, and the settings. Changes are kept in a draft and saved as soon as the person lets go of a control.

use super::docs::{Doc, Reader};
use super::theme::*;
use super::widgets::*;
use super::window::Size;
use super::{App, Dialog, Page, USAGE_URL, coloured, name_of, padded, setup, text};
use crate::contract::*;
use eframe::egui::{
    self, Button, Checkbox, ComboBox, CornerRadius, FontId, Rect, RichText, ScrollArea, Sense,
    Slider, Stroke, Ui, pos2, vec2,
};
use std::ops::RangeInclusive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Today, what it is doing and what it said last.
    Now,
    You,
    Screen,
    Safety,
    Connections,
    Memory,
    Activity,
    Account,
    About,
}

const SECTIONS: [(Section, &str); 9] = [
    (Section::Now, "Right now"),
    (Section::You, "Names and voice"),
    (Section::Screen, "Window and start"),
    (Section::Safety, "Control and safety"),
    (Section::Connections, "Connections"),
    (Section::Memory, "What I remember"),
    (Section::Activity, "Activity"),
    (Section::Account, "ChatGPT and updates"),
    (Section::About, "About and legal"),
];

/// The project's page, as in the legal texts.
const PROJECT_URL: &str = "https://github.com/atoharo/assistant-jv";

/// How many lines of activity are shown.
const MOST_ACTIVITY: usize = 300;

pub struct Edit {
    pub draft: Settings,
    /// The saved settings that `draft` started from.
    base: Settings,
    blocked: String,
    name: String,
    url: String,
    /// The Google key. Held only until it is saved.
    key_id: String,
    key_secret: String,
    problem: Option<&'static str>,
}

impl Edit {
    pub fn new(s: &Settings) -> Self {
        Self {
            draft: s.clone(),
            base: s.clone(),
            blocked: String::new(),
            name: String::new(),
            url: String::new(),
            key_id: String::new(),
            key_secret: String::new(),
            problem: None,
        }
    }

    #[cfg(test)]
    pub fn set_new(&mut self, name: &str, url: &str) {
        (self.name, self.url) = (name.into(), url.into());
    }

    /// Take over what was saved elsewhere, such as the hologram's new place.
    pub fn follow(&mut self, saved: &Settings) {
        if self.base != *saved {
            self.base = saved.clone();
            self.draft = saved.clone();
        }
    }

    /// What to save now, if anything changed.
    fn take_changes(&mut self) -> Option<Settings> {
        if self.draft == self.base {
            return None;
        }
        self.draft.user_name = text::clean(&self.draft.user_name, 40);
        self.draft.assistant_name = text::clean(&self.draft.assistant_name, 24);
        if self.draft.assistant_name.is_empty() {
            self.draft.assistant_name = "JV".into();
        }
        self.base = self.draft.clone();
        Some(self.draft.clone())
    }
}

impl App {
    pub(super) fn leave_settings(&mut self) {
        self.save_edits();
        self.edit.problem = None;
        self.page = Page::Main;
    }

    fn save_edits(&mut self) {
        if let Some(s) = self.edit.take_changes() {
            self.act(Action::Save(s));
        }
    }

    pub(super) fn settings_screen(&mut self, ui: &mut Ui, rect: Rect, now: Section) {
        let inner = padded(rect);
        let mut bar = inner;
        bar.set_height(44.0);
        if self.back_bar(ui, bar, "Options") {
            self.leave_settings();
            return;
        }
        self.controls(ui, bar);
        let mut body = inner;
        body.min.y = bar.max.y + 16.0;
        let mut menu = body;
        menu.set_width(210.0);
        at(ui, menu, "sections", |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (s, name) in SECTIONS {
                let on = s == now;
                let c = if on { WHITE } else { TEXT };
                let b = Button::new(RichText::new(name).color(c))
                    .fill(rgba(95, 224, 255, if on { 0.24 } else { 0.0 }))
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(10))
                    .right_text("")
                    .min_size(vec2(menu.width(), 40.0));
                let r = ui.add(b);
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::accesskit::Role::Tab, true, on, name)
                });
                focus_ring(ui, &r, 10);
                if r.clicked() {
                    self.page = Page::Settings(s);
                    self.edit.problem = None;
                }
            }
        });
        let area = Rect::from_min_max(pos2(menu.max.x + 20.0, body.min.y), body.max);
        let area = area.with_max_x(area.max.x.min(area.min.x + 820.0));
        at(ui, area, ("section", now as u8), |ui| {
            card(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt(now as u8)
                    .auto_shrink([false, false])
                    .max_height(area.height() - 32.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width() - 14.0);
                        match now {
                            Section::Now => self.now(ui),
                            Section::You => self.you(ui),
                            Section::Screen => self.window_and_start(ui),
                            Section::Safety => {
                                self.missing_permissions(ui);
                                self.blocked(ui);
                            }
                            Section::Connections => self.connections(ui),
                            Section::Memory => self.memory(ui),
                            Section::Activity => self.activity(ui),
                            Section::Account => self.account(ui),
                            Section::About => self.about(ui),
                        }
                    });
            });
        });
        // Not while a slider moves or a name is being typed.
        if !ui.ctx().egui_is_using_pointer() && !ui.ctx().text_edit_focused() {
            self.save_edits();
        }
    }

    /// What can be done at any time, on the right of the bar.
    fn controls(&mut self, ui: &mut Ui, bar: Rect) {
        let muted = self.view.muted;
        let (mute, mute_name) = if muted {
            ("Unmute", "Unmute microphone")
        } else {
            ("Mute", "Mute microphone")
        };
        let items = [
            (mute, mute_name),
            ("Stop", "Stop"),
            ("Make small", "Make small"),
            ("Type instead", "Type instead"),
            ("Quit", "Quit"),
        ];
        let gap = 8.0;
        let wide = items
            .iter()
            .map(|(t, _)| button_width(ui, t, Look::Ghost) + 1.0 + gap)
            .sum::<f32>()
            - gap;
        let mut x = bar.max.x - wide;
        let mut hit = None;
        for (i, (t, name)) in items.into_iter().enumerate() {
            let w = button_width(ui, t, Look::Ghost) + 1.0;
            let r = Rect::from_min_size(pos2(x, bar.min.y), vec2(w, 44.0));
            x += w + gap;
            if at(ui, r, ("control", i), |ui| {
                button_as(ui, t, Some(name), Look::Ghost, true)
            })
            .clicked()
            {
                hit = Some(i);
            }
        }
        match hit {
            Some(0) => self.act(Action::Mute(!muted)),
            Some(1) => self.act(Action::Stop),
            Some(2) => {
                self.leave_settings();
                self.window.go(Size::Small);
            }
            Some(3) => {
                self.leave_settings();
                self.type_instead(ui.ctx());
            }
            Some(_) => {
                self.save_edits();
                self.quit(ui.ctx());
            }
            None => {}
        }
    }

    /// The day, the task, and the last answer for when it was not heard.
    fn now(&mut self, ui: &mut Ui) {
        if ui.available_width() > 520.0 {
            ui.columns(2, |c| {
                self.today(&mut c[0]);
                self.doing(&mut c[1]);
            });
        } else {
            self.today(ui);
            ui.add_space(18.0);
            self.doing(ui);
        }
        let line = text::clean(&self.view.line, 600);
        let sub = text::clean(&self.view.sub, 4000);
        if line.is_empty() && sub.is_empty() {
            return;
        }
        ui.add_space(18.0);
        title(ui, "What I said last");
        ui.style_mut().interaction.selectable_labels = true;
        for (t, size, c) in [(&line, 20.0, WHITE), (&sub, BODY, SOFT)] {
            if t.is_empty() {
                continue;
            }
            let l = ui.label(RichText::new(t).size(size).color(c));
            ui.ctx()
                .accesskit_node_builder(l.id, |n| n.set_live(egui::accesskit::Live::Polite));
        }
    }

    fn today(&mut self, ui: &mut Ui) {
        title(ui, "Today");
        if self.view.today.is_empty() {
            if self.view.connections.iter().any(|c| c.connected) {
                ui.label("Nothing planned. The day is yours.");
                return;
            }
            let hint = "Connect an app you use, such as your calendar or task list.";
            row(ui, "Your calls and tasks can be here", hint, 170.0, |ui| {
                if button(ui, "Connect an app", Look::Ghost).clicked() {
                    self.page = Page::Settings(Section::Connections);
                }
            });
            return;
        }
        for t in &self.view.today {
            ui.horizontal_top(|ui| {
                ui.allocate_ui(vec2(100.0, 0.0), |ui| {
                    ui.set_width(100.0);
                    let when = RichText::new(text::clean(&t.when, 14));
                    let c = if t.urgent { WARN } else { ACCENT };
                    ui.label(when.font(FontId::new(BODY, semibold())).color(c));
                });
                let c = if t.urgent { WHITE } else { TEXT };
                ui.vertical(|ui| {
                    ui.label(RichText::new(text::clean(&t.what, 160)).color(c));
                });
            });
        }
    }

    fn doing(&mut self, ui: &mut Ui) {
        let head = text::clean(&self.view.side_title, 60);
        title(ui, if head.is_empty() { "Ready" } else { &head });
        for s in &self.view.side {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 24.0), Sense::hover());
                mark(ui, r.center(), s.state);
                let c = match s.state {
                    StepState::Waiting => MUTED,
                    StepState::Failed => BAD,
                    _ => WHITE,
                };
                let words = text::clean(&s.text, 160);
                let state = match s.state {
                    StepState::Waiting => "not started",
                    StepState::Now => "now",
                    StepState::Done => "done",
                    StepState::Failed => "failed",
                };
                ui.vertical(|ui| {
                    let l = ui.label(RichText::new(&words).color(c));
                    name_it(&l, &format!("{words}, {state}"));
                });
            });
        }
    }

    fn you(&mut self, ui: &mut Ui) {
        title(ui, "Names and voice");
        let d = &mut self.edit.draft;
        row(ui, "Your name", "What I call you.", 260.0, |ui| {
            field(ui, &mut d.user_name, "Your name", "Your first name", 220.0);
        });
        row(
            ui,
            "My name",
            "What you call me. It also wakes me.",
            260.0,
            |ui| {
                field(ui, &mut d.assistant_name, "My name", "JV", 220.0);
            },
        );
        row(
            ui,
            "Language",
            "Auto understands English, Tagalog and Taglish.",
            300.0,
            |ui| {
                let all = [("auto", "Auto"), ("en", "English"), ("tl", "Tagalog")];
                choice(ui, &mut d.language, &all);
            },
        );
        row(ui, "Voice speed", "", 300.0, |ui| {
            slider(ui, &mut d.voice_speed, 0.8..=1.4, "Voice speed");
        });
        row(ui, "Voice volume", "", 300.0, |ui| {
            slider(ui, &mut d.voice_volume, 0.0..=1.0, "Voice volume");
        });
        self.voice_files(ui);
        self.known_voice(ui);
    }

    /// Learning the person's voice, so that the name can be left out.
    fn known_voice(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        title(ui, "Your voice");
        let known = self.view.known_voice.clone();
        let mut send = None;
        match &known {
            KnownVoice::Preparing => {
                small(ui, "One moment. The first time I download 28 MB.");
                if button(ui, "Cancel", Look::Ghost).clicked() {
                    send = Some(Action::CancelLearnVoice);
                }
            }
            KnownVoice::Reading {
                sentence,
                done,
                of,
                again,
            } => {
                small(
                    ui,
                    &format!(
                        "Read this aloud in your normal voice ({} of {of}), then wait a moment:",
                        done + 1
                    ),
                );
                ui.label(RichText::new(*sentence).size(22.0).color(WHITE));
                if *again {
                    ui.label(coloured(
                        "That was not clear. Please read it once more.",
                        BODY,
                        WARN,
                    ));
                }
                progress(ui, *done as f32 / (*of).max(1) as f32, "Sentences");
                if button(ui, "Cancel", Look::Ghost).clicked() {
                    send = Some(Action::CancelLearnVoice);
                }
            }
            KnownVoice::Yes => {
                tick(
                    ui,
                    &mut self.edit.draft.name_free,
                    "Answer my voice without my having to say your name",
                );
                small(
                    ui,
                    "Anything you say that sounds like a request counts, also to someone else in the \
                     room or on a call. Turn my microphone off for those.",
                );
                ui.horizontal(|ui| {
                    if button(ui, "Learn it again", Look::Ghost).clicked() {
                        send = Some(Action::LearnVoice);
                    }
                    if button(ui, "Forget my voice", Look::Ghost).clicked() {
                        send = Some(Action::ForgetVoice);
                    }
                });
            }
            KnownVoice::No | KnownVoice::Failed(_) => {
                if let KnownVoice::Failed(why) = &known {
                    ui.label(coloured(text::clean(why, 300), BODY, BAD));
                }
                row(
                    ui,
                    "Know my voice",
                    "Read four sentences, and you no longer have to say my name. Your voice print \
                     stays on this computer.",
                    170.0,
                    |ui| {
                        if button(ui, "Learn my voice", Look::Main).clicked() {
                            send = Some(Action::LearnVoice);
                        }
                    },
                );
            }
        }
        if let Some(a) = send {
            self.act(a);
        }
    }

    /// The download, for those who left it for later.
    fn voice_files(&mut self, ui: &mut Ui) {
        let ask = match &self.view.speech {
            Download::Ready => return,
            Download::Running { done, total, .. } => {
                small(
                    ui,
                    &format!(
                        "Downloading: {} of {}",
                        text::size(*done),
                        text::size(*total)
                    ),
                );
                progress(ui, *done as f32 / (*total).max(1) as f32, "Download");
                return;
            }
            Download::Needed => "My voice is not on this computer yet.".to_owned(),
            Download::Failed(why) => text::clean(why, 300),
        };
        row(ui, "Voice and speech download", &ask, 150.0, |ui| {
            if button(ui, "Download", Look::Main).clicked() {
                self.act(Action::DownloadSpeech);
            }
        });
    }

    /// What was skipped in the setup, or switched off since. Nothing when all is allowed.
    fn missing_permissions(&mut self, ui: &mut Ui) {
        let all = !cfg!(windows);
        let list = [
            (
                "Microphone",
                "I cannot hear you.",
                self.view.microphone.clone(),
                Action::AskMicrophone,
                true,
            ),
            (
                "Screen recording",
                "I cannot see the app you want me to use.",
                self.view.screen.clone(),
                Action::AskScreen,
                all,
            ),
            (
                "Accessibility",
                "I cannot click or type for you.",
                self.view.control.clone(),
                Action::AskControl,
                all,
            ),
        ];
        let missing: Vec<_> = list
            .into_iter()
            .filter(|l| l.4 && l.2 != Permission::Allowed)
            .collect();
        if missing.is_empty() {
            return;
        }
        title(ui, "Permissions");
        for (name, why, _, ask, _) in missing {
            row(ui, name, why, 110.0, |ui| {
                if button_as(
                    ui,
                    "Allow",
                    Some(&format!("Allow {name}")),
                    Look::Main,
                    true,
                )
                .clicked()
                {
                    self.act(ask);
                }
            });
        }
        small(
            ui,
            "After an update, the switch in System Settings can look on although it belongs to the version \
             before. Press Allow here first, then turn the switch on, then restart me. If I am not in the list, press + under it and choose me in Applications.",
        );
        ui.add_space(6.0);
        if button(ui, "Restart now", Look::Ghost).clicked() {
            self.act(Action::Restart);
        }
        ui.add_space(14.0);
    }

    fn window_and_start(&mut self, ui: &mut Ui) {
        title(ui, "Window and start");
        let d = &mut self.edit.draft;
        row(
            ui,
            "Glass",
            "Left is darker, right is clearer.",
            300.0,
            |ui| {
                slider(ui, &mut d.glass, 0.0..=1.0, "Glass");
            },
        );
        if !self.window.glass {
            small(
                ui,
                "This system does not offer a blurred background now, so it is solid.",
            );
            ui.add_space(8.0);
        }
        tick(ui, &mut d.greet_on_start, "Greet me when I open the app");
        tick(ui, &mut d.start_small, "Start as the small hologram");
        ui.add_space(6.0);
        if d.small_pos.is_some() {
            row(
                ui,
                "Small hologram",
                "Drag it to move it. It stays where you put it.",
                240.0,
                |ui| {
                    if button(ui, "Back to the corner", Look::Ghost).clicked() {
                        d.small_pos = None;
                    }
                },
            );
        }
    }

    fn blocked(&mut self, ui: &mut Ui) {
        title(ui, "Control");
        tick(
            ui,
            &mut self.edit.draft.full_control,
            "Full control: work without stopping to ask",
        );
        small(
            ui,
            "I then close windows, and click buttons I cannot read the name of, without asking. Such a \
             button could do something you did not want. I still ask before paying, deleting, sending \
             and running commands.",
        );
        ui.add_space(10.0);
        title(ui, "Blocked apps");
        ui.label("I stay away from windows with one of these words in the title. It goes by the title only, \
             so it can miss one.");
        ui.add_space(6.0);
        let mut gone = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, b) in self.edit.draft.blocked.iter().enumerate() {
                let name = text::clean(b, 60);
                let label = format!("Remove {name}");
                let t = format!("{name}  ×");
                let r = ui.add(
                    Button::new(t)
                        .corner_radius(CornerRadius::same(17))
                        .min_size(vec2(0.0, 34.0)),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &label)
                });
                focus_ring(ui, &r, 19);
                if r.on_hover_text(&label).clicked() {
                    gone = Some(i);
                }
            }
        });
        if let Some(i) = gone {
            self.edit.draft.blocked.remove(i);
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let r = field(
                ui,
                &mut self.edit.blocked,
                "App or window to block",
                "App or window name",
                260.0,
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let word = text::clean(&self.edit.blocked, 60);
            // one letter would block nearly everything
            let ok = word.chars().count() >= 2;
            if (button_as(ui, "Block it", None, Look::Ghost, ok).clicked() || enter) && ok {
                let known = |b: &String| b.eq_ignore_ascii_case(&word);
                if !self.edit.draft.blocked.iter().any(known) {
                    self.edit.draft.blocked.push(word);
                }
                self.edit.blocked.clear();
            }
        });
    }

    fn connections(&mut self, ui: &mut Ui) {
        title(ui, "Connections");
        ui.label(
            "Apps I may read, such as your calendar, notes or task list. You sign in on their own \
             page. What I read there can be sent to ChatGPT with your request.",
        );
        ui.add_space(6.0);
        let mut send = None;
        if self.view.connections.iter().any(|c| c.needs_google_key) {
            send = self.google_key(ui);
        }
        for c in self.view.connections.iter().filter(|c| !c.needs_google_key) {
            card(ui, |ui| {
                let name = text::clean(&c.name, 60);
                let act = if c.connected { "Disconnect" } else { "Connect" };
                let wide = button_width(ui, act, Look::Ghost)
                    + button_width(ui, "Remove", Look::Link)
                    + 14.0;
                row(ui, &name, &text::clean(&c.url, 120), wide, |ui| {
                    if button_as(
                        ui,
                        "Remove",
                        Some(&format!("Remove {name}")),
                        Look::Link,
                        !c.busy,
                    )
                    .clicked()
                    {
                        send = Some(Action::RemoveConnection(c.id.clone()));
                    }
                    let label = format!("{act} {name}");
                    if button_as(ui, act, Some(&label), Look::Ghost, !c.busy).clicked() {
                        let id = c.id.clone();
                        send = Some(if c.connected {
                            Action::Disconnect(id)
                        } else {
                            Action::Connect(id)
                        });
                    }
                });
                let (t, col) = match (&c.problem, c.busy, c.connected) {
                    (Some(p), ..) => (text::clean(p, 300), BAD),
                    (_, true, _) => (
                        "Working on it. A page may open in your browser.".into(),
                        WARN,
                    ),
                    (_, _, true) => ("Connected".into(), ACCENT),
                    _ => ("Not connected".into(), MUTED),
                };
                ui.label(coloured(t, SMALL, col));
            });
        }
        ui.add_space(10.0);
        ui.label(RichText::new("Add another app").size(18.0).color(WHITE));
        small(
            ui,
            "It needs an MCP address, which the app's help page gives you.",
        );
        let mut go = false;
        for (value, name, hint) in [
            (&mut self.edit.name, "Name", "Name"),
            (&mut self.edit.url, "Address", "https://"),
        ] {
            let w = ui.available_width().min(460.0) - 28.0;
            let r = field(ui, value, name, hint, w);
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        if let Some(p) = self.edit.problem {
            ui.label(coloured(p, BODY, BAD));
        }
        go |= button(ui, "Add", Look::Ghost).clicked();
        if go {
            let name = text::clean(&self.edit.name, 60);
            match text::https_url(&self.edit.url) {
                _ if name.is_empty() => self.edit.problem = Some("Give it a name first."),
                Err(e) => self.edit.problem = Some(e),
                Ok(url) => {
                    self.edit.problem = None;
                    self.edit.name.clear();
                    self.edit.url.clear();
                    send = Some(Action::AddConnection { name, url });
                }
            }
        }
        if let Some(a) = send {
            self.act(a);
        }
    }

    /// Google gives access only to a key that the person made for their own account.
    fn google_key(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut send = None;
        card(ui, |ui| {
            ui.label(
                RichText::new("Gmail and Google Calendar")
                    .size(18.0)
                    .color(WHITE),
            );
            small(
                ui,
                "Google wants a free key of your own, once. I can then read both; I cannot send, change \
                 or delete anything there. The key stays on this computer.",
            );
            for t in [
                "1. Open Google's page and sign in with the account I should read.",
                "2. Make a new project, name the app Assistant JV, and keep Desktop app.",
                "3. Copy the Client ID and the Client Secret into the fields below.",
            ] {
                ui.label(coloured(t, BODY, TEXT));
            }
            if button(ui, "Open Google's page", Look::Ghost).clicked() {
                send = Some(Action::OpenUrl(jv_connect::GOOGLE_SETUP.into()));
            }
            let w = ui.available_width().min(460.0) - 28.0;
            field(ui, &mut self.edit.key_id, "Client ID", "Client ID", w);
            secret_field(
                ui,
                &mut self.edit.key_secret,
                "Client Secret",
                "Client Secret",
                w,
            );
            if button(ui, "Save and connect", Look::Main).clicked() {
                send = Some(Action::GoogleKey {
                    id: self.edit.key_id.trim().into(),
                    secret: std::mem::take(&mut self.edit.key_secret),
                });
            }
        });
        send
    }

    fn memory(&mut self, ui: &mut Ui) {
        title(ui, "What I remember");
        let name = name_of(&self.view.settings);
        if self.view.memories.is_empty() {
            ui.label(format!(
                "Nothing yet. Say \"{name}, remember that\" and then what."
            ));
        } else {
            small(
                ui,
                "Kept on this computer. What fits your request is sent to ChatGPT with it.",
            );
        }
        let mut gone = None;
        for (id, t) in &self.view.memories {
            let t = text::clean(t, 600);
            row(ui, &t, "", button_width(ui, "Forget", Look::Ghost), |ui| {
                let label = format!("Forget: {t}");
                if button_as(ui, "Forget", Some(&label), Look::Ghost, true).clicked() {
                    gone = Some(id.clone());
                }
            });
        }
        if let Some(id) = gone {
            self.act(Action::Forget(id));
        }
    }

    fn activity(&mut self, ui: &mut Ui) {
        title(ui, "Activity");
        if self.view.activity.is_empty() {
            ui.label("Nothing yet. What I do for you is listed here.");
            return;
        }
        let clear = row(
            ui,
            "What I did",
            "Newest first. Kept only on this computer.",
            button_width(ui, "Clear", Look::Ghost),
            |ui| {
                button_as(
                    ui,
                    "Clear",
                    Some("Clear the activity list"),
                    Look::Ghost,
                    true,
                )
                .clicked()
            },
        );
        if clear {
            self.act(Action::ClearActivity);
        }
        for (when, what) in self.view.activity.iter().rev().take(MOST_ACTIVITY) {
            ui.horizontal_top(|ui| {
                ui.allocate_ui(vec2(130.0, 0.0), |ui| {
                    ui.set_width(130.0);
                    ui.label(coloured(text::clean(when, 30), BODY, MUTED));
                });
                ui.vertical(|ui| ui.label(text::clean(what, 400)));
            });
        }
    }

    fn account(&mut self, ui: &mut Ui) {
        title(ui, "ChatGPT");
        let mut send = None;
        let line = match &self.view.account {
            Account::SignedIn {
                email,
                plan_enabled: true,
            } => {
                format!(
                    "Signed in as {}. Using your ChatGPT plan.",
                    text::clean(email, 80)
                )
            }
            Account::SignedIn { email, .. } => format!(
                "Signed in as {}, but using your plan here was not allowed. Sign in again and \
                 allow it.",
                text::clean(email, 80)
            ),
            Account::SigningIn => "Waiting for you in the browser.".into(),
            Account::Failed(why) => text::clean(why, 400),
            Account::SignedOut => format!("{} {}", setup::CHATGPT_TEXT[0], setup::CHATGPT_TEXT[1]),
        };
        ui.label(line);
        ui.add_space(4.0);
        ui.horizontal(|ui| match &self.view.account {
            Account::SignedIn { plan_enabled, .. } => {
                if *plan_enabled {
                    if button(ui, "Manage usage", Look::Ghost).clicked() {
                        send = Some(Action::OpenUrl(USAGE_URL.into()));
                    }
                } else if button(ui, "Sign in again", Look::Main).clicked() {
                    send = Some(Action::SignIn);
                }
                if button(ui, "Sign out", Look::Ghost).clicked() {
                    send = Some(Action::SignOut);
                }
            }
            Account::SigningIn => {
                if button(ui, "Cancel", Look::Ghost).clicked() {
                    send = Some(Action::CancelSignIn);
                }
            }
            _ => {
                if button(ui, "Continue with ChatGPT", Look::Main).clicked() {
                    send = Some(Action::SignIn);
                }
            }
        });
        if !matches!(self.view.account, Account::SigningIn) {
            if button(ui, setup::SWITCH, Look::Link).clicked() {
                send = Some(Action::SwitchAccount);
            }
            small(
                ui,
                "Signing out keeps your name and email here, so you can sign in again. \"Delete my \
                 data\" removes them too.",
            );
        }
        ui.add_space(8.0);
        if !self.view.models.is_empty() {
            let models = &self.view.models;
            let first = format!("Automatic ({})", text::clean(&models[0].name, 40));
            let d = &mut self.edit.draft;
            row(ui, "Model", "Which ChatGPT model answers.", 260.0, |ui| {
                let now = models
                    .iter()
                    .find(|m| m.id == d.model)
                    .map_or(first.clone(), |m| text::clean(&m.name, 40));
                let r = ComboBox::from_id_salt("model")
                    .selected_text(now)
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut d.model, String::new(), &first);
                        for m in models {
                            ui.selectable_value(
                                &mut d.model,
                                m.id.clone(),
                                text::clean(&m.name, 40),
                            );
                        }
                    });
                name_it(&r.response, "Model");
                focus_ring(ui, &r.response, 12);
            });
        }

        if !self.view.pace.is_empty() {
            title(ui, "Speed");
            ui.label(text::clean(&self.view.pace, 300));
            ui.add_space(10.0);
        }
        title(ui, "Updates");
        tick(
            ui,
            &mut self.edit.draft.check_updates,
            "Look for a new version when the app starts",
        );
        small(
            ui,
            "This asks GitHub for the newest version number. Nothing about you is sent.",
        );
        ui.label(format!("You have version {}.", env!("CARGO_PKG_VERSION")));
        match (&self.view.updating, &self.view.update) {
            (Updating::Checking, _) => {
                small(ui, "Looking for a new version.");
            }
            (Updating::Downloading(part), _) => {
                small(ui, "Downloading the update. You can keep using me.");
                progress(ui, *part, "Update");
            }
            (Updating::Installing | Updating::Restart, _) => {
                small(ui, "Installing. I close and open again by myself.");
            }
            (state, newer) => {
                if let Updating::Failed(why) = state {
                    ui.label(coloured(text::clean(why, 300), BODY, BAD));
                }
                ui.horizontal(|ui| match newer {
                    Some(v) => {
                        let name = format!("Update to {}", text::clean(v, 20));
                        if button(ui, &name, Look::Main).clicked() {
                            send = Some(Action::InstallUpdate);
                        }
                        if matches!(state, Updating::Failed(_))
                            && button(ui, "Download page", Look::Ghost).clicked()
                        {
                            send = Some(Action::OpenUpdate);
                        }
                    }
                    None => {
                        if button(ui, "Check for updates", Look::Ghost).clicked() {
                            send = Some(Action::CheckUpdate);
                        }
                    }
                });
                if newer.is_some() {
                    small(
                        ui,
                        "Your settings, your voice print and the downloaded voice stay.",
                    );
                } else if *state == Updating::Newest {
                    small(ui, "This is the newest version.");
                }
            }
        }
        if let Some(a) = send {
            self.act(a);
        }
    }

    fn about(&mut self, ui: &mut Ui) {
        title(ui, "About Assistant JV");
        ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(WHITE));
        ui.label(
            "Assistant JV is an independent open-source project. It is not affiliated with, \
             endorsed by or sponsored by OpenAI, Apple or Microsoft.",
        );
        ui.label(
            "Free under the MIT licence. Built on Veilrig, also under the MIT licence. ChatGPT is \
             a trademark of OpenAI; macOS and Windows are trademarks of Apple and Microsoft.",
        );
        ui.add_space(8.0);
        title(ui, "Legal");
        for d in [
            Doc::Terms,
            Doc::Privacy,
            Doc::Disclaimer,
            Doc::ThirdParty,
            Doc::Font,
        ] {
            if button(ui, d.title(), Look::Link).clicked() {
                self.doc = Some(Reader::new(d));
            }
        }
        if button(ui, "Source code and help on GitHub", Look::Link).clicked() {
            self.act(Action::OpenUrl(PROJECT_URL.into()));
        }
        let t = &self.view.settings.terms_accepted;
        if !t.is_empty() {
            small(
                ui,
                &format!("You accepted the terms of {}.", text::clean(t, 20)),
            );
        }
        ui.add_space(12.0);
        title(ui, "Your data");
        ui.label("Your settings, sign-in, memory and activity are only on this computer.");
        if button(ui, "Delete my data", Look::Danger).clicked() {
            self.dialog = Some(Dialog::DeleteData);
        }
    }
}

fn slider(ui: &mut Ui, v: &mut f32, range: RangeInclusive<f32>, name: &str) {
    let r = ui.add(
        Slider::new(v, range)
            .trailing_fill(true)
            .step_by(0.05)
            .show_value(false),
    );
    name_it(&r, name);
    focus_ring(ui, &r, 10);
    ui.label(
        RichText::new(format!("{:.0} %", *v * 100.0))
            .font(FontId::new(BODY, regular()))
            .color(WHITE),
    );
}

fn tick(ui: &mut Ui, v: &mut bool, words: &str) {
    let r = ui.add(Checkbox::new(v, RichText::new(words).color(TEXT)));
    focus_ring(ui, &r, 6);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_saved_once_and_cleaned() {
        let mut e = Edit::new(&Settings::default());
        assert!(e.take_changes().is_none());
        e.draft.assistant_name = " \u{202e} ".into();
        e.draft.user_name = " Ana\n".into();
        let s = e.take_changes().unwrap();
        assert_eq!(
            (s.assistant_name.as_str(), s.user_name.as_str()),
            ("JV", "Ana")
        );
        assert!(e.take_changes().is_none());
    }

    #[test]
    fn a_change_from_elsewhere_is_not_undone() {
        let mut e = Edit::new(&Settings::default());
        let mut saved = Settings {
            small_pos: Some((5.0, 6.0)),
            ..Default::default()
        };
        e.follow(&saved);
        e.draft.glass = 0.9;
        assert_eq!(e.take_changes().unwrap().small_pos, Some((5.0, 6.0)));
        saved.glass = 0.9;
        e.follow(&saved);
        assert!(e.take_changes().is_none());
    }
}
