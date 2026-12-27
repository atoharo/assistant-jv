//! `jv-app --shots DIR` (debug builds only): draws every screen with the real renderer and
//! saves pictures, to look at sizes, clipping and contrast. Linux has no blur behind windows,
//! so a colourful, already blurred desktop is painted there instead.

use crate::contract::*;
use crate::demo::{first_view, ready_view};
use crate::ui::{self, App};
use eframe::egui::{self, Color32, ColorImage, Mesh, Rect, Shape, Ui, Vec2, pos2, vec2};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Fixed(View);

impl Backend for Fixed {
    fn view(&self) -> View {
        self.0.clone()
    }
    fn act(&self, _: Action) {}
    fn on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
}

struct Shot {
    name: String,
    size: Vec2,
    scale: f32,
    view: View,
    /// A page or state of the UI itself; see `App::stage`.
    stage: &'static str,
    /// 0 = colourful desktop, 1 = white page, 2 = dark page.
    ground: u8,
}

fn scenes() -> Vec<(&'static str, View, &'static str)> {
    let r = ready_view;
    let set = |f: &dyn Fn(&mut View)| {
        let mut v = r();
        f(&mut v);
        v
    };
    let steps = |v: &mut View| {
        v.side_title = "What I am doing".into();
        v.side = [
            ("Open Canva", StepState::Done),
            ("Find the latest homepage design", StepState::Done),
            ("Download it as an image", StepState::Now),
            ("Save it to your desktop", StepState::Waiting),
        ]
        .map(|(t, state)| Step {
            text: t.into(),
            state,
        })
        .to_vec();
    };
    let question = Question {
        text: "The email to the team is ready. Shall I send it?".into(),
        yes: "Yes, send it".into(),
    };
    let newer = |v: &mut View| {
        v.update = Some("1.1.0".into());
        v.update_due = true;
    };
    let failed = |v: &mut View| {
        newer(v);
        v.updating = Updating::Failed(
            "The download stopped. Check your internet connection and try again.".into(),
        );
    };
    let mut out = vec![
        ("main-idle", r(), ""),
        ("main-typing", r(), "type"),
        ("options-now", set(&steps), "now"),
        ("options-muted", set(&|v| v.muted = true), "now"),
        (
            "main-speaking",
            set(&|v| {
                v.mode = Mode::Speaking;
                v.level = 0.9;
            }),
            "",
        ),
        (
            "main-listening",
            set(&|v| {
                v.mode = Mode::Listening;
                v.level = 0.5;
                v.line = "\"What's our plan for today?\"".into();
                v.sub.clear();
            }),
            "",
        ),
        (
            "main-thinking",
            set(&|v| {
                v.mode = Mode::Thinking;
                v.line = "One moment.".into();
                v.sub.clear();
            }),
            "",
        ),
        (
            "main-working",
            set(&|v| {
                v.mode = Mode::Working;
                v.running = true;
                v.line = "Getting the latest design.".into();
                v.sub = "You can keep talking to me while I do this.".into();
                steps(v);
            }),
            "large",
        ),
        (
            "main-asking",
            set(&|v| {
                v.mode = Mode::Asking;
                v.line = "The email to the team is ready.".into();
                v.sub = "Shall I send it?".into();
                v.question = Some(question.clone());
            }),
            "",
        ),
        (
            "main-muted",
            set(&|v| {
                v.mode = Mode::Muted;
                v.muted = true;
                v.line = "I am not listening.".into();
                v.sub = "Turn the microphone on to talk to me.".into();
            }),
            "",
        ),
        (
            "main-signed-out",
            set(&|v| v.account = Account::SignedOut),
            "",
        ),
        (
            "main-no-permission",
            set(&|v| v.microphone = Permission::Missing),
            "",
        ),
        (
            "options-empty",
            set(&|v| {
                v.today.clear();
                v.connections.clear();
            }),
            "now",
        ),
        ("main-update", set(&newer), ""),
        (
            "main-update-downloading",
            set(&|v| {
                newer(v);
                v.updating = Updating::Downloading(0.4);
            }),
            "",
        ),
        ("main-update-failed", set(&failed), ""),
        ("small-update", set(&newer), "small"),
        ("small-update-failed", set(&failed), "small"),
        (
            "main-problem",
            set(&|v| {
                v.problem = Some("You reached the limit of your ChatGPT plan. It opens again at 9:40 PM, or you can see your usage on ChatGPT's website.".into());
                v.usage_limit = true;
            }),
            "",
        ),
        (
            "main-everything",
            set(&|v| {
                newer(v);
                v.problem = Some(
                    "I lost the connection to ChatGPT. Check your Wi-Fi, then ask me again.".into(),
                );
            }),
            "type",
        ),
        (
            "main-asking-long",
            set(&|v| {
                v.mode = Mode::Asking;
                v.question = Some(Question {
                    text: "Delete 24 files from Downloads? They are: ".to_owned()
                        + &"report-final-version.pdf, ".repeat(24),
                    yes: "Yes, delete all 24 of these files".into(),
                });
            }),
            "",
        ),
        (
            "small",
            set(&|v| {
                v.mode = Mode::Speaking;
                v.level = 0.8;
            }),
            "small",
        ),
        ("small-idle", r(), "small"),
        ("small-menu", set(&|v| v.mode = Mode::Working), "menu"),
        (
            "small-question",
            set(&|v| {
                v.mode = Mode::Asking;
                v.question = Some(question.clone());
            }),
            "small",
        ),
        (
            "small-question-long",
            set(&|v| {
                v.mode = Mode::Asking;
                v.question = Some(Question {
                    text: "Delete 24 files from Downloads? They are: ".to_owned()
                        + &"report-final-version.pdf, ".repeat(24),
                    yes: "Yes, delete all 24 of these files".into(),
                });
            }),
            "small",
        ),
        ("setup-1-names", first_view(), ""),
        ("setup-2-terms", first_view(), "terms"),
    ];
    let accepted = |f: &dyn Fn(&mut View)| {
        let mut v = first_view();
        v.settings.user_name = "Ana".into();
        v.settings.terms_accepted = TERMS_VERSION.into();
        f(&mut v);
        v
    };
    let allowed = |v: &mut View| {
        v.microphone = Permission::Allowed;
        v.screen = Permission::Allowed;
        v.control = Permission::Allowed;
    };
    out.extend([
        ("setup-3-permissions", accepted(&|v| v.microphone = Permission::Allowed), ""),
        ("setup-4-voice", accepted(&|v| allowed(v)), ""),
        ("setup-4-voice-running", accepted(&|v| {
            allowed(v);
            v.speech = Download::Running { done: 143_000_000, total: 412_000_000, label: "Voice".into() };
        }), ""),
        ("setup-4-voice-failed", accepted(&|v| {
            allowed(v);
            v.speech = Download::Failed("The connection was lost. Check your Wi-Fi and try again; it continues where it stopped.".into());
        }), ""),
        ("setup-5-chatgpt", accepted(&|v| { allowed(v); v.speech = Download::Ready; }), ""),
        ("setup-5-chatgpt-waiting", accepted(&|v| {
            allowed(v);
            v.speech = Download::Ready;
            v.account = Account::SigningIn;
        }), ""),
        ("setup-5-chatgpt-failed", accepted(&|v| {
            allowed(v);
            v.speech = Download::Ready;
            v.account = Account::Failed("The sign-in page was closed before it finished. Try again.".into());
        }), ""),
        ("setup-5-chatgpt-notice", accepted(&|v| {
            allowed(v);
            v.speech = Download::Ready;
            v.account = r().account;
        }), "chatgpt"),
        ("setup-6-done", accepted(&|v| {
            allowed(v);
            v.speech = Download::Ready;
            v.account = r().account;
        }), ""),
        ("setup-new-terms", set(&|v| v.settings.terms_accepted = "2020-01-01".into()), ""),
        ("settings-names", r(), "s0"),
        ("settings-voice-reading", set(&|v| v.known_voice = KnownVoice::Reading {
            sentence: "Good morning. Please open my calendar and tell me the plan for today.",
            done: 1,
            of: 4,
            again: true,
        }), "s0"),
        ("settings-voice-known", set(&|v| v.known_voice = KnownVoice::Yes), "s0"),
        ("settings-window", set(&|v| v.settings.small_pos = Some((9.0, 9.0))), "s1"),
        ("settings-blocked", r(), "s2"),
        ("settings-connections", set(&|v| {
            v.connections[1].problem = Some("The sign-in was closed. Press Connect to try again.".into());
        }), "s3"),
        ("settings-google", set(&|v| {
            v.connections[0].needs_google_key = true;
            v.connections[0].connected = false;
        }), "s3"),
        ("settings-memory", r(), "s4"),
        ("settings-activity", r(), "s5"),
        ("settings-updating", set(&|v| {
            v.update = Some("1.1.0".into());
            v.updating = Updating::Downloading(0.4);
        }), "s6"),
        ("settings-account", set(&|v| v.update = Some("1.1.0".into())), "s6"),
        ("settings-about", r(), "s7"),
        ("settings-delete", r(), "delete"),
        ("doc-terms", r(), "doc-terms"),
        ("doc-privacy", r(), "doc-privacy"),
        ("doc-third-party", r(), "doc-third"),
        ("doc-font", r(), "doc-font"),
        ("notice-plan", r(), "notice"),
    ]);
    out
}

