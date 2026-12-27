//! The assistant's own pointer, so the person sees where he goes and what he does.
//!
//! A computer has one real mouse pointer, and he uses it. This one is only drawn: a small
//! window that lets every click through, never takes the keyboard, and is left out of pictures of
//! the screen. It glides ahead of the real one, shows clicks, typing and scrolling, and is gone
//! soon after the last step.
//!
//! One thread does all of it. The executor only sends it a message, so no action waits for the
//! animation; while nothing is shown the thread sleeps. It is not an egui window: those are drawn
//! together with the main one and take the keyboard when they appear.

// Linux has no such window yet: there everything but the tests is unused.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

mod draw;
#[cfg(target_os = "macos")]
mod mac;
mod motion;
#[cfg(windows)]
mod win;

use draw::Picture;
use eframe::egui::{Pos2, pos2, vec2};
use motion::{Art, Cue, Motion};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use veilrig_core::Result;
use veilrig_core::geometry::Point;
use veilrig_core::overlay::{NullOverlay, Overlay, OverlayId, OverlayItem};
use veilrig_core::platform::Platform;

/// Between two pictures of the animation.
const TICK: Duration = Duration::from_millis(8);
/// The longest that a picture of the screen waits for the pointer to go away.
const AWAY: Duration = Duration::from_millis(80);

/// Where the pointer is drawn: a small see-through window of the system.
trait Glass {
    /// Pixels per point at this place of the desktop.
    fn scale(&self, at: Pos2) -> f32;
    /// Show `picture` with the tip of the arrow at `at` (a place on the desktop, in the units of
    /// [`Point`]).
    fn show(&mut self, at: Pos2, picture: &Arc<Picture>);
    fn hide(&mut self);
    /// The system cannot leave the window out of pictures of the screen.
    fn in_pictures(&self) -> bool {
        false
    }
}

enum Message {
    Cue(Cue),
    /// Off the screen now, and say so.
    Away(SyncSender<()>),
}

struct Pointer {
    tell: Sender<Message>,
    in_pictures: Arc<AtomicBool>,
}

/// The one pointer of the app. `platform` tells where the real one is.
pub fn shared(platform: &Arc<dyn Platform>) -> Arc<dyn Overlay> {
    static ONE: OnceLock<Arc<dyn Overlay>> = OnceLock::new();
    ONE.get_or_init(|| {
        let platform = platform.clone();
        let mouse = move || platform.cursor_position().ok().map(place);
        #[cfg(target_os = "macos")]
        let started = Pointer::start(mac::Mac::default, mouse);
        #[cfg(windows)]
        let started = Pointer::start(win::Win::default, mouse);
        #[cfg(not(any(target_os = "macos", windows)))]
        let started: Option<Pointer> = {
            let _ = mouse;
            None
        };
        started.map_or_else(|| Arc::new(NullOverlay) as _, |p| Arc::new(p) as _)
    })
    .clone()
}

fn place(p: Point) -> Pos2 {
    pos2(p.x as f32, p.y as f32)
}

/// What the pointer does for something the executor announces.
fn cue(item: &OverlayItem) -> Option<Cue> {
    Some(match item {
        OverlayItem::Cursor { at } => Cue::To(place(*at)),
        // Pointing something out looks like a click, but nothing is pressed.
        OverlayItem::Click { at } | OverlayItem::Highlight { at, .. } => Cue::Click(place(*at)),
        OverlayItem::Scroll { at, dx, dy } => Cue::Scroll(place(*at), vec2(*dx as f32, *dy as f32)),
        OverlayItem::Typing { on } => Cue::Typing(*on),
        _ => return None,
    })
}

impl Overlay for Pointer {
    fn draw(&self, item: OverlayItem) -> Result<OverlayId> {
        if let Some(c) = cue(&item) {
            let _ = self.tell.send(Message::Cue(c));
        }
        Ok(0)
    }

    fn remove(&self, _id: OverlayId) -> Result<()> {
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let _ = self.tell.send(Message::Cue(Cue::Gone));
        Ok(())
    }

    fn before_capture(&self) {
        if self.in_pictures.load(Ordering::Relaxed) {
            let (done, wait) = sync_channel(1);
            if self.tell.send(Message::Away(done)).is_ok() {
                let _ = wait.recv_timeout(AWAY);
            }
        }
    }
}

impl Pointer {
    /// `glass` is called on the new thread: a window belongs to the thread that made it.
    fn start<G: Glass>(
        glass: impl FnOnce() -> G + Send + 'static,
        mouse: impl Fn() -> Option<Pos2> + Send + 'static,
    ) -> Option<Self> {
        let (tell, told) = channel();
        let in_pictures = Arc::new(AtomicBool::new(false));
        let flag = in_pictures.clone();
        std::thread::Builder::new()
            .name("pointer".into())
            .spawn(move || run(&told, glass(), &mouse, &flag))
            .ok()?;
        Some(Self { tell, in_pictures })
    }
}

