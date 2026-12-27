//! The whole UI, driven through its accessible names like a person with a screen reader would.

use super::*;
use crate::demo::{first_view, ready_view};
use eframe::egui::{Key, PointerButton, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::sync::Mutex;

struct Fake {
    view: Mutex<View>,
    got: Mutex<Vec<Action>>,
}

impl Backend for Fake {
    fn view(&self) -> View {
        self.view.lock().unwrap().clone()
    }
    fn act(&self, a: Action) {
        let mut v = self.view.lock().unwrap();
        match &a {
            Action::AcceptTerms => v.settings.terms_accepted = TERMS_VERSION.into(),
            Action::Save(s) => v.settings = s.clone(),
            Action::FinishSetup => v.settings.setup_done = true,
            _ => {}
        }
        self.got.lock().unwrap().push(a);
    }
    fn on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
}

struct Test {
    h: Harness<'static, Option<App>>,
    back: Arc<Fake>,
}

impl Test {
    fn sized(view: View, size: Vec2) -> Self {
        let back = Arc::new(Fake {
            view: Mutex::new(view),
            got: Mutex::new(vec![]),
        });
        let b = back.clone();
        let h = Harness::builder()
            .with_size(size)
            .with_step_dt(0.05)
            .build_ui_state(
                move |ui, app: &mut Option<App>| {
                    let app = app.get_or_insert_with(|| App::new(ui.ctx(), b.clone()));
                    app.refresh(ui.ctx());
                    app.screen(ui);
                },
                None,
            );
        let mut t = Self { h, back };
        t.steps();
        t
    }

    fn new(view: View) -> Self {
        Self::sized(view, vec2(1280.0, 800.0))
    }

    fn steps(&mut self) {
        self.h.run_steps(5);
    }

    fn app(&mut self) -> &mut App {
        self.h.state_mut().as_mut().unwrap()
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.steps();
    }

    fn change(&mut self, f: impl FnOnce(&mut View)) {
        f(&mut self.back.view.lock().unwrap());
        self.steps();
    }

    fn has(&self, label: &str) -> bool {
        self.h.query_all_by_label_contains(label).next().is_some()
    }

    fn got(&self) -> Vec<Action> {
        std::mem::take(&mut self.back.got.lock().unwrap())
    }
}

#[test]
fn nothing_happens_before_the_terms_are_accepted() {
    let mut t = Test::new(first_view());
    assert!(t.has("What should I call you?"));
    t.h.get_by_role_and_label(egui::accesskit::Role::TextInput, "What should I call you?")
        .focus();
    t.steps();
    t.h.get_by_role_and_label(egui::accesskit::Role::TextInput, "What should I call you?")
        .type_text("Ana");
    t.steps();
    t.click("Continue");
    assert!(
        matches!(&t.got()[..], [Action::Save(s)] if s.user_name == "Ana" && s.assistant_name == "JV")
    );

    // The box is not ticked, so agreeing is not possible yet.
    assert!(
        t.h.get_by_label("Agree and continue")
            .accesskit_node()
            .is_disabled()
    );
    t.click("Agree and continue");
    assert_eq!(t.got(), []);
    t.click("Read the full terms");
    assert!(t.has("Terms of use"));
    t.click("Back");
    t.click("I have read and agree to the terms and the privacy notice.");
    assert_eq!(t.got(), []);
    t.click("Agree and continue");
    assert_eq!(t.got(), [Action::AcceptTerms]);
    assert!(t.has("What I need to help you"));
}

#[test]
fn setup_can_be_finished_without_permissions_download_or_chatgpt() {
    let mut v = first_view();
    v.settings.terms_accepted = TERMS_VERSION.into();
    let mut t = Test::new(v);
    t.click("Allow microphone");
    t.click("Continue without them");
    t.click("Later");
    t.click("Not now");
    t.click("Start");
    assert_eq!(
        t.got(),
        [Action::AskMicrophone, Action::FinishSetup, Action::Hello]
    );
    assert!(t.has("Hologram: "));
}

#[test]
fn signing_in_can_be_cancelled_and_the_plan_is_explained_once() {
    let mut v = first_view();
    v.settings.terms_accepted = TERMS_VERSION.into();
    (v.microphone, v.screen, v.control) = Default::default();
    v.speech = Download::Ready;
    let mut t = Test::new(v);
    t.click("Continue with ChatGPT");
    t.change(|v| v.account = Account::SigningIn);
    t.click("Cancel");
    assert_eq!(t.got(), [Action::SignIn, Action::CancelSignIn]);
    t.change(|v| {
        v.account = Account::SignedIn {
            email: "ana@example.com".into(),
            plan_enabled: true,
        };
    });
    assert!(t.has("You're using your ChatGPT plan"));
    t.click("Got it");
    assert!(t.has("Try saying:"));
}

#[test]
fn it_gets_small_when_a_task_starts_and_opens_again_on_a_click() {
    let mut t = Test::new(ready_view());
    t.change(|v| v.running = true);
    assert_eq!(t.app().window.size(), window::Size::Small);
    let orb = t.h.get_by_label_contains("Click to open");
    orb.click();
    t.steps();
    // the task goes on, and the window stays large
    assert_eq!(t.app().window.size(), window::Size::Large);
    t.steps();
    assert_eq!(t.app().window.size(), window::Size::Large);
    assert_eq!(t.got(), []);
}

#[test]
fn escape_makes_it_small_but_first_closes_what_is_open() {
    let mut t = Test::new(ready_view());
    t.click("Options");
    t.h.key_press(Key::Escape);
    t.steps();
    assert_eq!(t.app().page, Page::Main);
    assert_eq!(t.app().window.size(), window::Size::Large);
    t.h.key_press(Key::Escape);
    t.steps();
    assert_eq!(t.app().window.size(), window::Size::Small);
}

#[test]
fn escape_does_not_leave_the_setup() {
    let mut t = Test::new(first_view());
    t.h.key_press(Key::Escape);
    t.steps();
    assert_eq!(t.app().window.size(), window::Size::Large);
    assert_eq!(t.got(), []);
}

#[test]
fn the_small_menu_works() {
    let mut t = Test::sized(ready_view(), vec2(360.0, 260.0));
    t.app().window.go(window::Size::Small);
    t.steps();
    for (item, want) in [
        ("Mute microphone", Action::Mute(true)),
        ("Stop", Action::Stop),
    ] {
        let orb = t.h.get_by_label_contains("Click to open");
        orb.click_button(PointerButton::Secondary);
        t.steps();
        t.click(item);
        assert_eq!(t.got(), [want]);
        assert!(!t.has("Quit"));
    }
}

#[test]
fn a_question_can_be_answered_small_and_large() {
    let ask = |v: &mut View| {
        v.mode = Mode::Asking;
        v.question = Some(Question {
            text: "Shall I send it?".into(),
            yes: "Yes, send it".into(),
        });
    };
    let mut v = ready_view();
    ask(&mut v);
    let mut t = Test::new(v.clone());
    assert!(t.has("Shall I send it?"));
    t.click("Yes, send it");
    assert_eq!(t.got(), [Action::Answer(true)]);
    let mut t = Test::sized(v, vec2(440.0, 340.0));
    t.app().window.go(window::Size::Small);
    t.steps();
    assert!(t.has("Shall I send it?"));
    t.click("No");
    assert_eq!(t.got(), [Action::Answer(false)]);
}

/// Everything on the screen that a screen reader would say, except empty names.
fn all_names(t: &Test) -> Vec<String> {
    let nodes = t.h.root().children_recursive();
    nodes
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| !l.trim().is_empty())
        .collect()
}

