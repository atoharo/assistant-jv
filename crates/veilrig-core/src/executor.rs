//! Turns [`Action`]s into platform calls, applying safety policy, pacing and redaction.

use crate::a11y::{A11yNode, node_at, usable_nodes};
use crate::action::{Action, ActionOutcome, MouseButton, WindowOp};
use crate::config::{InputMode, SpeedProfile};
use crate::error::{Error, Result};
use crate::frame::Frame;
use crate::geometry::{Point, Rect};
use crate::overlay::{Overlay, OverlayItem, hits_protected};
use crate::platform::{ControlInfo, Platform, ScreenWindow, WindowInfo};
use crate::safety::{
    AppKind, ConfirmKind, ConfirmRequest, KeyMeaning, SafetyPolicy, TypingScene, Verdict, app_kind,
    app_name, control_of, key_meaning, looks_like_secret,
};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Decides what to do when the policy asks for confirmation.
pub trait Confirmer: Send + Sync {
    fn confirm(&self, action: &Action, reason: &str) -> bool;

    /// Like [`confirm`](Confirmer::confirm), but a confirmer that waits for a person should give
    /// up (answer no) as soon as `stop` is set, so stopping a session never leaves it stuck on a
    /// question. The default ignores the flag.
    fn confirm_until(&self, action: &Action, reason: &str, _stop: &AtomicBool) -> bool {
        self.confirm(action, reason)
    }

    /// Like [`confirm_until`](Confirmer::confirm_until), with the question in parts: what kind it
    /// is, the control, the program and the whole text. The default asks with the plain sentence
    /// and, below it, the text.
    fn confirm_request(
        &self,
        action: &Action,
        request: &ConfirmRequest,
        stop: &AtomicBool,
    ) -> bool {
        self.confirm_until(action, &request.full(), stop)
    }
}

/// Refuses everything that needs confirmation (safe default for headless use).
pub struct DenyUnconfirmed;
impl Confirmer for DenyUnconfirmed {
    fn confirm(&self, _a: &Action, _r: &str) -> bool {
        false
    }
}

/// Approves everything (explicit opt-out; used by `--yes`).
pub struct AutoConfirm;
impl Confirmer for AutoConfirm {
    fn confirm(&self, _a: &Action, _r: &str) -> bool {
        true
    }
}

pub struct Executor {
    platform: Arc<dyn Platform>,
    overlay: Arc<dyn Overlay>,
    policy: SafetyPolicy,
    confirmer: Arc<dyn Confirmer>,
    speed: SpeedProfile,
    mode: InputMode,
    mouse_speed: f32,
    restore_pointer: bool,
    background_click: bool,
    stop: Arc<AtomicBool>,
    click_times: Mutex<VecDeque<Instant>>,
    /// The controls last listed for the model; `press_control n` refers to this list.
    controls: Mutex<Vec<A11yNode>>,
}

/// A drag shorter than this is a click for the program that gets it.
const CLICK_SLOP: i32 = 8;
/// After a yes: how long the program that was in front may take to come back to the front.
const RETURN_TO_FRONT: Duration = Duration::from_millis(1200);

/// The screen as the checks of one action see it.
struct Scene {
    windows: Vec<ScreenWindow>,
    active: Option<WindowInfo>,
}

impl Scene {
    fn own_is_active(&self) -> bool {
        self.windows
            .iter()
            .any(|w| w.own && (w.window.active || Some(w.window.id) == self.active_id()))
    }

    fn active_id(&self) -> Option<u64> {
        self.active.as_ref().map(|w| w.id)
    }

    /// The windows that can get a click at `p`, front to back: every floating one, down to and
    /// including the first ordinary one.
    fn at(&self, p: Point) -> Vec<&ScreenWindow> {
        let mut out = vec![];
        for w in self.windows.iter().filter(|w| w.window.rect.contains(p)) {
            out.push(w);
            if w.solid {
                break;
            }
        }
        out
    }

    /// The ordinary window at `p`.
    fn window_at(&self, p: Point) -> Option<&WindowInfo> {
        self.at(p).into_iter().find(|w| w.solid).map(|w| &w.window)
    }
}

/// What a click is aimed at.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// Nothing is known to be there.
    Nothing,
    Control(ControlInfo),
    Unreadable,
}

/// The points an action touches with the pointer.
fn points_of(action: &Action) -> Vec<Point> {
    match action {
        Action::Click { x, y, .. } | Action::MouseMove { x, y } | Action::Scroll { x, y, .. } => {
            vec![Point::new(*x, *y)]
        }
        Action::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
        } => vec![Point::new(*from_x, *from_y), Point::new(*to_x, *to_y)],
        _ => vec![],
    }
}

/// Whether the action goes to whatever has the keyboard.
fn uses_keyboard(action: &Action) -> bool {
    matches!(
        action,
        Action::Type { .. } | Action::Key { .. } | Action::SetText { .. }
    )
}

/// Said without the title, which is private too.
const PRIVATE_WINDOW: &str =
    "that window is blocked: the user keeps it private. Do not try to reach it another way";

/// Pause between the move events of a drag.
const DRAG_STEP_MS: u64 = 8;

/// Points a drag passes through, ending exactly on `to`: about one every 10 px, 6 to 80 steps.
fn drag_points(from: Point, to: Point) -> Vec<Point> {
    let dist = (((to.x - from.x) as f64).hypot((to.y - from.y) as f64)).max(0.0);
    let steps = ((dist / 10.0).ceil() as usize).clamp(6, 80);
    (1..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            Point::new(
                (from.x as f64 + (to.x - from.x) as f64 * t).round() as i32,
                (from.y as f64 + (to.y - from.y) as f64 * t).round() as i32,
            )
        })
        .collect()
}

impl Executor {
    pub fn new(
        platform: Arc<dyn Platform>,
        overlay: Arc<dyn Overlay>,
        policy: SafetyPolicy,
    ) -> Self {
        Self {
            platform,
            overlay,
            policy,
            confirmer: Arc::new(DenyUnconfirmed),
            speed: SpeedProfile::Default,
            mode: InputMode::Drive,
            mouse_speed: 1.0,
            restore_pointer: false,
            background_click: false,
            stop: Arc::new(AtomicBool::new(false)),
            click_times: Mutex::new(VecDeque::new()),
            controls: Mutex::new(vec![]),
        }
    }

    pub fn with_speed(mut self, speed: SpeedProfile, mouse_speed: f32) -> Self {
        self.speed = speed;
        self.mouse_speed = mouse_speed;
        self
    }

    /// Return the real pointer to where it was after clicks and scrolls.
    pub fn with_restore_pointer(mut self, on: bool) -> Self {
        self.restore_pointer = on;
        self
    }

    /// Try to click without touching the person's pointer (see `Platform::background_click`).
    pub fn with_background_click(mut self, on: bool) -> Self {
        self.background_click = on;
        self
    }

    /// The pointer position to go back to after an action (`None` when restoring is off).
    fn pointer_to_restore(&self) -> Option<Point> {
        if self.restore_pointer {
            self.platform.cursor_position().ok()
        } else {
            None
        }
    }

    fn restore(&self, p: Option<Point>) {
        if let Some(p) = p {
            let _ = self.platform.mouse_move(p);
        }
    }

