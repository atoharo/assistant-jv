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
    assert!(t.has("Or type here"));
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
    t.click("Settings");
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
    t.click("Yes, send it");
    assert_eq!(t.got(), [Action::Answer(true)]);
    let mut t = Test::sized(v, vec2(440.0, 340.0));
    t.app().window.go(window::Size::Small);
    t.steps();
    assert!(t.has("Shall I send it?"));
    t.click("No");
    assert_eq!(t.got(), [Action::Answer(false)]);
}

#[test]
fn typing_and_examples_ask() {
    let mut t = Test::new(ready_view());
    t.h.get_by_label("Or type here").focus();
    t.steps();
    t.h.get_by_label("Or type here")
        .type_text("  open the calculator ");
    t.steps();
    t.h.key_press(Key::Enter);
    t.steps();
    t.click("What's our plan for today?");
    assert_eq!(
        t.got(),
        [
            Action::Ask("open the calculator".into()),
            Action::Ask("What's our plan for today?".into())
        ]
    );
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
    t.click("Settings");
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
    t.click("Settings");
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
    t.click("Settings");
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
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..14 {
        t.h.key_press(Key::Tab);
        t.steps();
        if let Some(n) = t.h.root().children_recursive().find(|n| n.is_focused()) {
            seen.extend(n.accesskit_node().label());
        }
    }
    for want in [
        "Settings",
        "Stop",
        "Make small",
        "Or type here",
        "Manage usage",
    ] {
        assert!(seen.contains(want), "{want} not in {seen:?}");
    }
}
