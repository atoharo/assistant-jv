//! The user interface. It draws the backend's `View` and sends `Action`s, nothing else.
//!
//! There is one window, which is either LARGE (the glass main screen, setup, settings) or SMALL
//! (only the hologram, on top of other apps). `window.rs` owns that; the other files draw.

mod docs;
mod fade;
mod geom;
mod holo;
mod main_screen;
mod os;
mod settings;
mod setup;
mod small;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod update;
mod widgets;
mod window;

use crate::contract::*;
use eframe::egui::{self, Color32, Id, Rect, RichText, Ui, vec2};
use std::sync::Arc;
use std::time::Duration;
use widgets::*;

#[cfg(debug_assertions)]
pub use theme::apply as apply_theme;

/// Where "Manage usage" goes.
const USAGE_URL: &str = "https://chatgpt.com/settings/usage";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Main,
    Settings(settings::Section),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    /// "Delete my data" waits for a yes.
    DeleteData,
    /// Shown once after signing in: which plan is being used.
    PlanNotice,
}

pub struct App {
    backend: Arc<dyn Backend>,
    pub view: View,
    pub window: window::Shell,
    pub page: Page,
    doc: Option<docs::Reader>,
    dialog: Option<Dialog>,
    setup: setup::Setup,
    edit: settings::Edit,
    /// The text field of the main screen: open, just closed, and what is in it.
    typing: bool,
    closed_field: bool,
    input: String,
    holo: holo::Holo,
    orb: holo::Holo,
    fades: fade::Fades,
    /// Closing for an update.
    leaving: bool,
    was: Before,
    /// The system asks for less motion.
    still: bool,
    still_checked: f64,
    /// Tells when the app was started a second time.
    pub only: Option<crate::only_one::Only>,
}

/// Parts of the last frame's view, to notice changes.
#[derive(Default)]
struct Before {
    running: bool,
    signing_in: bool,
    question: Option<Question>,
}

impl App {
    pub fn new(ctx: &egui::Context, backend: Arc<dyn Backend>) -> Self {
        theme::apply(ctx);
        let view = backend.view();
        let mut window = window::Shell::default();
        let in_setup = setup::needed(&view);
        if !in_setup && view.settings.start_small {
            window.go(window::Size::Small);
        }
        Self {
            window,
            page: Page::Main,
            doc: None,
            dialog: None,
            setup: setup::Setup::new(&view),
            edit: settings::Edit::new(&view.settings),
            typing: false,
            closed_field: false,
            input: String::new(),
            holo: Default::default(),
            orb: Default::default(),
            fades: Default::default(),
            leaving: false,
            was: Before {
                running: false,
                signing_in: view.account == Account::SigningIn,
                question: None,
            },
            still: os::reduce_motion() || std::env::var_os("JV_STILL").is_some(),
            still_checked: 0.0,
            only: None,
            backend,
            view,
        }
    }

    fn act(&self, a: Action) {
        self.backend.act(a);
    }

    fn quit(&self, ctx: &egui::Context) {
        self.act(Action::Quit);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Take the newest view and react to what changed. Runs before every frame, and also while
    /// the window is hidden.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.view = self.backend.view();
        if self.view.updating == Updating::Restart && !std::mem::replace(&mut self.leaving, true) {
            self.quit(ctx); // the new version opens by itself
        }
        let v = &self.view;
        self.edit.follow(&v.settings);
        let in_setup = setup::needed(v);
        // Out of the way of the apps that are about to be used.
        if v.running && !self.was.running && !in_setup {
            self.window.go(window::Size::Small);
            self.page = Page::Main;
            self.doc = None;
        }
        self.was.running = v.running;
        let signing_in = v.account == Account::SigningIn;
        if self.was.signing_in
            && !in_setup
            && matches!(
                v.account,
                Account::SignedIn {
                    plan_enabled: true,
                    ..
                }
            )
        {
            self.dialog = Some(Dialog::PlanNotice);
        }
        self.was.signing_in = signing_in;
        if v.question != self.was.question {
            self.window.menu = false;
            self.was.question = v.question.clone();
        }
        if in_setup {
            self.window.go(window::Size::Large);
            self.setup.follow(&self.view);
        }
        let now = ctx.input(|i| i.time);
        if now - self.still_checked > 2.0 {
            self.still_checked = now;
            if self.only.as_ref().is_some_and(|o| o.asked_to_show()) {
                self.window.go(window::Size::Large);
            }
            self.still = os::reduce_motion() || std::env::var_os("JV_STILL").is_some();
        }
    }