fn list() -> Vec<Shot> {
    let mut out = vec![];
    for (w, h, scale) in [
        (1280.0, 800.0, 1.0),
        (1280.0, 800.0, 2.0),
        (860.0, 580.0, 1.0),
        (800.0, 600.0, 1.0),
        (1440.0, 900.0, 1.0),
        (1920.0, 1080.0, 1.0),
        (860.0, 580.0, 2.0),
        (1920.0, 1080.0, 2.0),
    ] {
        for (name, view, stage) in scenes() {
            let small = name.starts_with("small");
            let main_sizes = w == 1280.0 || (w == 800.0 && scale == 1.0);
            // the biggest sizes only for a few screens
            if !main_sizes
                && !matches!(
                    name,
                    "main-speaking" | "main-asking" | "setup-2-terms" | "options-now"
                )
            {
                continue;
            }
            if small && w != 1280.0 {
                continue;
            }
            let size = match name {
                "small" | "small-idle" => vec2(96.0, 96.0),
                _ if small => vec2(440.0, 340.0),
                _ => vec2(w, h),
            };
            let tag = if small {
                format!("{scale}x")
            } else {
                format!("{w}x{h}@{scale}x")
            };
            out.push(Shot {
                name: format!("{name}-{tag}"),
                size,
                scale,
                view,
                stage,
                ground: 0,
            });
        }
    }
    for (name, glass) in [("dark", 0.0), ("middle", 0.5), ("clear", 1.0)] {
        let mut view = ready_view();
        view.settings.glass = glass;
        out.push(Shot {
            name: format!("white-behind-glass-{name}"),
            size: vec2(1280.0, 800.0),
            scale: 1.0,
            view,
            stage: "",
            ground: 1,
        });
    }
    for (mode, name) in [
        (Mode::Idle, "idle"),
        (Mode::Listening, "listening"),
        (Mode::Thinking, "thinking"),
        (Mode::Working, "working"),
        (Mode::Speaking, "speaking"),
        (Mode::Asking, "asking"),
        (Mode::Muted, "muted"),
    ] {
        for (ground, behind) in [(1, "white"), (2, "dark")] {
            let mut view = ready_view();
            view.mode = mode;
            view.level = 0.6;
            out.push(Shot {
                name: format!("orb-{name}-{behind}"),
                size: vec2(96.0, 96.0),
                scale: 2.0,
                view,
                stage: "small",
                ground,
            });
        }
    }
    out
}