#[test]
fn the_main_screen_is_only_the_hologram_and_one_button() {
    let mut t = Test::new(ready_view());
    for (mode, word) in [
        (Mode::Idle, "Ready"),
        (Mode::Listening, "Listening"),
        (Mode::Thinking, "Thinking"),
        (Mode::Working, "Working"),
        (Mode::Speaking, "Speaking"),
        (Mode::Muted, "Microphone off"),
    ] {
        t.change(|v| v.mode = mode);
        let names = all_names(&t);
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[0].starts_with("Hologram: ") && names[0].contains(word));
        assert_eq!(names[1], "Options");
    }
    t.h.get_by_label_contains("Hologram: ").click();
    t.steps();
    assert_eq!(t.app().window.size(), window::Size::Small);
}

#[test]
fn a_letter_opens_the_text_field_and_enter_sends() {
    let mut t = Test::new(ready_view());
    t.h.event(egui::Event::Text("o".into()));
    t.steps();
    t.h.get_by_label("Type instead")
        .type_text("pen the calculator ");
    t.steps();
    t.h.key_press(Key::Enter);
    t.steps();
    assert_eq!(t.got(), [Action::Ask("open the calculator".into())]);
    assert!(!t.has("Type instead"));

    // Escape closes the field, and only the next one makes the window small.
    t.h.event(egui::Event::Text("x".into()));
    t.steps();
    assert!(t.has("Type instead"));
    t.h.key_press(Key::Escape);
    t.steps();
    assert!(!t.has("Type instead"));
    assert_eq!(t.app().window.size(), window::Size::Large);
    t.h.key_press(Key::Escape);
    t.steps();
    assert_eq!(t.app().window.size(), window::Size::Small);
    assert_eq!(t.got(), []);
}

