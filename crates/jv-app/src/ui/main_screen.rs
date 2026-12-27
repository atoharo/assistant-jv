//! The large main screen: the hologram and nothing else, except one quiet button that opens the
//! options. Words appear under the hologram only while the person has to do something: a
//! question, a problem, something that is missing, the text field they opened, or an update.

use super::settings::Section;
use super::theme::*;
use super::widgets::*;
use super::window::Size;
use super::{App, Page, USAGE_URL, os, status_word, text, update};
use crate::contract::*;
use eframe::egui::{
    self, Align, Align2, FontId, Frame, Id, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};

/// Between the things under the hologram, and from the window's edge.
const GAP: f32 = 16.0;
const EDGE: f32 = 24.0;

/// What is missing before it can fully help: one line and the one button that solves it.
struct Notice {
    words: String,
    button: &'static str,
    go: Go,
}

enum Go {
    Act(Action),
    Page(Section),
}

/// The most important thing that is missing, if any. Only one is shown at a time.
fn notice(v: &View) -> Option<Notice> {
    let one = |words: &str, button, go| {
        Some(Notice {
            words: words.into(),
            button,
            go,
        })
    };
    match &v.account {
        Account::SignedIn {
            plan_enabled: true, ..
        } => {}
        Account::SignedIn { .. } => {
            return one(
                "Your ChatGPT plan is not turned on here.",
                "Turn it on",
                Go::Page(Section::Account),
            );
        }
        Account::SigningIn => {
            return one(
                "Waiting for you in the browser.",
                "Cancel",
                Go::Act(Action::CancelSignIn),
            );
        }
        Account::SignedOut | Account::Failed(_) => {
            return one(
                "ChatGPT is not connected.",
                "Connect",
                Go::Page(Section::Account),
            );
        }
    }
    match &v.speech {
        Download::Ready => {}
        Download::Running { done, total, .. } => {
            let part = *done as f32 / (*total).max(1) as f32 * 100.0;
            return one(
                &format!("Downloading my voice: {part:.0} %"),
                "Details",
                Go::Page(Section::You),
            );
        }
        Download::Needed | Download::Failed(_) => {
            return one(
                "My voice is not on this computer yet.",
                "Download",
                Go::Page(Section::You),
            );
        }
    }
    let missing = |p: &Permission| *p == Permission::Missing;
    let words = if missing(&v.microphone) {
        "I may not use the microphone, so I cannot hear you."
    } else if missing(&v.screen) {
        "I may not see the screen, so I cannot use your apps."
    } else if missing(&v.control) {
        "I may not click or type, so I cannot use your apps."
    } else {
        return None;
    };
    one(words, "Fix it", Go::Page(Section::Safety))
}

/// What can be under the hologram, from top to bottom.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Problem,
    Question,
    Update,
    Notice,
    Type,
}