struct Shots {
    dir: PathBuf,
    list: Vec<Shot>,
    at: usize,
    frames: u32,
    since: std::time::Instant,
    app: Option<App>,
    done: Arc<Mutex<Option<Arc<ColorImage>>>>,
    asked: bool,
}

pub fn run(mut options: eframe::NativeOptions, dir: String) -> eframe::Result {
    options.viewport = options.viewport.with_position([0.0, 0.0]);
    options.centered = false;
    let only = std::env::var("SHOTS").unwrap_or_default();
    let list: Vec<Shot> = list()
        .into_iter()
        .filter(|s| only.split(',').any(|o| s.name.contains(o)))
        .collect();
    eframe::run_native(
        "shots",
        options,
        Box::new(move |cc| {
            ui::apply_theme(&cc.egui_ctx);
            Ok(Box::new(Shots {
                dir: dir.into(),
                list,
                at: 0,
                frames: 0,
                since: std::time::Instant::now(),
                app: None,
                done: Default::default(),
                asked: false,
            }))
        }),
    )
}

/// A blurred desktop: soft patches of colour, like windows out of focus.
fn desktop(ui: &Ui, r: Rect, ground: u8, dim: f32) {
    let p = ui.painter();
    if ground > 0 {
        let page = if ground == 1 { 255.0 } else { 24.0 };
        p.rect_filled(r, 0.0, Color32::from_gray((page * dim) as u8));
        return;
    }
    let (nx, ny) = (24u32, 16u32);
    let mut m = Mesh::default();
    for y in 0..=ny {
        for x in 0..=nx {
            let (u, v) = (x as f32 / nx as f32, y as f32 / ny as f32);
            let window = (1.0 - ((u - 0.35).abs() * 3.0).powi(4)).clamp(0.0, 1.0)
                * (1.0 - ((v - 0.45).abs() * 2.6).powi(4)).clamp(0.0, 1.0);
            let base = [
                200.0 * (0.5 + 0.5 * (u * 5.0 + v * 2.0).sin()),
                120.0 + 80.0 * (v * 6.0).cos(),
                170.0 + 80.0 * (u * 4.0 - v * 3.0).cos(),
            ];
            let c = base.map(|b| ((b + (248.0 - b) * window) * dim) as u8);
            m.colored_vertex(
                pos2(r.min.x + u * r.width(), r.min.y + v * r.height()),
                Color32::from_rgb(c[0], c[1], c[2]),
            );
        }
    }
    let row = nx + 1;
    for y in 0..ny {
        for x in 0..nx {
            let i = y * row + x;
            m.add_triangle(i, i + 1, i + row);
            m.add_triangle(i + 1, i + row + 1, i + row);
        }
    }
    p.add(Shape::mesh(m));
}