fn run(
    told: &Receiver<Message>,
    mut glass: impl Glass,
    mouse: &dyn Fn() -> Option<Pos2>,
    in_pictures: &AtomicBool,
) {
    let begin = Instant::now();
    let mut motion = Motion::default();
    let mut last: Option<(Pos2, Art, f32, Arc<Picture>)> = None;
    loop {
        // Asleep while there is nothing to show.
        let first = if motion.awake() {
            None
        } else {
            match told.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            }
        };
        let mut away = vec![];
        for m in first.into_iter().chain(told.try_iter()) {
            match m {
                Message::Cue(c) => motion.push(c, mouse),
                Message::Away(done) => {
                    motion.hide();
                    away.push(done);
                }
            }
        }
        match motion.frame(begin.elapsed().as_secs_f64()) {
            Some((at, art)) => {
                let scale = glass.scale(at);
                let picture = match &last {
                    Some((_, a, s, p)) if *a == art && *s == scale => p.clone(),
                    _ => Arc::new(draw::draw(&art, scale)),
                };
                let same = last
                    .as_ref()
                    .is_some_and(|(a, _, _, p)| *a == at && Arc::ptr_eq(p, &picture));
                if !same {
                    glass.show(at, &picture);
                    in_pictures.store(glass.in_pictures(), Ordering::Relaxed);
                }
                last = Some((at, art, scale, picture));
            }
            None => {
                if last.take().is_some() {
                    glass.hide();
                }
            }
        }
        for done in away {
            let _ = done.send(());
        }
        if motion.awake() {
            std::thread::sleep(TICK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use veilrig_core::action::{Action, MouseButton};
    use veilrig_core::config::{SafetyConfig, SpeedProfile};
    use veilrig_core::executor::Executor;
    use veilrig_core::mock::MockPlatform;
    use veilrig_core::safety::SafetyPolicy;

    /// What was put on the screen; `None` = hidden.
    type Seen = Arc<Mutex<Vec<Option<Pos2>>>>;

    struct Paper {
        seen: Seen,
        in_pictures: bool,
    }

    impl Glass for Paper {
        fn scale(&self, _: Pos2) -> f32 {
            0.25
        }
        fn show(&mut self, at: Pos2, _: &Arc<Picture>) {
            self.seen.lock().unwrap().push(Some(at));
        }
        fn hide(&mut self) {
            self.seen.lock().unwrap().push(None);
        }
        fn in_pictures(&self) -> bool {
            self.in_pictures
        }
    }

    fn pointer(in_pictures: bool) -> (Arc<Pointer>, Seen) {
        let seen = Seen::default();
        let paper = Paper {
            seen: seen.clone(),
            in_pictures,
        };
        let p = Pointer::start(move || paper, || Some(pos2(0.0, 0.0))).unwrap();
        (Arc::new(p), seen)
    }

    fn executor(p: &Arc<Pointer>) -> Executor {
        Executor::new(
            Arc::new(MockPlatform::new(800, 600)),
            p.clone(),
            SafetyPolicy::new(SafetyConfig::default()),
        )
        .with_speed(SpeedProfile::Fastest, 0.0)
    }

    fn wait(seen: &Seen, what: impl Fn(&[Option<Pos2>]) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !what(&seen.lock().unwrap()) {
            assert!(Instant::now() < end, "{:?}", seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn what_the_executor_does_is_shown_and_ends_with_the_task() {
        let (p, seen) = pointer(false);
        let ex = executor(&p);
        ex.execute(&Action::Click {
            x: 300,
            y: 200,
            button: MouseButton::Left,
            count: 1,
        })
        .unwrap();
        ex.execute(&Action::Type { text: "hi".into() }).unwrap();
        wait(&seen, |s| s.contains(&Some(pos2(300.0, 200.0))));
        assert!(!seen.lock().unwrap().contains(&None));
        p.clear().unwrap();
        wait(&seen, |s| s.last() == Some(&None));
        // Asleep: nothing more is drawn.
        let n = seen.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(seen.lock().unwrap().len(), n);
        // and it has no buttons that would have to be kept from clicks
        assert!(p.protected_rects().is_empty());
    }

    #[test]
    fn gone_before_a_picture_only_where_the_system_cannot_leave_it_out() {
        for in_pictures in [true, false] {
            let (p, seen) = pointer(in_pictures);
            p.draw(OverlayItem::Cursor {
                at: Point::new(9, 9),
            })
            .unwrap();
            wait(&seen, |s| s.len() > 1);
            executor(&p).capture(None).unwrap();
            if in_pictures {
                wait(&seen, |s| s.last() == Some(&None));
            } else {
                assert!(!seen.lock().unwrap().contains(&None));
            }
        }
    }

    #[test]
    fn only_his_own_actions_move_it() {
        let at = Point::new(-5, 7);
        assert_eq!(
            cue(&OverlayItem::Cursor { at }),
            Some(Cue::To(pos2(-5.0, 7.0)))
        );
        assert_eq!(
            cue(&OverlayItem::Scroll { at, dx: 0, dy: -2 }),
            Some(Cue::Scroll(pos2(-5.0, 7.0), vec2(0.0, -2.0)))
        );
        assert_eq!(cue(&OverlayItem::Status { text: "x".into() }), None);
    }
}