    /// Draw everything into `ui`, which is the whole window.
    pub fn screen(&mut self, ui: &mut Ui) {
        let size = self.window.size();
        self.fades.begin(ui.input(|i| i.time), self.still);
        if !self.view.update_due {
            self.fades.gone("update");
        }
        let seen = self.fades.of("window", &format!("{size:?}"));
        match size {
            window::Size::Small => {
                ui.multiply_opacity(seen);
                self.small_window(ui)
            }
            window::Size::Large => self.large_window(ui),
        }
        ui.ctx()
            .request_repaint_after(self.pace(ui.input(|i| i.time)));
    }

    /// Time to the next frame: smooth while something happens, slow when idle. (A change in
    /// the backend, the mouse and the keyboard wake the window at once anyway.)
    fn pace(&self, now: f64) -> Duration {
        let holo = match self.window.size() {
            window::Size::Small => &self.orb,
            window::Size::Large => &self.holo,
        };
        let ms = match self.view.mode {
            _ if self.still => 1000,
            // Changes are drawn at the full rate of the screen, whatever the state.
            _ if holo.busy(self.view.mode, now) || self.fades.busy() => 8,
            Mode::Muted => 66,
            Mode::Idle | Mode::Asking => 33,
            _ => 8,
        };
        Duration::from_millis(ms)
    }

    fn large_window(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let time = if self.still {
            0.0
        } else {
            ui.input(|i| i.time)
        };
        theme::paint_glass(
            ui.painter(),
            rect,
            os::RADIUS,
            self.edit.draft.glass,
            self.window.glass,
            time,
        );
        let mut esc =
            ui.input(|i| i.key_pressed(egui::Key::Escape)) && !ui.ctx().text_edit_focused();
        let in_setup = setup::needed(&self.view);
        if self.doc.is_some() {
            if self.reader(ui, rect) || esc {
                self.doc = None;
            }
        } else if in_setup {
            self.setup_screen(ui, rect);
        } else {
            let dialog = self.dialog.is_some();
            match self.page {
                Page::Main => self.main_screen(ui, rect),
                Page::Settings(s) => self.settings_screen(ui, rect, s),
            }
            // An Escape that closed the text field has done its work.
            esc &= !std::mem::take(&mut self.closed_field);
            if esc && !dialog {
                match self.page {
                    Page::Main => self.window.go(window::Size::Small),
                    Page::Settings(_) => self.leave_settings(),
                }
            }
        }
        self.dialogs(ui);
        if os::OWN_EDGES {
            window::resize_edges(ui.ctx(), rect);
        }
    }

    fn dialogs(&mut self, ui: &mut Ui) {
        let Some(d) = self.dialog else { return };
        let mut close = false;
        let mut delete = false;
        let r = egui::Modal::new(Id::unique("dialog"))
            .backdrop_color(theme::rgba(0, 8, 18, 0.7))
            .frame(
                egui::Frame::new()
                    .fill(theme::DEEP)
                    .stroke(egui::Stroke::new(1.0, theme::line()))
                    .corner_radius(egui::CornerRadius::same(18))
                    .inner_margin(egui::Margin::same(24)),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(440.0);
                ui.spacing_mut().item_spacing.y = 12.0;
                match d {
                    Dialog::DeleteData => {
                        heading(ui, "Delete my data?");
                        ui.label(
                            "This deletes your ChatGPT sign-in, connections, what I remember, \
                             the activity list, your settings and the downloaded voice from this \
                             computer. It cannot be undone.",
                        );
                        small(
                            ui,
                            "Your ChatGPT account and the apps you connected are not changed.",
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            delete = button(ui, "Delete everything", Look::Danger).clicked();
                            close = button(ui, "Keep my data", Look::Ghost).clicked();
                        });
                    }
                    Dialog::PlanNotice => {
                        heading(ui, "You're using your ChatGPT plan");
                        ui.label(PLAN_TEXT);
                        ui.add_space(6.0);
                        close = button(ui, "Got it", Look::Main).clicked();
                    }
                }
            });
        if delete {
            self.act(Action::DeleteMyData);
            self.page = Page::Main;
        }
        if close || delete || r.should_close() {
            self.dialog = None;
        }
    }

    /// The bar at the top of settings and documents: a way back, and the title. The empty part
    /// moves the window.
    fn back_bar(&mut self, ui: &mut Ui, rect: Rect, text: &str) -> bool {
        self.window.drag_bar(ui, rect);
        let mut back = false;
        at(ui, rect, "back-bar", |ui| {
            ui.horizontal_centered(|ui| {
                back = button(ui, "Back", Look::Ghost).clicked();
                ui.add_space(8.0);
                heading(ui, text);
            });
        });
        back
    }
}

