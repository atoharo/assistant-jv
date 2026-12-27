//! The large main screen: Today, the hologram with what he says, what he is doing, and a place
//! to type.

use super::settings::Section;
use super::theme::*;
use super::widgets::*;
use super::window::Size;
use super::{App, Page, USAGE_URL, coloured, name_of, padded, picture, status_word, text};
use crate::contract::*;
use eframe::egui::{
    self, Align, Align2, FontId, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};

const EXAMPLES: [&str; 3] = [
    "What's our plan for today?",
    "Open Chrome and check the weather",
    "I-email mo sa team yung report",
];

impl App {
    pub(super) fn main_screen(&mut self, ui: &mut Ui, rect: Rect) {
        let inner = padded(rect);
        let mut top = inner;
        top.set_height(44.0);
        self.header(ui, top);
        let mut y = top.max.y + 12.0;
        if self.view.problem.is_some() {
            y += self.problem(ui, Rect::from_min_max(pos2(inner.min.x, y), inner.max)) + 12.0;
        }

        // The bottom block, from the lowest line upwards.
        let mut low = inner.max.y;
        let mut above = |h: f32, gap: f32| {
            low -= h;
            let r = Rect::from_min_size(pos2(inner.min.x, low), vec2(inner.width(), h));
            low -= gap;
            r
        };
        let plan = above(24.0, 8.0);
        let typed = above(46.0, 12.0);
        self.plan_line(ui, plan);
        self.type_here(ui, typed);
        let v = &self.view;
        let quiet = v.mode == Mode::Idle && !v.running && v.question.is_none();
        // A problem comes before examples when there is not much room.
        if quiet && (v.problem.is_none() || rect.height() > 700.0) {
            let pills = above(44.0, 6.0);
            let hint = above(22.0, 6.0);
            self.examples(ui, hint, pills);
        }

        let mid = Rect::from_min_max(pos2(inner.min.x, y), pos2(inner.max.x, low));
        let side = (inner.width() * 0.21).clamp(196.0, 290.0);
        let mut left = mid;
        left.set_width(side);
        let mut right = mid;
        right.min.x = right.max.x - side;
        self.centred_panel(ui, left, "today", Self::today);
        self.centred_panel(ui, right, "side", Self::side);
        let gap = if rect.width() < 1000.0 { 18.0 } else { 28.0 };
        let centre = Rect::from_min_max(
            pos2(left.max.x + gap, mid.min.y),
            pos2(right.min.x - gap, mid.max.y),
        );
        self.centre(ui, centre);
    }