impl App {
    pub(super) fn main_screen(&mut self, ui: &mut Ui, rect: Rect) {
        // Any empty place moves the window, except its edge, which resizes it. What comes after
        // this lies on top of it.
        self.window.drag_bar(ui, rect.shrink(8.0));
        self.open_field_on_typing(ui);

        let notice = notice(&self.view);
        let mut parts = vec![];
        if self.view.problem.is_some() {
            parts.push(Part::Problem);
        }
        if self.view.question.is_some() {
            parts.push(Part::Question);
        } else if self.view.update_due {
            // Never next to a question: only one thing may ask for a yes.
            parts.push(Part::Update);
        }
        // A problem says it better than the line does.
        if notice.is_some() && self.view.problem.is_none() {
            parts.push(Part::Notice);
        }
        if self.typing {
            parts.push(Part::Type);
        }
        let room = rect.shrink(EDGE);
        let sizes: Vec<Vec2> = parts
            .iter()
            .map(|p| match p {
                Part::Problem => self.problem_size(ui, room.width()),
                Part::Question => question_size(ui, &self.view, room),
                Part::Update => update::size(ui, &self.view, update::WIDE.min(room.width())),
                Part::Notice => vec2(room.width(), 44.0),
                Part::Type => vec2(room.width().min(560.0), 48.0),
            })
            .collect();
        let below: f32 = sizes.iter().map(|s| s.y + GAP).sum();

        // The hologram takes what is left, and glides there when something appears below it.
        let mut space = rect;
        space.max.y -= if below > 0.0 { below + EDGE - 8.0 } else { 0.0 };
        let side = (space.height() - 16.0).min(space.width() - 16.0).max(140.0);
        let (side, y) = if self.still {
            (side, space.center().y)
        } else {
            let c = ui.ctx();
            (
                c.animate_value_with_time(Id::unique("holo-side"), side, 0.24),
                c.animate_value_with_time(Id::unique("holo-y"), space.center().y, 0.24),
            )
        };
        let holo = Rect::from_center_size(pos2(rect.center().x, y), Vec2::splat(side));
        self.hologram(ui, rect, holo);
        self.options_button(ui, rect);

        let mut y = rect.max.y - EDGE - (below - GAP).max(0.0);
        for (part, size) in parts.into_iter().zip(sizes) {
            let r = Rect::from_min_size(pos2(rect.center().x - size.x / 2.0, y), size);
            y = r.max.y + GAP;
            match part {
                Part::Problem => self.problem(ui, r),
                Part::Question => self.question(ui, r),
                Part::Update => self.update_card(ui, r),
                Part::Notice => {
                    if let Some(n) = &notice {
                        self.notice(ui, r, n);
                    }
                }
                Part::Type => self.type_here(ui, r),
            }
        }
    }