impl eframe::App for Shots {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        let Some(shot) = self.list.get(self.at) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        if self.app.is_none() {
            ctx.set_zoom_factor(shot.scale);
            ctx.memory_mut(|m| *m = Default::default());
            ctx.set_zoom_factor(shot.scale);
            let mut app = App::new(&ctx, Arc::new(Fixed(shot.view.clone())));
            app.stage(shot.stage);
            self.app = Some(app);
            self.frames = 0;
            self.since = std::time::Instant::now();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(shot.size));
        let app = self.app.as_mut().unwrap();
        let rect = ui.max_rect();
        if (rect.size() - shot.size).length() < 1.5 {
            self.frames += 1;
        }
        desktop(ui, rect, shot.ground, 1.0);
        app.refresh(&ctx);
        app.window.glass = true;
        app.screen(ui);
        // Long enough for every change of state to end.
        if self.frames > 14 && self.since.elapsed().as_millis() > 1300 && !self.asked {
            self.asked = true;
            let done = self.done.clone();
            ctx.request_screenshot(move |img| *done.lock().unwrap() = Some(img));
        }
        let img = self.done.lock().unwrap().take();
        if let Some(img) = img {
            let [w, h] = img.resolution();
            let bytes: Vec<u8> = img
                .pixels()
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect();
            let path = self.dir.join(format!("{}.png", shot.name));
            let ok = image::save_buffer(
                &path,
                &bytes,
                w as u32,
                h as u32,
                image::ExtendedColorType::Rgb8,
            );
            println!("{} {ok:?}", path.display());
            self.asked = false;
            self.app = None;
            self.at += 1;
        }
    }
}