/// Shown instead of the app when it cannot start at all.
pub struct Trouble(String);

impl Trouble {
    pub fn new(ctx: &egui::Context, e: &anyhow::Error) -> Self {
        theme::apply(ctx);
        Self(text::clean(&format!("{e:#}"), 500))
    }
}

impl eframe::App for Trouble {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let rect = ui.max_rect();
        theme::paint_glass(ui.painter(), rect, os::RADIUS, 0.0, false, 0.0);
        at(ui, padded(rect), "trouble", |ui| {
            heading(ui, "Assistant JV could not start");
            ui.label(&self.0);
            ui.label("Restart the computer and open the app again. If it still does not start, install the newest version.");
            ui.add_space(8.0);
            if button(ui, "Quit", Look::Main).clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

const PLAN_TEXT: &str = "Requests that need ChatGPT now use the plan you signed in with, and count \
    towards its limits. If you allowed credits there, OpenAI may charge for them. You can see or change your usage on ChatGPT's website at any time.";

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.refresh(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.act(Action::Quit);
        }
        if let Some(w) = frame.winit_window() {
            let w = w.clone();
            self.move_window(ctx, &w);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.screen(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

/// Draws nothing but says to a screen reader what the picture shows, and where it is.
fn picture(ui: &mut Ui, rect: Rect, name: &str) {
    let r = ui.interact(rect, ui.scope_id().with("picture"), egui::Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Image, true, name));
}

/// The state in words, for screen readers.
fn status_word(v: &View) -> &'static str {
    match v.mode {
        Mode::Idle => "Ready",
        Mode::Listening => "Listening",
        Mode::Thinking => "Thinking",
        Mode::Working if cfg!(target_os = "macos") => "Working on your Mac",
        Mode::Working => "Working on your computer",
        Mode::Speaking => "Speaking",
        Mode::Asking => "Waiting for your answer",
        Mode::Muted => "Microphone off",
    }
}

/// The assistant's name, never empty.
fn name_of(s: &Settings) -> String {
    let n = text::clean(&s.assistant_name, 24);
    if n.is_empty() { "JV".into() } else { n }
}

fn coloured(s: impl Into<String>, size: f32, c: Color32) -> RichText {
    RichText::new(s).size(size).color(c)
}

/// The window's content without its edges.
fn padded(rect: Rect) -> Rect {
    let x = if rect.width() < 1000.0 { 26.0 } else { 40.0 };
    rect.shrink2(vec2(x, 20.0))
}

#[cfg(any(test, debug_assertions))]
impl App {
    /// Go straight to a page or state, for pictures and tests.
    pub fn stage(&mut self, name: &str) {
        use settings::Section::*;
        let sections = [
            You,
            Screen,
            Safety,
            Connections,
            Memory,
            Activity,
            Account,
            About,
        ];
        match name {
            "now" => self.page = Page::Settings(Now),
            "type" => self.typing = true,
            "large" => self.was.running = true,
            "small" => self.window.go(window::Size::Small),
            "menu" => {
                self.window.go(window::Size::Small);
                self.window.menu = true;
            }
            "terms" => self.setup.step = setup::Step::Terms,
            "chatgpt" => self.setup.step = setup::Step::ChatGpt,
            "delete" => {
                self.page = Page::Settings(About);
                self.dialog = Some(Dialog::DeleteData);
            }
            "notice" => self.dialog = Some(Dialog::PlanNotice),
            "doc-terms" => self.doc = Some(docs::Reader::new(docs::Doc::Terms)),
            "doc-privacy" => self.doc = Some(docs::Reader::new(docs::Doc::Privacy)),
            "doc-third" => self.doc = Some(docs::Reader::new(docs::Doc::ThirdParty)),
            "doc-font" => self.doc = Some(docs::Reader::new(docs::Doc::Font)),
            s if s.starts_with('s') && s.len() == 2 => {
                self.page = Page::Settings(sections[s[1..].parse::<usize>().unwrap()]);
            }
            _ => {}
        }
    }
}