    /// How much this executor may do (see [`InputMode`]).
    pub fn with_mode(mut self, mode: InputMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn mode(&self) -> InputMode {
        self.mode
    }

    pub fn with_confirmer(mut self, c: Arc<dyn Confirmer>) -> Self {
        self.confirmer = c;
        self
    }

    pub fn with_stop_flag(mut self, stop: Arc<AtomicBool>) -> Self {
        self.stop = stop;
        self
    }

    pub fn platform(&self) -> &Arc<dyn Platform> {
        &self.platform
    }

    pub fn overlay(&self) -> &Arc<dyn Overlay> {
        &self.overlay
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn policy(&self) -> &SafetyPolicy {
        &self.policy
    }

    pub fn speed(&self) -> SpeedProfile {
        self.speed
    }

    fn check_stop(&self) -> Result<()> {
        if self.stop.load(Ordering::SeqCst) {
            Err(Error::Stopped)
        } else {
            Ok(())
        }
    }

    /// Sleep in small slices so a stop request is honoured quickly.
    fn sleep(&self, d: Duration) -> Result<()> {
        let end = Instant::now() + d;
        loop {
            self.check_stop()?;
            let now = Instant::now();
            if now >= end {
                return Ok(());
            }
            std::thread::sleep((end - now).min(Duration::from_millis(20)));
        }
    }

    /// Effective minimum interval between clicks.
    fn click_interval(&self) -> Duration {
        let cap = self
            .policy
            .config()
            .max_clicks_per_minute
            .map_or(self.speed.max_clicks_per_minute(), |c| {
                c.min(self.speed.max_clicks_per_minute())
            })
            .max(1);
        Duration::from_micros(60_000_000 / cap as u64)
    }

    fn pace_click(&self) -> Result<()> {
        let interval = self.click_interval();
        let wait = {
            let mut t = self.click_times.lock().unwrap();
            let now = Instant::now();
            while t.len() > 64 {
                t.pop_front();
            }
            let next_ok = t.back().map_or(now, |last| *last + interval);
            let at = next_ok.max(now);
            t.push_back(at);
            at - now
        };
        if wait > Duration::ZERO {
            self.sleep(wait)?;
        }
        Ok(())
    }

    /// Every visible window, or an error that refuses the action: without the list nothing can be
    /// said about private windows.
    fn windows(&self) -> Result<Vec<ScreenWindow>> {
        self.platform.screen_windows().map_err(|e| {
            Error::Denied(format!(
                "the list of open windows could not be read, so private windows cannot be protected: {e}"
            ))
        })
    }

    /// The areas of the blocked windows now.
    fn blocked_rects(&self) -> Result<Vec<Rect>> {
        if !self.policy.blocks_windows() {
            return Ok(vec![]);
        }
        Ok(self
            .windows()?
            .into_iter()
            .filter(|w| self.policy.is_blocked_window(&w.window))
            .map(|w| w.window.rect)
            .collect())
    }

    /// Capture the screen with blackout regions and blocked windows redacted. No picture at all
    /// when the windows cannot be listed. They are listed before and after, because one may open
    /// or move while the picture is taken.
    pub fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        let mut hidden: Vec<Rect> = self.policy.config().blackout_regions.clone();
        hidden.extend(self.blocked_rects()?);
        self.overlay.before_capture();
        let mut frame = self.platform.capture(region)?;
        hidden.extend(self.blocked_rects()?);
        let origin = region.map_or((0, 0), |r| (r.x.max(0), r.y.max(0)));
        if !hidden.is_empty() {
            frame.redact(&hidden, origin);
        }
        Ok(frame)
    }

    /// Read the focused app's controls and remember them as the current numbered list.
    pub fn a11y_refresh(&self, limit: usize) -> Result<Vec<A11yNode>> {
        let nodes = self.a11y_read(limit)?;
        self.keep_controls(&nodes);
        Ok(nodes)
    }

    /// Make `nodes` the current numbered list: call it when the model is shown them.
    pub fn keep_controls(&self, nodes: &[A11yNode]) {
        *self.controls.lock().unwrap() = nodes.to_vec();
    }

    /// Read the focused app's controls without changing the current numbered list.
    /// Nothing is read while a blocked window is active, and controls under blacked-out areas
    /// or blocked windows are left out. Returns an empty list if the platform has none.
    pub fn a11y_read(&self, limit: usize) -> Result<Vec<A11yNode>> {
        if !self.platform.a11y_available() {
            return Ok(vec![]);
        }
        let hidden_windows = self.scene().and_then(|scene| {
            self.deny_if_blocked_active(&scene)?;
            self.blocked_rects()
        });
        let Ok(hidden_windows) = hidden_windows else {
            return Ok(vec![]);
        };
        let raw = self
            .platform
            .a11y_snapshot(limit.saturating_mul(2).max(limit))?;
        let mut hidden: Vec<Rect> = self.policy.config().blackout_regions.clone();
        hidden.extend(hidden_windows);
        Ok(usable_nodes(raw, &hidden, limit))
    }

    /// The control with 1-based number `n` in the latest list.
    fn control(&self, n: usize) -> Result<A11yNode> {
        let list = self.controls.lock().unwrap();
        n.checked_sub(1)
            .and_then(|i| list.get(i))
            .cloned()
            .ok_or_else(|| {
                Error::InvalidAction(format!(
                    "there is no control #{n} in the latest list ({} controls); use the numbers from the newest list",
                    list.len()
                ))
            })
    }

    /// What is at `p`. With `fresh`, a backend that works with lists reads a new one instead of
    /// trusting the one the model was shown.
    fn target_at(&self, p: Point, fresh: bool) -> Target {
        if self.platform.reads_controls() {
            return match self.platform.control_at(p) {
                Ok(Some(c)) => Target::Control(c),
                Ok(None) => Target::Nothing,
                Err(e) => {
                    tracing::debug!("the control under the click could not be read: {e}");
                    Target::Unreadable
                }
            };
        }
        let known = |list: &[A11yNode]| {
            node_at(list, p).map_or(Target::Nothing, |n| Target::Control(control_of(n)))
        };
        if fresh && self.platform.a11y_available() {
            return match self.platform.a11y_snapshot(400) {
                Ok(raw) => known(&usable_nodes(raw, &[], 400)),
                Err(_) => Target::Unreadable,
            };
        }
        known(&self.controls.lock().unwrap())
    }

    /// The places whose control decides whether a pointer action is asked about, and whether
    /// landing there is a click (a drag only lets go there).
    fn aims(action: &Action) -> Vec<(Point, bool)> {
        match action {
            // The right button only opens a menu.
            Action::Click { x, y, button, .. } if *button != MouseButton::Right => {
                vec![(Point::new(*x, *y), true)]
            }
            Action::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => {
                let click =
                    (from_x - to_x).abs() <= CLICK_SLOP && (from_y - to_y).abs() <= CLICK_SLOP;
                vec![(Point::new(*to_x, *to_y), click)]
            }
            _ => vec![],
        }
    }

    fn typing_scene(&self, scene: &Scene) -> TypingScene {
        let (focus, focus_failed) = if self.platform.reads_controls() {
            match self.platform.focused_control() {
                Ok(f) => (f, false),
                Err(_) => (None, true),
            }
        } else {
            (None, false)
        };
        TypingScene {
            window: scene.active.clone(),
            focus,
            focus_failed,
        }
    }

    /// The checks that depend on what is on the screen now. Also returns what the pointer is
    /// aimed at, to compare after the person has answered.
    fn screen_verdict(&self, action: &Action, scene: &Scene) -> Result<(Verdict, Vec<Target>)> {
        let mut targets = vec![];
        let verdict = match action {
            Action::PressControl { n } => {
                let app = scene.active.as_ref().and_then(app_name);
                self.policy
                    .check_target(&control_of(&self.control(*n)?), app.as_deref(), "Press")
            }
            Action::Click { button, x, y, .. }
                if *button != MouseButton::Left
                    && self.policy.config().confirm_risky
                    && scene
                        .window_at(Point::new(*x, *y))
                        .is_some_and(|w| app_kind(w) == AppKind::Terminal) =>
            {
                // Many terminals paste on the right or the middle button.
                self.policy.check_key(
                    "ctrl+v",
                    &self.terminal_scene(scene, Point::new(*x, *y)),
                    || self.platform.clipboard_get().ok(),
                )
            }
            Action::Click { .. } | Action::Drag { .. } => {
                let mut worst = Verdict::Allow;
                for (p, click) in Self::aims(action) {
                    let app = scene.window_at(p).and_then(app_name);
                    let target = self.target_at(p, false);
                    let v = match &target {
                        Target::Nothing => Verdict::Allow,
                        Target::Unreadable if click => self.policy.check_unreadable(app.as_deref()),
                        // Dropping on a drawing or a map: only a readable name counts.
                        Target::Unreadable => Verdict::Allow,
                        Target::Control(c) if !click && c.name.trim().is_empty() => Verdict::Allow,
                        Target::Control(c) if !click => {
                            self.policy.check_target(c, app.as_deref(), "Drop it on")
                        }
                        // Opening the Trash from the Dock deletes nothing.
                        Target::Control(c) if c.role == "dock item" => Verdict::Allow,
                        Target::Control(c) => self.policy.check_target(c, app.as_deref(), "Press"),
                    };
                    targets.push(target);
                    if v != Verdict::Allow {
                        worst = v;
                    }
                }
                worst
            }
            Action::Type { text } => self
                .policy
                .check_text(text, None, &self.typing_scene(scene)),
            Action::SetText { n, text } => {
                let into = control_of(&self.control(*n)?);
                self.policy
                    .check_text(text, Some(&into), &self.typing_scene(scene))
            }
            Action::Key { keys } => {
                // Reading the focus costs a little; plain shortcuts do not need it.
                let typing = match key_meaning(keys) {
                    KeyMeaning::Other | KeyMeaning::Close => TypingScene {
                        window: scene.active.clone(),
                        ..Default::default()
                    },
                    _ => self.typing_scene(scene),
                };
                self.policy
                    .check_key(keys, &typing, || self.platform.clipboard_get().ok())
            }
            Action::Window {
                op: WindowOp::Close,
                ..
            } => self.policy.check_close(scene.active.as_ref()),
            _ => Verdict::Allow,
        };
        Ok((verdict, targets))
    }

    fn terminal_scene(&self, scene: &Scene, p: Point) -> TypingScene {
        TypingScene {
            window: scene.window_at(p).cloned(),
            ..Default::default()
        }
    }

    /// After a yes the world may have moved on: the same program must have the keyboard, and the
    /// same control must still be under the pointer. Answering may have brought our own window to
    /// the front; the program from before then gets the keyboard back.
    fn recheck(&self, action: &Action, before: &Scene, targets: &[Target]) -> Result<()> {
        let keyboard = uses_keyboard(action)
            || matches!(action, Action::Window { op, .. } if *op == WindowOp::Close);
        let gone = || {
            Error::InvalidAction(
                "the screen changed while the user was answering, so nothing was done. Look at a fresh screenshot first"
                    .into(),
            )
        };
        let end = Instant::now() + RETURN_TO_FRONT;
        let mut asked_back = false;
        let now = loop {
            let now = self.scene()?;
            let settled = if keyboard {
                now.active_id() == before.active_id() && !now.own_is_active()
            } else {
                !points_of(action)
                    .iter()
                    .any(|p| now.at(*p).iter().any(|w| w.own))
            };
            if settled {
                break now;
            }
            if Instant::now() >= end || (keyboard && !now.own_is_active() && now.active.is_some()) {
                return Err(gone());
            }
            if keyboard
                && !asked_back
                && let Some(id) = before.active_id()
            {
                asked_back = true;
                let _ = self.platform.focus_window(id);
            }
            self.sleep(Duration::from_millis(60))?;
        };
        self.guard(action, &now)?;
        let same = Self::aims(action)
            .into_iter()
            .zip(targets)
            .all(|((p, _), was)| {
                self.target_at(p, true) == *was
                    && now.window_at(p).map(|w| w.id) == before.window_at(p).map(|w| w.id)
            });
        if !same {
            return Err(gone());
        }
        if let Action::Type { .. } | Action::Key { .. } = action
            && self.typing_scene(&now).focus.is_some_and(|f| f.secure)
        {
            return Err(gone());
        }
        Ok(())
    }

    /// Point the AI cursor at `p` (best effort: overlay failures never affect the action).
    fn show_cursor(&self, p: Point) {
        let _ = self.overlay.draw(OverlayItem::Cursor { at: p });
    }

    /// Show that he is typing for as long as `press` takes, also when it fails.
    fn show_typing<T>(&self, press: impl FnOnce() -> Result<T>) -> Result<T> {
        let _ = self.overlay.draw(OverlayItem::Typing { on: true });
        let res = press();
        let _ = self.overlay.draw(OverlayItem::Typing { on: false });
        res
    }

    /// Move with the button held, through many small steps whatever the speed profile says.
    /// Canvas and drawing apps only draw from a stream of move events; one jump leaves no mark.
    fn drag_path(&self, from: Point, to: Point) -> Result<()> {
        let pts = drag_points(from, to);
        for (i, p) in pts.iter().enumerate() {
            self.check_stop()?;
            self.platform.mouse_move(*p)?;
            if i + 1 < pts.len() {
                std::thread::sleep(Duration::from_millis(DRAG_STEP_MS));
            }
        }
        // Let the app see the last position before the button goes up.
        self.sleep(Duration::from_millis(30))
    }

    fn move_smooth(&self, to: Point) -> Result<()> {
        let ms = if self.mouse_speed <= 0.0 {
            0
        } else {
            (self.speed.mouse_travel_ms() as f32 / self.mouse_speed) as u64
        };
        if ms < 8 {
            return self.platform.mouse_move(to);
        }
        let from = self.platform.cursor_position().unwrap_or(to);
        let steps = (ms / 8).clamp(2, 60);
        for i in 1..=steps {
            self.check_stop()?;
            let t = i as f64 / steps as f64;
            let e = t * t * (3.0 - 2.0 * t); // smoothstep
            let x = from.x as f64 + (to.x - from.x) as f64 * e;
            let y = from.y as f64 + (to.y - from.y) as f64 * e;
            self.platform
                .mouse_move(Point::new(x.round() as i32, y.round() as i32))?;
            if i < steps {
                std::thread::sleep(Duration::from_millis(ms / steps));
            }
        }
        Ok(())
    }

    fn press_chord(&self, chord: &str) -> Result<()> {
        let chord = chord.trim();
        // A trailing '+' means the literal plus key ("ctrl++" or just "+").
        let (mod_part, key) = if chord == "+" {
            ("", "plus")
        } else if let Some(head) = chord.strip_suffix("++") {
            (head, "plus")
        } else if let Some((head, last)) = chord.rsplit_once('+') {
            (head, last.trim())
        } else {
            ("", chord)
        };
        if key.is_empty() {
            return Err(Error::InvalidAction("empty key".into()));
        }
        let mods: Vec<&str> = mod_part
            .split('+')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .collect();
        let mut pressed = vec![];
        let res = (|| {
            for m in &mods {
                self.platform.key(m, true)?;
                pressed.push(*m);
            }
            self.platform.key(key, true)?;
            self.platform.key(key, false)
        })();
        for m in pressed.iter().rev() {
            let _ = self.platform.key(m, false);
        }
        res
    }

    /// The agent never clicks Veilrig's own Stop / Allow / Deny buttons: that would stop the
    /// run or answer a safety question on the user's behalf.
    fn deny_if_own_button(&self, action: &Action) -> Result<()> {
        let points = match action {
            Action::Click { x, y, .. } => vec![Point::new(*x, *y)],
            Action::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => vec![Point::new(*from_x, *from_y), Point::new(*to_x, *to_y)],
            _ => return Ok(()),
        };
        let rects = self.overlay.protected_rects();
        if points.iter().any(|p| hits_protected(&rects, *p, 6)) {
            return Err(Error::InvalidAction(
                "that spot is Veilrig's own control bar (Stop / Allow / Deny). Never click it; \
                 it is not part of the user's screen. Take a fresh screenshot and work on the app \
                 underneath instead"
                    .into(),
            ));
        }
        Ok(())
    }

    fn scene(&self) -> Result<Scene> {
        let windows = self.windows()?;
        let active = self.platform.active_window().map_err(|e| {
            Error::Denied(format!(
                "the active window could not be read, so nothing was done: {e}"
            ))
        })?;
        Ok(Scene { windows, active })
    }

    fn deny_if_blocked_active(&self, scene: &Scene) -> Result<()> {
        let blocked = scene
            .active
            .iter()
            .chain(scene.windows.iter().map(|w| &w.window).filter(|w| w.active))
            .any(|w| self.policy.is_blocked_window(w));
        if blocked {
            return Err(Error::Denied(PRIVATE_WINDOW.into()));
        }
        Ok(())
    }

    /// Refuses what would touch a blocked window or our own windows.
    fn guard(&self, action: &Action, scene: &Scene) -> Result<()> {
        self.deny_if_blocked_active(scene)?;
        for p in points_of(action) {
            for w in scene.at(p) {
                if self.policy.is_blocked_window(&w.window) {
                    return Err(Error::Denied(PRIVATE_WINDOW.into()));
                }
                if w.own {
                    return Err(Error::InvalidAction(
                        "the assistant's own window is over that spot, and it is never clicked. Use the keyboard, or scroll or move the app underneath"
                            .into(),
                    ));
                }
            }
        }
        let on_active = uses_keyboard(action)
            || matches!(action, Action::PressControl { .. })
            || matches!(action, Action::Window { op, .. }
                if !matches!(op, WindowOp::Focus | WindowOp::ShowDesktop));
        if on_active && scene.own_is_active() {
            return Err(Error::InvalidAction(
                "the assistant's own window has the keyboard, and it is never controlled. Bring the app you want to the front first with the window tool"
                    .into(),
            ));
        }
        match action {
            Action::FocusWindow { id }
                if scene
                    .windows
                    .iter()
                    .any(|w| w.window.id == *id && self.policy.is_blocked_window(&w.window)) =>
            {
                Err(Error::Denied(PRIVATE_WINDOW.into()))
            }
            _ => Ok(()),
        }
    }

    /// Guide and background modes refuse what they must not do. (Dry-run is handled separately:
    /// it checks everything, then stops short of the input.)
    fn mode_gate(&self, action: &Action) -> Result<()> {
        if !action.is_mutating() {
            return Ok(());
        }
        match self.mode {
            InputMode::Drive | InputMode::DryRun => Ok(()),
            InputMode::Guide => Err(Error::Denied(
                "guide mode: Veilrig explains and points, it never clicks, types or presses keys"
                    .into(),
            )),
            InputMode::Background => match action {
                Action::PressControl { .. } | Action::SetText { .. } | Action::OpenUrl { .. } => {
                    Ok(())
                }
                _ => Err(Error::Denied(
                    "background mode: only accessibility controls (press_control, set_text) may be used; pixel clicks and typed keys would move the pointer or type into whatever has focus"
                        .into(),
                )),
            },
        }
    }

    /// Show where the action would land and report it, without sending any input. Safety denials
    /// were already raised; a question that would have been asked is mentioned in the result.
    fn dry_run(&self, action: &Action, verdicts: &[Verdict]) -> Result<ActionOutcome> {
        let at = match action {
            Action::Click { x, y, .. }
            | Action::MouseMove { x, y }
            | Action::Scroll { x, y, .. } => Some(Point::new(*x, *y)),
            Action::Drag { from_x, from_y, .. } => Some(Point::new(*from_x, *from_y)),
            Action::PressControl { n } | Action::SetText { n, .. } => {
                Some(self.control(*n)?.center())
            }
            _ => None,
        };
        if let Some(p) = at {
            self.show_cursor(p);
            let _ = self.overlay.draw(OverlayItem::Highlight {
                at: p,
                color: crate::overlay::Color::ACCENT,
            });
        }
        let mut msg = format!("dry-run: would {}", action.describe());
        for v in verdicts {
            if let Verdict::Confirm(r) = v {
                msg.push_str(&format!(" (it would ask first: {})", r.reason));
            }
        }
        Ok(ActionOutcome::msg(msg))
    }

    /// Execute one action. Safety denials and platform failures are returned as `Err`;
    /// a model-recoverable problem should be turned into an error outcome by the caller.
    pub fn execute(&self, action: &Action) -> Result<ActionOutcome> {
        self.check_stop()?;
        if let Verdict::Deny(r) = self.policy.check(action) {
            return Err(Error::Denied(r));
        }
        self.mode_gate(action)?;
        let mut verdicts = vec![];
        let mut seen = None;
        if action.is_mutating() {
            self.deny_if_own_button(action)?;
            let scene = self.scene()?;
            self.guard(action, &scene)?;
            let (verdict, targets) = self.screen_verdict(action, &scene)?;
            verdicts.push(verdict);
            seen = Some((scene, targets));
        }
        // One question is enough: the one that knows the program comes first.
        if matches!(verdicts.first(), None | Some(Verdict::Allow)) {
            verdicts.push(self.policy.check(action));
        }
        if let Some(Verdict::Deny(r)) = verdicts.iter().find(|v| matches!(v, Verdict::Deny(_))) {
            return Err(Error::Denied(r.clone()));
        }
        if self.mode == InputMode::DryRun && action.is_mutating() {
            return self.dry_run(action, &verdicts);
        }
        for v in &verdicts {
            let Verdict::Confirm(r) = v else { continue };
            if !self.confirmer.confirm_request(action, r, &self.stop) {
                // Without the text: it may be the user's clipboard.
                return Err(Error::Denied(format!("not confirmed: {}", r.reason)));
            }
            self.check_stop()?;
            if let Some((scene, targets)) = &seen {
                self.recheck(action, scene, targets)?;
            }
            if let (Action::Key { .. } | Action::Click { .. }, Some(shown)) = (action, &r.text)
                && r.kind == ConfirmKind::Command
                && shown.chars().count() > 1
                && self.platform.clipboard_get().ok().as_ref() != Some(shown)
            {
                return Err(Error::InvalidAction(
                    "the clipboard changed while the user was answering, so nothing was pasted"
                        .into(),
                ));
            }
        }
        if action.is_click() {
            self.pace_click()?;
        }

        match action {
            Action::MouseMove { x, y } => {
                self.show_cursor(Point::new(*x, *y));
                self.move_smooth(Point::new(*x, *y))?;
                Ok(ActionOutcome::ok())
            }
            Action::Click {
                x,
                y,
                button,
                count,
            } => {
                let at = Point::new(*x, *y);
                self.show_cursor(at);
                if self.background_click
                    && matches!(
                        self.platform.background_click(at, *button, *count),
                        Ok(true)
                    )
                {
                    let _ = self.overlay.draw(OverlayItem::Click { at });
                    return Ok(ActionOutcome::ok());
                }
                let back = self.pointer_to_restore();
                self.move_smooth(at)?;
                let res: Result<()> = (0..(*count).clamp(1, 3)).try_for_each(|i| {
                    if i > 0 {
                        self.sleep(Duration::from_millis(40))?;
                    }
                    self.platform.mouse_button(*button, true)?;
                    self.platform.mouse_button(*button, false)?;
                    let _ = self.overlay.draw(OverlayItem::Click { at });
                    Ok(())
                });
                self.restore(back);
                res?;
                Ok(ActionOutcome::ok())
            }
            Action::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => {
                self.show_cursor(Point::new(*from_x, *from_y));
                self.move_smooth(Point::new(*from_x, *from_y))?;
                self.platform.mouse_button(MouseButton::Left, true)?;
                let res = self.sleep(Duration::from_millis(50)).and_then(|_| {
                    self.show_cursor(Point::new(*to_x, *to_y));
                    self.drag_path(Point::new(*from_x, *from_y), Point::new(*to_x, *to_y))
                });
                self.platform.mouse_button(MouseButton::Left, false)?;
                res?;
                Ok(ActionOutcome::ok())
            }
            Action::Scroll { x, y, dx, dy } => {
                let back = self.pointer_to_restore();
                self.show_cursor(Point::new(*x, *y));
                self.move_smooth(Point::new(*x, *y))?;
                let _ = self.overlay.draw(OverlayItem::Scroll {
                    at: Point::new(*x, *y),
                    dx: *dx,
                    dy: *dy,
                });
                let res = self.platform.scroll(*dx, *dy);
                self.restore(back);
                res?;
                Ok(ActionOutcome::ok())
            }
            Action::Type { text } => {
                self.show_typing(|| self.platform.type_text(text))?;
                Ok(ActionOutcome::ok())
            }
            Action::Key { keys } => {
                self.show_typing(|| self.press_chord(keys))?;
                Ok(ActionOutcome::ok())
            }
            Action::Wait { ms } => {
                self.sleep(Duration::from_millis((*ms).min(10_000)))?;
                Ok(ActionOutcome::ok())
            }
            Action::Screenshot { region } => {
                let frame = self.capture(*region)?;
                let img = frame.to_jpeg(80)?;
                Ok(
                    ActionOutcome::msg(format!("{}x{} screenshot", frame.width, frame.height))
                        .with_image(img),
                )
            }
            Action::CursorPosition => {
                let p = self.platform.cursor_position()?;
                Ok(ActionOutcome::ok().with_data(json!({"x": p.x, "y": p.y})))
            }
            Action::ListMonitors => {
                let m = self.platform.monitors()?;
                Ok(ActionOutcome::ok().with_data(serde_json::to_value(m)?))
            }
            Action::FocusMonitor { index } => Ok(ActionOutcome::msg(format!(
                "monitor {index} selected (takes effect for screenshots in an agent session or MCP server)"
            ))),
            Action::ListWindows => {
                let mut w = self.platform.list_windows()?;
                for w in w.iter_mut().filter(|w| self.policy.is_blocked_window(w)) {
                    w.title = "(private window)".into();
                    w.class = "private".into();
                }
                Ok(ActionOutcome::ok().with_data(serde_json::to_value(w)?))
            }
            Action::FocusWindow { id } => {
                self.platform.focus_window(*id)?;
                Ok(ActionOutcome::ok())
            }
            Action::ClipboardGet => {
                let t = self.platform.clipboard_get()?;
                if looks_like_secret(&t) {
                    return Err(Error::Denied(
                        "what is on the clipboard looks like a password, a key or a card number, so it was not read. Tell the user, and do not try another way"
                            .into(),
                    ));
                }
                Ok(ActionOutcome::ok().with_data(json!({"text": t})))
            }
            Action::ClipboardSet { text } => {
                self.platform.clipboard_set(text)?;
                Ok(ActionOutcome::ok())
            }
            Action::OpenUrl { url } => {
                self.platform.open_url(url)?;
                Ok(ActionOutcome::ok())
            }
            Action::PressControl { n } => {
                let node = self.control(*n)?;
                self.show_cursor(node.center());
                self.platform.a11y_press(&node)?;
                let _ = self.overlay.draw(OverlayItem::Click { at: node.center() });
                Ok(ActionOutcome::msg(format!("pressed {}", node.label())))
            }
            Action::SetText { n, text } => {
                let node = self.control(*n)?;
                if !node.editable {
                    return Err(Error::InvalidAction(format!(
                        "control #{n} ({}) is not an editable field",
                        node.label()
                    )));
                }
                self.show_cursor(node.center());
                self.show_typing(|| self.platform.a11y_set_text(&node, text))?;
                Ok(ActionOutcome::msg(format!(
                    "set the text of {}",
                    node.label()
                )))
            }
            Action::Point { x, y, label } => {
                let at = Point::new(*x, *y);
                self.show_cursor(at);
                let _ = self.overlay.draw(OverlayItem::Highlight {
                    at,
                    color: crate::overlay::Color::ACCENT,
                });
                if let Some(l) = label.as_deref().filter(|l| !l.trim().is_empty()) {
                    let _ = self.overlay.draw(OverlayItem::Text {
                        at: Point::new(x.saturating_add(18), y.saturating_add(18)),
                        text: l.chars().take(60).collect(),
                        color: crate::overlay::Color::ACCENT,
                    });
                }
                Ok(ActionOutcome::ok())
            }
            Action::Launch { name } => {
                self.platform.launch_app(name)?;
                Ok(ActionOutcome::ok())
            }
            Action::Workspace { to } => {
                let d = self.platform.desktops()?;
                let target = crate::desktop::resolve_workspace(to, d)?;
                self.platform.switch_desktop(target)?;
                Ok(ActionOutcome::msg(format!(
                    "now on workspace {} of {}",
                    target + 1,
                    d.count
                )))
            }
            Action::Window {
                op: WindowOp::Focus,
                title,
            } => {
                let query = title.as_deref().unwrap_or("");
                let windows = self.platform.list_windows()?;
                let w = crate::desktop::find_window(&windows, query).ok_or_else(|| {
                    Error::InvalidAction(format!("no open window matches \"{query}\""))
                })?;
                if self.policy.is_blocked_window(w) {
                    return Err(Error::Denied(PRIVATE_WINDOW.into()));
                }
                self.platform.focus_window(w.id)?;
                Ok(ActionOutcome::msg(format!(
                    "brought “{}” to the front",
                    w.title
                )))
            }
            Action::Window { op, .. } => {
                self.platform.window_op(*op)?;
                Ok(ActionOutcome::msg(action.describe()))
            }
            Action::Annotate { item } => {
                let id = self.overlay.draw(item.clone())?;
                Ok(ActionOutcome::ok().with_data(json!({"id": id})))
            }
            Action::ExtraTool { .. } => Err(Error::InvalidAction(
                "tools of a connection can only be used by the assistant itself".into(),
            )),
            Action::ClearOverlay => {
                self.overlay.clear()?;
                Ok(ActionOutcome::ok())
            }
            Action::Done { summary } => Ok(ActionOutcome::msg(summary.clone())),
        }
    }

    /// Settle pause after an action, per speed profile.
    pub fn settle(&self) -> Result<()> {
        self.sleep(Duration::from_millis(self.speed.settle_ms()))
    }

    /// Wait for the screen to stop changing after an action: the speed profile's pause first,
    /// then small captures every ~60 ms until two in a row match, but never longer than
    /// `max_ms` in total. Returns `true` if the screen settled, `false` if it kept moving
    /// (video, animation) and the cap was hit. `max_ms == 0` is just [`Executor::settle`].
    pub fn settle_adaptive(&self, max_ms: u64) -> Result<bool> {
        self.settle_in(None, max_ms)
    }

    /// The same for one part of the desktop: a video on another monitor is not waited for, and
    /// less has to be captured.
    pub fn settle_in(&self, view: Option<Rect>, max_ms: u64) -> Result<bool> {
        const POLL: Duration = Duration::from_millis(60);
        const SAME: f32 = 0.002;
        let start = Instant::now();
        self.settle()?;
        if max_ms == 0 {
            return Ok(true);
        }
        let deadline = start + Duration::from_millis(max_ms);
        let thumb = |this: &Self| -> Option<Frame> {
            this.platform.capture(view).ok().map(|f| f.downscale(256))
        };
        let Some(mut prev) = thumb(self) else {
            return Ok(true); // can't look: the fixed pause has to do
        };
        // The fastest tier accepts one matching pair; others want two in a row.
        let need = if self.speed == SpeedProfile::Fastest {
            1
        } else {
            2
        };
        let mut calm = 0;
        while Instant::now() < deadline {
            self.sleep(POLL.min(deadline.saturating_duration_since(Instant::now())))?;
            let Some(cur) = thumb(self) else {
                return Ok(true);
            };
            if prev.diff_ratio(&cur) < SAME {
                calm += 1;
                if calm >= need {
                    return Ok(true);
                }
            } else {
                calm = 0;
            }
            prev = cur;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    #[test]
    fn drag_passes_through_many_points_and_ends_on_target() {
        let pts = drag_points(Point::new(100, 100), Point::new(400, 100));
        assert_eq!(pts.len(), 30);
        assert_eq!(*pts.last().unwrap(), Point::new(400, 100));
        assert!(pts.windows(2).all(|w| w[1].x > w[0].x));
    }

    #[test]
    fn tiny_and_huge_drags_are_bounded() {
        assert_eq!(drag_points(Point::new(5, 5), Point::new(5, 5)).len(), 6);
        assert_eq!(drag_points(Point::new(0, 0), Point::new(5000, 0)).len(), 80);
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;
    use crate::config::SafetyConfig;
    use crate::geometry::ScreenInfo;
    use crate::mock::{Call, MockPlatform};
    use crate::overlay::NullOverlay;

    /// A platform that reads controls, with everything the checks look at under test control.
    struct Fake {
        inner: MockPlatform,
        /// `Err` = the lookup fails. The last entry stays; earlier ones are used up in turn.
        at: Mutex<Vec<std::result::Result<Option<ControlInfo>, String>>>,
        focus: Mutex<std::result::Result<Option<ControlInfo>, String>>,
        /// The window lists handed out in turn (the last one stays); `None` = the listing fails.
        windows: Mutex<Vec<Option<Vec<ScreenWindow>>>>,
    }

    fn ctl(role: &str, name: &str) -> ControlInfo {
        ControlInfo {
            name: name.into(),
            role: role.into(),
            editable: matches!(role, "text field" | "text area"),
            secure: false,
        }
    }

    fn win(id: u64, class: &str, title: &str, rect: Rect, active: bool) -> ScreenWindow {
        ScreenWindow {
            window: WindowInfo {
                id,
                title: title.into(),
                class: class.into(),
                rect,
                active,
            },
            own: false,
            solid: true,
        }
    }

    const ALL: Rect = Rect {
        x: 0,
        y: 0,
        width: 400,
        height: 300,
    };

    fn fake(class: &str, title: &str) -> Arc<Fake> {
        Arc::new(Fake {
            inner: MockPlatform::new(400, 300),
            at: Mutex::new(vec![Ok(None)]),
            focus: Mutex::new(Ok(None)),
            windows: Mutex::new(vec![Some(vec![win(1, class, title, ALL, true)])]),
        })
    }

    fn next<T: Clone>(m: &Mutex<Vec<T>>) -> T {
        let mut g = m.lock().unwrap();
        if g.len() > 1 {
            g.remove(0)
        } else {
            g[0].clone()
        }
    }

    impl Platform for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn screen_info(&self) -> Result<ScreenInfo> {
            self.inner.screen_info()
        }
        fn capture(&self, region: Option<Rect>) -> Result<Frame> {
            self.inner.capture(region)
        }
        fn cursor_position(&self) -> Result<Point> {
            self.inner.cursor_position()
        }
        fn mouse_move(&self, to: Point) -> Result<()> {
            self.inner.mouse_move(to)
        }
        fn mouse_button(&self, b: MouseButton, down: bool) -> Result<()> {
            self.inner.mouse_button(b, down)
        }
        fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
            self.inner.scroll(dx, dy)
        }
        fn key(&self, key: &str, down: bool) -> Result<()> {
            self.inner.key(key, down)
        }
        fn type_text(&self, text: &str) -> Result<()> {
            self.inner.type_text(text)
        }
        fn screen_windows(&self) -> Result<Vec<ScreenWindow>> {
            next(&self.windows).ok_or_else(|| Error::platform("no list"))
        }
        fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            let w = self.windows.lock().unwrap()[0].clone();
            Ok(w.ok_or_else(|| Error::platform("no list"))?
                .into_iter()
                .map(|w| w.window)
                .collect())
        }
        fn active_window(&self) -> Result<Option<WindowInfo>> {
            Ok(self.list_windows()?.into_iter().find(|w| w.active))
        }
        fn focus_window(&self, id: u64) -> Result<()> {
            for w in self.windows.lock().unwrap().iter_mut().flatten().flatten() {
                w.window.active = w.window.id == id;
            }
            Ok(())
        }
        fn reads_controls(&self) -> bool {
            true
        }
        fn control_at(&self, _: Point) -> Result<Option<ControlInfo>> {
            next(&self.at).map_err(Error::platform)
        }
        fn focused_control(&self) -> Result<Option<ControlInfo>> {
            self.focus.lock().unwrap().clone().map_err(Error::platform)
        }
        fn clipboard_get(&self) -> Result<String> {
            self.inner.clipboard_get()
        }
        fn clipboard_set(&self, text: &str) -> Result<()> {
            self.inner.clipboard_set(text)
        }
        fn open_url(&self, url: &str) -> Result<()> {
            self.inner.open_url(url)
        }
    }

    /// Remembers the questions and gives one answer to all of them.
    struct Asked(Mutex<Vec<ConfirmRequest>>, bool);
    impl Confirmer for Asked {
        fn confirm(&self, _: &Action, _: &str) -> bool {
            panic!("the structured question is used")
        }
        fn confirm_request(&self, _: &Action, r: &ConfirmRequest, _: &AtomicBool) -> bool {
            self.0.lock().unwrap().push(r.clone());
            self.1
        }
    }

    struct Run {
        result: Result<ActionOutcome>,
        asked: Vec<ConfirmRequest>,
        calls: Vec<Call>,
    }

    impl Run {
        fn kind(&self) -> Option<ConfirmKind> {
            self.asked.first().map(|r| r.kind)
        }
    }

    fn run_with(f: &Arc<Fake>, a: &Action, yes: bool, cfg: SafetyConfig) -> Run {
        let asked = Arc::new(Asked(Mutex::default(), yes));
        let before = f.inner.calls().len();
        let result = Executor::new(f.clone(), Arc::new(NullOverlay), SafetyPolicy::new(cfg))
            .with_speed(SpeedProfile::Fastest, 0.0)
            .with_confirmer(asked.clone())
            .execute(a);
        Run {
            result,
            asked: asked.0.lock().unwrap().clone(),
            calls: f.inner.calls().split_off(before),
        }
    }

    fn run(f: &Arc<Fake>, a: &Action, yes: bool) -> Run {
        run_with(f, a, yes, SafetyConfig::default())
    }

    fn blocking(words: &[&str]) -> SafetyConfig {
        SafetyConfig {
            blocked_window_titles: words.iter().map(|w| w.to_string()).collect(),
            ..Default::default()
        }
    }

    fn click(x: i32, y: i32) -> Action {
        Action::Click {
            x,
            y,
            button: MouseButton::Left,
            count: 1,
        }
    }
    fn key(k: &str) -> Action {
        Action::Key { keys: k.into() }
    }
    fn typed(t: &str) -> Action {
        Action::Type { text: t.into() }
    }
    fn at(f: &Fake, list: Vec<std::result::Result<Option<ControlInfo>, String>>) {
        *f.at.lock().unwrap() = list;
    }
    fn focus(f: &Fake, c: ControlInfo) {
        *f.focus.lock().unwrap() = Ok(Some(c));
    }

    #[test]
    fn a_risky_button_asks_with_a_plain_sentence_and_a_no_stops_it() {
        let f = fake("chrome", "Shoes");
        at(&f, vec![Ok(Some(ctl("button", "Buy now")))]);
        let r = run(&f, &click(5, 5), false);
        assert_eq!(
            r.asked,
            [ConfirmRequest {
                kind: ConfirmKind::Pay,
                control: Some("Buy now".into()),
                app: Some("Chrome".into()),
                reason: "Press “Buy now” in Chrome? This may cost money.".into(),
                text: None,
            }]
        );
        assert!(r.result.is_err() && r.calls.is_empty());
        let r = run(&f, &click(5, 5), true);
        assert!(r.result.is_ok() && r.calls.contains(&Call::Button(MouseButton::Left, true)));
    }

    #[test]
    fn unreadable_buttons_and_failed_lookups_ask() {
        for (what, want) in [
            (Err("timeout".to_string()), Some(ConfirmKind::Unknown)),
            (Ok(Some(ctl("button", ""))), Some(ConfirmKind::Unknown)),
            (Ok(Some(ctl("button", "×"))), Some(ConfirmKind::Unknown)),
            (Ok(Some(ctl("link", " "))), Some(ConfirmKind::Unknown)),
            (Ok(Some(ctl("menu item", ""))), Some(ConfirmKind::Unknown)),
            (
                Ok(Some(ctl("window close button", "close"))),
                Some(ConfirmKind::Close),
            ),
            // Ordinary use never asks.
            (Ok(None), None),
            (Ok(Some(ctl("button", "Next"))), None),
            (Ok(Some(ctl("link", "Read more"))), None),
            (Ok(Some(ctl("text area", "Reply to Ana"))), None),
            (Ok(Some(ctl("canvas", ""))), None),
            (Ok(Some(ctl("group", ""))), None),
            (Ok(Some(ctl("row", "Your order was delivered"))), None),
        ] {
            let f = fake("chrome", "News");
            at(&f, vec![what.clone()]);
            let r = run(&f, &click(5, 5), true);
            assert_eq!(r.kind(), want, "{what:?}");
            assert!(r.result.is_ok());
        }
    }

    #[test]
    fn a_control_that_changed_during_the_question_is_not_clicked() {
        for later in [
            Ok(Some(ctl("button", "Delete account"))),
            Ok(None),
            Err("gone".to_string()),
        ] {
            let f = fake("chrome", "Mail");
            at(&f, vec![Ok(Some(ctl("button", "Send"))), later]);
            let r = run(&f, &click(5, 5), true);
            assert_eq!(r.asked.len(), 1);
            assert!(matches!(r.result, Err(Error::InvalidAction(m)) if m.contains("changed")));
            assert!(r.calls.is_empty());
        }
    }

    #[test]
    fn a_drag_that_does_not_move_is_a_click_and_a_drop_on_the_trash_asks() {
        let drag = |to_x| Action::Drag {
            from_x: 10,
            from_y: 10,
            to_x,
            to_y: 10,
        };
        let f = fake("chrome", "x");
        at(&f, vec![Ok(Some(ctl("button", "Pay")))]);
        assert_eq!(run(&f, &drag(12), false).kind(), Some(ConfirmKind::Pay));
        at(&f, vec![Ok(Some(ctl("dock item", "Trash")))]);
        assert_eq!(run(&f, &drag(200), false).kind(), Some(ConfirmKind::Delete));
        at(&f, vec![Err("x".into())]);
        assert_eq!(
            run(&f, &drag(200), false).kind(),
            None,
            "drawing stays fluid"
        );
    }

    #[test]
    fn keys_that_send_delete_or_close_ask() {
        let f = fake("finder", "Documents");
        for (k, want) in [
            ("cmd+Return", Some(ConfirmKind::Send)),
            ("ctrl+Enter", Some(ConfirmKind::Send)),
            ("cmd+Delete", Some(ConfirmKind::Delete)),
            ("shift+Delete", Some(ConfirmKind::Delete)),
            ("cmd+BackSpace", Some(ConfirmKind::Delete)),
            ("alt+F4", Some(ConfirmKind::Close)),
            ("cmd+q", Some(ConfirmKind::Close)),
            ("cmd+W", Some(ConfirmKind::Close)),
            ("ctrl+w", Some(ConfirmKind::Close)),
            ("Return", None),
            ("Tab", None),
            ("ctrl+t", None),
            ("ctrl+c", None),
            ("ctrl+v", None),
            ("Escape", None),
            ("Page_Down", None),
        ] {
            let r = run(&f, &key(k), true);
            assert_eq!(r.kind(), want, "{k}");
            assert!(r.result.is_ok(), "{k}");
        }
        focus(&f, ctl("text field", "Name"));
        assert_eq!(run(&f, &key("cmd+BackSpace"), true).kind(), None);
    }

    #[test]
    fn return_asks_where_it_can_send_or_pay() {
        for (class, title, field, want) in [
            (
                "slack",
                "general",
                ctl("text area", "Message Ana"),
                Some(ConfirmKind::Send),
            ),
            (
                "google chrome",
                "Inbox - Gmail",
                ctl("text field", "To"),
                Some(ConfirmKind::Send),
            ),
            (
                "google chrome",
                "Cart - Shopee",
                ctl("text field", "Card"),
                Some(ConfirmKind::Pay),
            ),
            (
                "google chrome",
                "Inbox - Gmail",
                ctl("text field", "Address and search bar"),
                None,
            ),
            (
                "google chrome",
                "Inbox - Gmail",
                ctl("text field", "Search mail"),
                None,
            ),
            (
                "google chrome",
                "Inbox - Gmail",
                ctl("text area", "Message Body"),
                None,
            ),
            (
                "google chrome",
                "Inbox - Gmail",
                ctl("text field", "Email address"),
                Some(ConfirmKind::Send),
            ),
            ("google chrome", "Weather", ctl("text field", "City"), None),
            ("notes", "Mail to send", ctl("text area", ""), None),
            // A focused button is pressed by Return and by Space.
            (
                "google chrome",
                "Weather",
                ctl("button", "Delete all"),
                Some(ConfirmKind::Delete),
            ),
        ] {
            let f = fake(class, title);
            focus(&f, field.clone());
            assert_eq!(
                run(&f, &key("Return"), true).kind(),
                want,
                "{class} {title} {field:?}"
            );
        }
        let f = fake("safari", "x");
        focus(&f, ctl("button", "Pay"));
        assert_eq!(run(&f, &key("space"), true).kind(), Some(ConfirmKind::Pay));
    }

    #[test]
    fn everything_typed_into_a_terminal_asks_and_shows_the_whole_text() {
        for class in [
            "terminal",
            "iterm2",
            "windowsterminal",
            "powershell",
            "ghostty",
            "Gnome-terminal",
        ] {
            let f = fake(class, "~");
            f.inner.clipboard_set("echo one\necho two").unwrap();
            let long = "echo ".to_string() + &"a".repeat(300);
            let r = run(&f, &typed(&long), false);
            assert_eq!(r.kind(), Some(ConfirmKind::Command), "{class}");
            assert_eq!(r.asked[0].text.as_deref(), Some(long.as_str()));
            assert!(r.asked[0].full().contains(&long));
            let r = run(&f, &key("cmd+v"), false);
            assert_eq!(r.asked[0].text.as_deref(), Some("echo one\necho two"));
            let e = r.result.unwrap_err().to_string();
            assert!(
                !e.contains("echo"),
                "the clipboard is not told to the model: {e}"
            );
            for k in ["Return", "ctrl+m", "ctrl+shift+v", "shift+Insert"] {
                assert_eq!(
                    run(&f, &key(k), false).kind(),
                    Some(ConfirmKind::Command),
                    "{k}"
                );
            }
        }
        // The terminal inside a code editor, when it can be seen.
        let f = fake("code", "main.rs - app");
        focus(&f, ctl("text area", "Terminal 1, zsh"));
        assert_eq!(
            run(&f, &typed("ls"), false).kind(),
            Some(ConfirmKind::Command)
        );
        focus(&f, ctl("text area", "main.rs, editor"));
        assert_eq!(run(&f, &typed("fn main() {\n}"), false).kind(), None);
    }

    #[test]
    fn line_breaks_ask_outside_editors() {
        let text = typed("hello\nthere");
        assert_eq!(
            run(&fake("slack", "x"), &text, false).kind(),
            Some(ConfirmKind::Send)
        );
        assert_eq!(
            run(&fake("finder", "x"), &text, false).kind(),
            Some(ConfirmKind::Other)
        );
        assert_eq!(run(&fake("textedit", "x"), &text, false).kind(), None);
        assert_eq!(
            run(&fake("chrome", "Plan - Google Docs"), &text, false).kind(),
            None
        );
        assert_eq!(
            run(&fake("slack", "x"), &typed("hello"), false).kind(),
            None
        );
    }

    #[test]
    fn typing_goes_back_to_the_program_that_was_asked_about() {
        // Clicking Yes put our own window in front.
        let f = fake("terminal", "~");
        let mut own = win(
            9,
            "assistant-jv",
            "Assistant JV",
            Rect::new(300, 0, 50, 50),
            true,
        );
        own.own = true;
        let behind = win(1, "terminal", "~", ALL, false);
        struct Click(Arc<Fake>, Vec<ScreenWindow>);
        impl Confirmer for Click {
            fn confirm(&self, _: &Action, _: &str) -> bool {
                *self.0.windows.lock().unwrap() = vec![Some(self.1.clone())];
                true
            }
        }
        let ask = |after: Vec<ScreenWindow>| {
            Executor::new(
                f.clone(),
                Arc::new(NullOverlay),
                SafetyPolicy::new(SafetyConfig::default()),
            )
            .with_confirmer(Arc::new(Click(f.clone(), after)))
            .execute(&typed("ls"))
        };
        ask(vec![own, behind]).unwrap();
        assert!(f.inner.calls().contains(&Call::Type("ls".into())));
        // Another program came to the front instead: nothing is typed into it.
        let n = f.inner.calls().len();
        let e = ask(vec![win(5, "slack", "Ana", ALL, true)]).unwrap_err();
        assert!(e.to_string().contains("changed"), "{e}");
        assert_eq!(f.inner.calls().len(), n);
    }

    #[test]
    fn secret_fields_cards_and_codes_are_refused_without_asking() {
        let f = fake("chrome", "Sign in");
        let mut pw = ctl("text field", "Password");
        pw.secure = true;
        focus(&f, pw);
        f.inner.clipboard_set("x").unwrap();
        for a in [typed("hunter2"), key("h"), key("ctrl+v")] {
            let r = run(&f, &a, true);
            assert!(
                matches!(r.result, Err(Error::Denied(m)) if m.contains("password")),
                "{a:?}"
            );
            assert!(r.asked.is_empty() && r.calls.is_empty());
        }
        focus(&f, ctl("text field", "Enter the OTP"));
        for a in [typed("123456"), typed("123 456"), key("1")] {
            assert!(
                matches!(run(&f, &a, true).result, Err(Error::Denied(_))),
                "{a:?}"
            );
        }
        focus(&f, ctl("text field", "Quantity"));
        assert!(run(&f, &typed("1234"), true).result.is_ok());
        let card = "4111 1111 1111 1111";
        assert!(matches!(
            run(&f, &typed(card), true).result,
            Err(Error::Denied(_))
        ));
        f.inner.clipboard_set(card).unwrap();
        assert!(run(&f, &key("cmd+v"), true).result.is_err());
        let e = run(&f, &Action::ClipboardGet, true)
            .result
            .unwrap_err()
            .to_string();
        assert!(!e.contains("4111"));
        *f.focus.lock().unwrap() = Err("busy".into());
        assert_eq!(
            run(&f, &typed("hi"), false).kind(),
            Some(ConfirmKind::Unknown)
        );
    }

    #[test]
    fn blocked_windows_fail_closed() {
        let f = fake("chrome", "News");
        *f.windows.lock().unwrap() = vec![None];
        for a in [
            click(5, 5),
            typed("x"),
            key("a"),
            Action::FocusWindow { id: 1 },
        ] {
            assert!(matches!(
                run_with(&f, &a, true, blocking(&["bank"])).result,
                Err(Error::Denied(_))
            ));
        }
        let e = |f: &Arc<Fake>, cfg| {
            Executor::new(f.clone(), Arc::new(NullOverlay), SafetyPolicy::new(cfg))
        };
        assert!(
            e(&f, blocking(&["bank"])).capture(None).is_err(),
            "no list, no picture"
        );

        // A blocked program behind the active one, partly covered.
        let front = win(1, "chrome", "News", Rect::new(0, 0, 100, 300), true);
        let vault = win(2, "1password", "", Rect::new(50, 0, 200, 300), false);
        *f.windows.lock().unwrap() = vec![Some(vec![front.clone(), vault.clone()])];
        let cfg = || blocking(&["1Password"]);
        assert!(
            run_with(&f, &click(60, 5), true, cfg()).result.is_ok(),
            "News is on top there"
        );
        let onto = |x| Action::Drag {
            from_x: 5,
            from_y: 5,
            to_x: x,
            to_y: 5,
        };
        for a in [
            click(150, 5),
            onto(150),
            Action::Scroll {
                x: 150,
                y: 5,
                dx: 0,
                dy: 1,
            },
            Action::FocusWindow { id: 2 },
        ] {
            let r = run_with(&f, &a, true, cfg());
            assert!(matches!(r.result, Err(Error::Denied(_))), "{a:?}");
            assert!(r.calls.is_empty());
        }
        let list = run_with(&f, &Action::ListWindows, true, cfg())
            .result
            .unwrap();
        let list = list.data.unwrap().to_string();
        assert!(
            list.contains("News") && !list.contains("1password"),
            "{list}"
        );

        // Something floating and see-through does not hide what is behind it.
        let mut haze = win(3, "dock", "", ALL, false);
        haze.solid = false;
        *f.windows.lock().unwrap() = vec![Some(vec![haze, vault.clone()])];
        assert!(run_with(&f, &click(150, 5), true, cfg()).result.is_err());

        // A window that opens while the picture is taken is hidden too.
        *f.windows.lock().unwrap() = vec![Some(vec![front.clone()]), Some(vec![front, vault])];
        let pic = e(&f, cfg()).capture(None).unwrap();
        assert_eq!(pic.pixel(150, 5), [0, 0, 0, 255]);
        assert_eq!(pic.pixel(5, 5), [255, 255, 255, 255]);
    }

    #[test]
    fn our_own_window_is_never_controlled() {
        let f = fake("chrome", "News");
        let mut own = win(9, "x", "Assistant JV", Rect::new(0, 0, 50, 50), false);
        own.own = true;
        own.solid = false;
        let list = |active| {
            let mut own = own.clone();
            own.window.active = active;
            vec![Some(vec![own, win(1, "chrome", "News", ALL, !active)])]
        };
        *f.windows.lock().unwrap() = list(false);
        assert!(run(&f, &click(5, 5), true).result.is_err());
        assert!(run(&f, &click(100, 100), true).result.is_ok());
        assert!(run(&f, &typed("x"), true).result.is_ok());
        *f.windows.lock().unwrap() = list(true);
        for a in [typed("x"), key("a"), key("Return")] {
            assert!(run(&f, &a, true).result.is_err(), "{a:?}");
        }
    }
}