#[test]
fn the_options_have_everything_that_left_the_main_screen() {
    let mut t = Test::new(ready_view());
    t.click("Options");
    for want in ["Reel edits", "ChatGPT connected", "Good evening, Ana."] {
        assert!(t.has(want), "{want}");
    }
    t.click("Mute microphone");
    t.change(|v| v.muted = true);
    t.click("Unmute microphone");
    t.click("Stop");
    assert_eq!(
        t.got(),
        [Action::Mute(true), Action::Mute(false), Action::Stop]
    );
    t.click("ChatGPT and updates");
    t.change(|v| v.pace = "Heard in 0.4 s".into());
    assert!(t.has("Heard in 0.4 s"));
    t.click("Type instead");
    assert_eq!(t.app().page, Page::Main);
    assert!(t.h.get_by_label("Type instead").is_focused());
    t.click("Options");
    t.click("Make small");
    assert_eq!(t.app().window.size(), window::Size::Small);
    assert_eq!(t.got(), []);
}

#[test]
fn what_is_missing_is_said_with_one_button() {
    let mut t = Test::new(ready_view());
    t.change(|v| v.microphone = Permission::Missing);
    t.click("Fix it");
    assert!(t.has("Allow Microphone"));
    t.click("Back");
    t.change(|v| v.account = Account::SignedOut);
    assert!(!t.has("Fix it"));
    t.click("Connect");
    assert!(t.has("Continue with ChatGPT"));
}

#[test]
fn the_update_card_works_large_and_small() {
    let newer = |v: &mut View| {
        v.update = Some("9.9.0".into());
        v.update_due = true;
    };
    for small in [false, true] {
        let mut t = Test::new(ready_view());
        if small {
            t.app().window.go(window::Size::Small);
        }
        t.change(newer);
        assert!(t.has("Version 9.9.0 is ready"));
        // The keyboard stays where it was.
        assert!(!t.h.root().children_recursive().any(|n| n.is_focused()));
        t.click("Later");
        t.click("Update now");
        assert_eq!(t.got(), [Action::LaterUpdate, Action::InstallUpdate]);
        t.change(|v| v.updating = Updating::Downloading(0.5));
        assert!(t.has("Getting version 9.9.0") && !t.has("Later"));
        t.change(|v| v.updating = Updating::Failed("No connection.".into()));
        assert!(t.has("No connection."));
        t.click("Try again");
        assert_eq!(t.got(), [Action::InstallUpdate]);
        // A question comes first.
        t.change(|v| {
            v.question = Some(Question {
                text: "Shall I send it?".into(),
                yes: "Yes, send it".into(),
            });
        });
        assert!(t.has("Shall I send it?") && !t.has("Later") && !t.has("Try again"));
    }
}

#[test]
fn the_small_update_card_waits_for_the_task() {
    let mut t = Test::new(ready_view());
    t.change(|v| {
        v.running = true;
        v.update = Some("9.9.0".into());
        v.update_due = true;
    });
    assert_eq!(t.app().window.size(), window::Size::Small);
    assert!(!t.has("Update now"));
    t.change(|v| v.running = false);
    assert!(t.has("Update now"));
}