    fn header(&mut self, ui: &mut Ui, r: Rect) {
        self.window.drag_bar(ui, r);
        at(ui, r, "name", |ui| {
            ui.horizontal_centered(|ui| {
                let name = format!("Assistant {}", name_of(&self.view.settings));
                let t = RichText::new(&name)
                    .font(FontId::new(24.0, semibold()))
                    .color(WHITE);
                let l = ui.label(t);
                l.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::Heading, true, &name)
                });
            });
        });
        let b = UiBuilder::new()
            .max_rect(r)
            .layout(Layout::right_to_left(Align::Center))
            .id_salt("tools");
        ui.scope_builder(b, |ui| {
            if button(ui, "Make small", Look::Ghost).clicked() {
                self.window.go(Size::Small);
            }
            if button(ui, "Stop", Look::Ghost).clicked() {
                self.act(Action::Stop);
            }
            let muted = self.view.muted;
            let mute = if muted {
                "Turn microphone on"
            } else {
                "Mute microphone"
            };
            if button(ui, mute, Look::Ghost).clicked() {
                self.act(Action::Mute(!muted));
            }
            if button(ui, "Settings", Look::Ghost).clicked() {
                self.page = Page::Settings(Section::You);
            }
        });
    }

    /// Draws the problem and returns its height.
    fn problem(&mut self, ui: &mut Ui, area: Rect) -> f32 {
        let Some(text) = self.view.problem.as_ref().map(|p| text::clean(p, 400)) else {
            return 0.0;
        };
        let (label, action) = if self.view.usage_limit {
            ("Manage usage", Action::OpenUrl(USAGE_URL.into()))
        } else {
            ("OK", Action::DismissProblem)
        };
        let bw = button_width(ui, label, Look::Ghost) + 4.0;
        let tw = area.width() - bw - 60.0;
        let h = text_size(ui, &text, font(BODY), tw).y.max(44.0) + 16.0;
        let r = Rect::from_min_size(area.min, vec2(area.width(), h));
        ui.painter().rect(
            r,
            14.0,
            rgba(60, 34, 4, 0.8),
            Stroke::new(1.0, WARN),
            egui::StrokeKind::Inside,
        );
        let t = Rect::from_min_size(r.min + vec2(18.0, 0.0), vec2(tw, h));
        let b = UiBuilder::new()
            .max_rect(t)
            .layout(Layout::left_to_right(Align::Center))
            .id_salt("problem");
        ui.scope_builder(b, |ui| {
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
        h
    }

    /// A side panel, in the middle of its height; it scrolls when it does not fit.
    fn centred_panel(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        name: &str,
        add: impl FnOnce(&mut Self, &mut Ui),
    ) {
        let id = Id::unique(("panel-height", name));
        let h = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(r.height());
        let mut area = r;
        area.min.y += ((r.height() - h) / 2.0).max(0.0);
        at(ui, area, name, |ui| {
            let out = ScrollArea::vertical()
                .id_salt(name)
                .auto_shrink([false, true])
                .max_height(area.height())
                .show(ui, |ui| {
                    ui.set_width(r.width() - 4.0);
                    add(self, ui)
                });
            let now = out.content_size.y;
            if (now - h).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, now));
                ui.ctx().request_discard("panel height");
            }
        });
    }

    fn today(&mut self, ui: &mut Ui) {
        title(ui, "Today");
        ui.spacing_mut().item_spacing.y = 12.0;
        if self.view.today.is_empty() {
            let linked = self.view.connections.iter().any(|c| c.connected);
            if linked {
                ui.label(coloured("Nothing planned. The day is yours.", BODY, TEXT));
                return;
            }
            ui.label(coloured(
                "Your calls and tasks can be here. Connect an app you use, such as your \
                 calendar or task list.",
                BODY,
                TEXT,
            ));
            if button(ui, "Connect an app", Look::Ghost).clicked() {
                self.page = Page::Settings(Section::Connections);
            }
            return;
        }
        for t in &self.view.today {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let c = if t.urgent { WARN } else { ACCENT };
                let when = text::clean(&t.when, 14);
                let w = 74.0f32.min(ui.available_width() * 0.4);
                ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(w);
                    ui.label(
                        RichText::new(when)
                            .font(FontId::new(BODY, semibold()))
                            .color(c),
                    );
                });
                ui.vertical(|ui| {
                    let w = if t.urgent { WHITE } else { TEXT };
                    ui.label(RichText::new(text::clean(&t.what, 160)).color(w));
                });
            });
        }
    }

    fn side(&mut self, ui: &mut Ui) {
        let v = &self.view;
        let head = text::clean(&v.side_title, 60);
        title(ui, if head.is_empty() { "Ready" } else { &head });
        ui.spacing_mut().item_spacing.y = 12.0;
        for s in &v.side {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 24.0), Sense::hover());
                mark(ui, r.center(), s.state);
                let c = match s.state {
                    StepState::Waiting => MUTED,
                    StepState::Failed => BAD,
                    _ => WHITE,
                };
                ui.vertical(|ui| {
                    let words = text::clean(&s.text, 160);
                    let l = ui.label(RichText::new(&words).color(c));
                    let state = match s.state {
                        StepState::Waiting => "not started",
                        StepState::Now => "now",
                        StepState::Done => "done",
                        StepState::Failed => "failed",
                    };
                    name_it(&l, &format!("{words}, {state}"));
                });
            });
        }
    }

    /// The hologram, and under it the status, the big line and the smaller one.
    fn centre(&mut self, ui: &mut Ui, r: Rect) {
        let v = &self.view;
        let big = text::clean(&v.line, 600);
        let sub = text::clean(&v.sub, 4000);
        let roomy = r.height() > 470.0;
        let long = big.chars().count() > 90;
        let big_size = match (roomy, long) {
            (true, false) => 40.0,
            (true, true) => 27.0,
            (false, false) => 31.0,
            (false, true) => 22.0,
        };
        let sub_size = if roomy { 18.0 } else { BODY };
        let big_font = FontId::new(big_size, light());
        let big_w = r.width().min(760.0);
        let sub_w = r.width().min(580.0);
        let high = |t: &str, f: &FontId, w: f32| {
            if t.is_empty() {
                0.0
            } else {
                text_size(ui, t, f.clone(), w).y + 4.0
            }
        };
        let ask = if v.question.is_some() { 56.0 } else { 0.0 };
        let words = high(&big, &big_font, big_w) + high(&sub, &font(sub_size), sub_w);
        // The words come first; the hologram gets the rest, but never disappears.
        let most = (r.height() - 26.0 - ask - 170.0).max(60.0);
        let words = words.min(most);
        let below = 26.0 + words + ask;
        // a steady size while short lines change
        let steady = below.max(if roomy { 142.0 } else { 118.0 } + ask);
        let side = (r.height() - steady).min(r.width()).clamp(120.0, 540.0);
        let total = side + below;
        let y = r.min.y + ((r.height() - total) / 2.0).max(0.0);
        let holo = Rect::from_min_size(pos2(r.center().x - side / 2.0, y), Vec2::splat(side));
        let now = ui.input(|i| i.time);
        self.holo
            .paint(ui.painter(), holo, v.mode, v.level, now, self.still);
        let status = status_word(v);
        picture(ui, holo, &format!("Hologram: {status}"));

        let mut line = Rect::from_min_size(pos2(r.min.x, holo.max.y), vec2(r.width(), 26.0));
        let c = if v.mode == Mode::Asking { WARN } else { ACCENT };
        let seen = self.fades.of("status", status);
        centred_text(
            ui,
            line.center(),
            status,
            FontId::new(BODY, semibold()),
            c.gamma_multiply(seen),
        );
        let seen = [self.fades.of("line", &big), self.fades.of("sub", &sub)];
        line = Rect::from_min_size(pos2(r.min.x, line.max.y), vec2(r.width(), words));
        let mut region = line;
        region.max.y += 2.0;
        at(ui, region, "words", |ui| {
            ScrollArea::vertical()
                .id_salt("words")
                .auto_shrink([false, false])
                .max_height(region.height())
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.style_mut().interaction.selectable_labels = true;
                    for (t, f, c, w) in [
                        (&big, big_font, WHITE.gamma_multiply(seen[0]), big_w),
                        (&sub, font(sub_size), SOFT.gamma_multiply(seen[1]), sub_w),
                    ] {
                        if t.is_empty() {
                            continue;
                        }
                        let h = text_size(ui, t, f.clone(), w).y;
                        let size = vec2(ui.available_width(), h);
                        ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), |ui| {
                            let mut job = egui::text::LayoutJob::simple(t.clone(), f, c, w);
                            job.halign = Align::Center;
                            let l = ui.add(egui::Label::new(job));
                            ui.ctx().accesskit_node_builder(l.id, |n| {
                                n.set_live(egui::accesskit::Live::Polite);
                            });
                        });
                    }
                });
        });
        if let Some(q) = self.view.question.clone() {
            let row = Rect::from_min_size(pos2(r.min.x, line.max.y + 10.0), vec2(r.width(), 46.0));
            let mut yes = text::clean(&q.yes, 40);
            if yes.is_empty() {
                yes = "Yes".into();
            }
            let hit = at(ui, row, "answer", |ui| {
                centred_buttons(ui, &[(&yes, Look::Main), ("No", Look::Ghost)])
            });
            if let Some(i) = hit {
                self.act(Action::Answer(i == 0));
            }
        }
    }

    fn examples(&mut self, ui: &mut Ui, hint: Rect, pills: Rect) {
        let name = name_of(&self.view.settings);
        let t = format!("Say \"{name}\", then for example (or click one):");
        centred_text(ui, hint.center(), &t, font(BODY), MUTED);
        // as many as fit
        let mut room = pills.width() + 12.0;
        let fit: Vec<(&str, Look)> = EXAMPLES
            .into_iter()
            .map(|e| (e, Look::Ghost))
            .take_while(|(e, l)| {
                room -= button_width(ui, e, *l) + 12.0;
                room >= 0.0
            })
            .collect();
        if let Some(i) = at(ui, pills, "examples", |ui| centred_buttons(ui, &fit)) {
            self.act(Action::Ask(EXAMPLES[i].into()));
        }
    }

    fn type_here(&mut self, ui: &mut Ui, r: Rect) {
        let w = r.width().min(640.0);
        let r = Rect::from_center_size(r.center(), vec2(w, r.height()));
        let id = Id::unique("type-here");
        let on = ui.memory(|m| m.has_focus(id));
        ui.painter().rect(
            r,
            23.0,
            rgba(0, 12, 26, 0.6),
            Stroke::new(if on { 2.0 } else { 1.0 }, if on { WHITE } else { line() }),
            egui::StrokeKind::Inside,
        );
        let send_w = button_width(ui, "Send", Look::Link) + 2.0;
        let line = ui.fonts_mut(|f| f.row_height(&font(BODY)));
        let field = Rect::from_min_max(
            pos2(r.min.x + 22.0, r.center().y - line / 2.0),
            pos2(r.max.x - send_w - 26.0, r.center().y + line / 2.0),
        );
        let mut go = false;
        at(ui, field, "typed", |ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .id(id)
                    .frame(Frame::NONE)
                    .margin(Margin::ZERO)
                    .hint_text(RichText::new("Or type here").color(MUTED))
                    .font(font(BODY))
                    .text_color(WHITE)
                    .char_limit(4000)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(f32::INFINITY),
            );
            name_it(&e, "Or type here");
            go = e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if go {
                e.request_focus();
            }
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
        }
    }

    fn plan_line(&mut self, ui: &mut Ui, r: Rect) {
        let (words, link) = match &self.view.account {
            Account::SignedIn {
                plan_enabled: true, ..
            } => ("Using ChatGPT plan", "Manage usage"),
            Account::SignedIn { .. } => ("ChatGPT plan is not turned on", "Turn it on"),
            Account::SigningIn => ("Waiting for you in the browser", "Cancel"),
            _ => ("ChatGPT is not connected: simple commands only", "Connect"),
        };
        let f = font(SMALL);
        let (a, b) = (
            text_size(ui, words, f.clone(), f32::INFINITY).x,
            text_size(ui, link, f.clone(), f32::INFINITY).x,
        );
        let x = r.center().x - (a + b + 22.0) / 2.0;
        let mid = r.center().y;
        let p = ui.painter();
        p.text(pos2(x, mid), Align2::LEFT_CENTER, words, f, MUTED);
        p.circle_filled(pos2(x + a + 11.0, mid), 1.5, MUTED);
        let spot = Rect::from_min_size(pos2(x + a + 22.0, r.min.y), vec2(b + 2.0, r.height()));
        let hit = at(ui, spot, "plan", |ui| {
            let l = ui.link(RichText::new(link).size(SMALL).color(ACCENT).underline());
            focus_ring(ui, &l, 4);
            l.clicked()
        });
        if hit {
            match (&self.view.account, link) {
                (Account::SigningIn, _) => self.act(Action::CancelSignIn),
                (_, "Manage usage") => self.act(Action::OpenUrl(USAGE_URL.into())),
                _ => self.page = Page::Settings(Section::Account),
            }
        }
        if let Some(v) = &self.view.update {
            let t = format!("Update to version {}", text::clean(v, 20));
            let w = text_size(ui, &t, font(SMALL), f32::INFINITY).x + 4.0;
            let spot = Rect::from_min_size(pos2(r.max.x - w, r.min.y), vec2(w, r.height()));
            let hit = at(ui, spot, "update", |ui| {
                let l = ui.link(RichText::new(&t).size(SMALL).color(ACCENT).underline());
                focus_ring(ui, &l, 4);
                l.clicked()
            });
            if hit {
                self.act(Action::InstallUpdate);
                self.page = Page::Settings(Section::Account);
            }
        }
    }
}