    /// Paint it, and let a click make it small, as a click on the small one opens it.
    fn hologram(&mut self, ui: &mut Ui, window: Rect, r: Rect) {
        let v = &self.view;
        self.holo.paint(
            ui.painter(),
            r,
            Some((window, os::RADIUS)),
            v.mode,
            v.level,
            ui.input(|i| i.time),
            self.still,
        );
        let hit = Rect::from_center_size(r.center(), r.size() * 0.86);
        let resp = ui.interact(hit, ui.scope_id().with("hologram"), Sense::click());
        let name = format!("Hologram: {}. Click to make small.", status_word(v));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &name));
        if resp.has_focus() {
            ui.painter()
                .circle_stroke(r.center(), hit.width() / 2.0, Stroke::new(2.0, WHITE));
        }
        if resp.clicked() {
            self.window.go(Size::Small);
            ui.ctx().request_repaint();
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    /// The only button of the main screen.
    fn options_button(&mut self, ui: &mut Ui, window: Rect) {
        let r = Rect::from_min_size(
            pos2(window.max.x - 14.0 - 44.0, window.min.y + 14.0),
            Vec2::splat(44.0),
        );
        let resp = ui.interact(r, ui.scope_id().with("options"), Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, "Options")
        });
        let hot = resp.hovered() || resp.has_focus();
        let p = ui.painter();
        if hot {
            p.circle_filled(r.center(), 22.0, rgba(95, 224, 255, 0.16));
        }
        focus_ring(ui, &resp, 24);
        // Two sliders: what is behind it is what can be set.
        let ink = if hot {
            WHITE
        } else {
            ACCENT.gamma_multiply(0.75)
        };
        let line = Stroke::new(1.6, ink);
        let c = r.center();
        for (dy, knob) in [(-4.5, 3.5), (4.5, -3.5)] {
            let mid = c + vec2(knob, dy);
            p.line_segment([c + vec2(-9.0, dy), mid - vec2(3.2, 0.0)], line);
            p.line_segment([mid + vec2(3.2, 0.0), c + vec2(9.0, dy)], line);
            p.circle_stroke(mid, 3.2, line);
        }
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.page = Page::Settings(Section::Now);
        }
    }

    fn problem_size(&self, ui: &Ui, room: f32) -> Vec2 {
        let (text, label, _) = self.problem_parts();
        let bw = button_width(ui, label, Look::Ghost) + 4.0;
        // As narrow as the words allow, but not a tower.
        let most = room.min(700.0) - bw - 60.0;
        let t = text_size(ui, &text, font(BODY), most);
        vec2(t.x.ceil() + 1.0 + bw + 60.0, t.y.max(44.0) + 20.0)
    }

    /// The words, and the button that helps.
    fn problem_parts(&self) -> (String, &'static str, Action) {
        let text = text::clean(self.view.problem.as_deref().unwrap_or_default(), 400);
        if self.view.usage_limit {
            (text, "Manage usage", Action::OpenUrl(USAGE_URL.into()))
        } else {
            (text, "OK", Action::DismissProblem)
        }
    }

    fn problem(&mut self, ui: &mut Ui, r: Rect) {
        let (text, label, action) = self.problem_parts();
        surface(ui, r, WARN.gamma_multiply(0.7));
        let bw = button_width(ui, label, Look::Ghost) + 4.0;
        let wide = r.width() - bw - 59.0;
        let h = text_size(ui, &text, font(BODY), wide).y;
        let t = Rect::from_min_size(pos2(r.min.x + 22.0, r.center().y - h / 2.0), vec2(wide, h));
        at(ui, t, "problem", |ui| {
            let l = ui.add(egui::Label::new(RichText::new(&text).color(WHITE)).wrap());
            ui.ctx()
                .accesskit_node_builder(l.id, |n| n.set_live(egui::accesskit::Live::Assertive));
        });
        let b = Rect::from_min_size(
            pos2(r.max.x - bw - 14.0, r.center().y - 22.0),
            vec2(bw, 44.0),
        );
        if at(ui, b, "problem-button", |ui| button(ui, label, Look::Ghost)).clicked() {
            self.act(action);
            if self.view.usage_limit {
                self.act(Action::DismissProblem);
            }
        }
    }

    fn question(&mut self, ui: &mut Ui, r: Rect) {
        let Some(q) = self.view.question.clone() else {
            return;
        };
        let seen = self.fades.of("question", &q.text);
        let (words, f) = question_words(&q);
        let mut region = r;
        region.max.y -= 44.0 + GAP;
        at(ui, region, "question", |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(region.height())
                .show(ui, |ui| {
                    let h = text_size(ui, &words, f.clone(), region.width()).y;
                    let c = WHITE.gamma_multiply(seen);
                    let mut job = egui::text::LayoutJob::simple(words, f, c, region.width());
                    job.halign = Align::Center;
                    ui.allocate_ui_with_layout(
                        vec2(region.width(), h),
                        egui::Layout::top_down(Align::Center),
                        |ui| {
                            let l = ui.add(egui::Label::new(job));
                            ui.ctx().accesskit_node_builder(l.id, |n| {
                                n.set_live(egui::accesskit::Live::Assertive);
                            });
                        },
                    );
                });
        });
        let mut yes = text::clean(&q.yes, 40);
        if yes.is_empty() {
            yes = "Yes".into();
        }
        let row = r.with_min_y(r.max.y - 44.0);
        let hit = at(ui, row, "answer", |ui| {
            centred_buttons(ui, &[(&yes, Look::Main), ("No", Look::Ghost)])
        });
        if let Some(i) = hit {
            self.act(Action::Answer(i == 0));
        }
    }

    fn notice(&mut self, ui: &mut Ui, r: Rect, n: &Notice) {
        let w = text_size(ui, &n.words, font(BODY), f32::INFINITY).x;
        let bw = button_width(ui, n.button, Look::Ghost) + 2.0;
        let x = r.center().x - (w + 16.0 + bw) / 2.0;
        let line = ui.fonts_mut(|f| f.row_height(&font(BODY)));
        let t = Rect::from_min_size(pos2(x, r.center().y - line / 2.0), vec2(w + 4.0, line));
        at(ui, t, "notice", |ui| {
            ui.label(RichText::new(&n.words).color(TEXT));
        });
        let b = Rect::from_min_size(pos2(x + w + 16.0, r.min.y), vec2(bw, 44.0));
        if at(ui, b, "notice-button", |ui| {
            button(ui, n.button, Look::Ghost)
        })
        .clicked()
        {
            match &n.go {
                Go::Act(a) => self.act(a.clone()),
                Go::Page(s) => self.page = Page::Settings(*s),
            }
        }
    }

    /// Open the text field, ready to type in.
    pub(super) fn type_instead(&mut self, ctx: &egui::Context) {
        self.page = Page::Main;
        self.typing = true;
        ctx.memory_mut(|m| m.request_focus(Id::unique("type-here")));
    }

    /// A letter on the main screen opens the text field and is its first letter.
    fn open_field_on_typing(&mut self, ui: &Ui) {
        if self.typing || self.dialog.is_some() || ui.ctx().text_edit_focused() {
            return;
        }
        // Space and Enter press the button that has the keyboard, so they do not count.
        let first: String = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(t) if t.chars().all(char::is_alphanumeric) => {
                        Some(t.as_str())
                    }
                    _ => None,
                })
                .collect()
        });
        if first.is_empty() {
            return;
        }
        self.input = first;
        self.type_instead(ui.ctx());
        // The field would take the same letter again.
        ui.ctx().input_mut(|i| {
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        });
        let id = Id::unique("type-here");
        let mut s = egui::text_edit::TextEditState::default();
        let end = egui::text::CCursor::new(self.input.chars().count());
        s.cursor
            .set_char_range(Some(egui::text::CCursorRange::one(end)));
        s.store(ui.ctx(), id);
    }

    fn type_here(&mut self, ui: &mut Ui, r: Rect) {
        let id = Id::unique("type-here");
        let on = ui.memory(|m| m.has_focus(id));
        ui.painter().rect(
            r,
            24.0,
            rgba(0, 12, 26, 0.7),
            Stroke::new(if on { 1.5 } else { 1.0 }, if on { ACCENT } else { line() }),
            egui::StrokeKind::Inside,
        );
        let send_w = button_width(ui, "Send", Look::Link) + 2.0;
        let line = ui.fonts_mut(|f| f.row_height(&font(BODY)));
        let field = Rect::from_min_max(
            pos2(r.min.x + 22.0, r.center().y - line / 2.0),
            pos2(r.max.x - send_w - 26.0, r.center().y + line / 2.0),
        );
        let mut go = false;
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
        at(ui, field, "typed", |ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .id(id)
                    .frame(Frame::NONE)
                    .margin(Margin::ZERO)
                    .hint_text(RichText::new("Type instead").color(MUTED))
                    .font(font(BODY))
                    .text_color(WHITE)
                    .char_limit(4000)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(f32::INFINITY),
            );
            name_it(&e, "Type instead");
            go = e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        let some = !self.input.trim().is_empty();
        let b = Rect::from_min_size(
            pos2(r.max.x - send_w - 16.0, r.center().y - 15.0),
            vec2(send_w, 30.0),
        );
        go |= at(ui, b, "send", |ui| {
            button_as(ui, "Send", None, Look::Link, some)
        })
        .clicked();
        if go && some {
            let t = std::mem::take(&mut self.input);
            self.act(Action::Ask(t.trim().to_owned()));
            close = true;
        }
        if close {
            // What was typed stays for the next time.
            self.typing = false;
            self.closed_field = true;
            ui.ctx().memory_mut(|m| m.surrender_focus(id));
        }
    }
}

fn question_words(q: &Question) -> (String, FontId) {
    let words = text::clean(&q.text, 1200);
    let size = if words.chars().count() > 110 {
        18.0
    } else {
        26.0
    };
    (words, FontId::new(size, light()))
}

fn question_size(ui: &Ui, v: &View, room: Rect) -> Vec2 {
    let Some(q) = &v.question else {
        return Vec2::ZERO;
    };
    let (words, f) = question_words(q);
    let w = room.width().min(680.0);
    let h = text_size(ui, &words, f, w).y.min(room.height() * 0.34);
    vec2(w, h.ceil() + 2.0 + GAP + 44.0)
}