#[test]
fn the_usage_limit_has_one_way_on() {
    let mut v = ready_view();
    v.problem = Some("You reached the limit of your plan.".into());
    v.usage_limit = true;
    let mut t = Test::new(v);
    t.h.get_all_by_label("Manage usage").next().unwrap().click();
    t.steps();
    assert_eq!(t.got()[0], Action::OpenUrl(USAGE_URL.into()));
}

#[test]
fn deleting_everything_needs_a_second_yes() {
    let mut t = Test::new(ready_view());
    t.click("Options");
    t.click("About and legal");
    t.h.get_by_label("Delete my data").scroll_to_me();
    t.steps();
    t.click("Delete my data");
    assert_eq!(t.got(), []);
    t.click("Keep my data");
    assert_eq!(t.got(), []);
    t.click("Delete my data");
    t.click("Delete everything");
    assert_eq!(t.got(), [Action::DeleteMyData]);
}

#[test]
fn a_connection_needs_a_name_and_an_https_address() {
    let mut t = Test::new(ready_view());
    t.click("Options");
    t.click("Connections");
    for (name, url, ok) in [
        ("", "https://mcp.example.com", false),
        ("Calendar", "http://mcp.example.com", false),
        ("Calendar", "https://mcp.example.com/x", true),
    ] {
        t.app().edit.set_new(name, url);
        t.h.get_by_label("Add").scroll_to_me();
        t.steps();
        t.click("Add");
        let got = t.got();
        assert_eq!(got.len(), ok as usize, "{name} {url}");
        if ok {
            assert_eq!(
                got[0],
                Action::AddConnection {
                    name: name.into(),
                    url: url.into()
                }
            );
        }
    }
}

#[test]
fn settings_are_saved_when_they_change() {
    let mut t = Test::new(ready_view());
    t.click("Options");
    t.click("Names and voice");
    t.click("English");
    assert!(matches!(&t.got()[..], [Action::Save(s)] if s.language == "en"));
    t.click("Control and safety");
    t.click("Remove GCash");
    assert!(matches!(&t.got()[..], [Action::Save(s)] if !s.blocked.iter().any(|b| b == "GCash")));
}

#[test]
fn every_control_has_a_name() {
    let mut views = vec![
        (ready_view(), ""),
        (first_view(), ""),
        (first_view(), "terms"),
    ];
    for s in [
        "now",
        "type",
        "s0",
        "s1",
        "s2",
        "s3",
        "s4",
        "s5",
        "s6",
        "s7",
        "menu",
        "doc-terms",
        "notice",
    ] {
        views.push((ready_view(), s));
    }
    for (v, stage) in views {
        let mut t = Test::new(v);
        t.app().stage(stage);
        t.steps();
        use egui::accesskit::Role::*;
        let bad =
            t.h.root()
                .children_recursive()
                .filter(|n| {
                    let n = n.accesskit_node();
                    matches!(
                        n.role(),
                        Button | Link | TextInput | CheckBox | Slider | ComboBox | Tab | MenuItem
                    ) && n.label().is_none_or(|l| l.trim().is_empty())
                })
                .map(|n| format!("{:?}", n.accesskit_node().role()))
                .collect::<Vec<_>>();
        assert!(bad.is_empty(), "{stage}: {bad:?}");
    }
}

#[test]
fn the_keyboard_reaches_the_controls() {
    let mut t = Test::new(ready_view());
    let reach = |t: &mut Test, times| {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..times {
            t.h.key_press(Key::Tab);
            t.steps();
            if let Some(n) = t.h.root().children_recursive().find(|n| n.is_focused()) {
                seen.extend(n.accesskit_node().label());
            }
        }
        seen
    };
    let seen = reach(&mut t, 3);
    assert!(seen.contains("Options"), "{seen:?}");
    assert!(seen.iter().any(|s| s.starts_with("Hologram: ")), "{seen:?}");
    assert_eq!(seen.len(), 2, "{seen:?}");
    t.click("Options");
    let seen = reach(&mut t, 18);
    for want in [
        "Back",
        "Mute microphone",
        "Stop",
        "Make small",
        "Type instead",
        "Quit",
        "Right now",
        "About and legal",
    ] {
        assert!(seen.contains(want), "{want} not in {seen:?}");
    }
}
