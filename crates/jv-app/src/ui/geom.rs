//! Where the window goes. Plain arithmetic, in "desktop units": points on macOS, pixels
//! elsewhere (what each system uses for one shared desktop over several monitors).

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Side of the small hologram, and its distance from the screen's edge, in points.
pub const ORB: f32 = 96.0;
pub const MARGIN: f32 = 24.0;
/// Between the small hologram and its menu or question.
const GAP: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    /// The part that is free of the Dock, menu bar or taskbar.
    pub work: Rect,
    /// Desktop units per point.
    pub scale: f32,
}

fn distance(r: Rect, p: Pos2) -> f32 {
    r.distance_to_pos(p)
}

/// The screen that `p` is on, or the nearest one.
pub fn screen_at(screens: &[Screen], p: Pos2) -> Option<Screen> {
    screens
        .iter()
        .copied()
        .min_by(|a, b| distance(a.work, p).total_cmp(&distance(b.work, p)))
}

/// Move `r` into `area`; its top left corner wins when it does not fit.
pub fn clamp_into(r: Rect, area: Rect) -> Rect {
    let x = r.min.x.min(area.max.x - r.width()).max(area.min.x);
    let y = r.min.y.min(area.max.y - r.height()).max(area.min.y);
    Rect::from_min_size(pos2(x, y), r.size())
}

/// Where the small hologram sits: at `saved` if that is still on a screen, moved to the nearest
/// visible place if not, and bottom right of `home` when it was never moved.
pub fn orb(saved: Option<(f32, f32)>, screens: &[Screen], home: Screen) -> Rect {
    match saved.filter(|(x, y)| x.is_finite() && y.is_finite()) {
        Some((x, y)) => {
            let p = pos2(x, y);
            let s = screen_at(screens, p + Vec2::splat(ORB / 2.0)).unwrap_or(home);
            clamp_into(Rect::from_min_size(p, Vec2::splat(ORB * s.scale)), s.work)
        }
        None => {
            let side = Vec2::splat(ORB * home.scale);
            let corner = home.work.max - side - Vec2::splat(MARGIN * home.scale);
            clamp_into(Rect::from_min_size(corner, side), home.work)
        }
    }
}

/// The small window with, sometimes, a panel (menu or question) next to the hologram.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Small {
    /// The window, in desktop units.
    pub window: Rect,
    /// Inside the window, in points.
    pub orb: Rect,
    pub panel: Option<Rect>,
}

/// Grow the window around the hologram, which itself does not move on the screen.
/// `panel` is in points.
pub fn small(orb: Rect, panel: Option<Vec2>, screen: Screen) -> Small {
    let s = screen.scale;
    let area = screen.work;
    let (window, place) = match panel {
        None => (orb, None),
        Some(size) => {
            let size = size * s;
            let gap = GAP * s;
            let left = orb.min.x - gap - size.x;
            let right = orb.max.x + gap;
            let x = if left >= area.min.x { left } else { right };
            let y = orb.max.y - size.y;
            let mut r = Rect::from_min_size(pos2(x, y), size);
            // keep it on the screen, up or down only: sideways it would cover the hologram
            let c = clamp_into(r, area);
            r = r.translate(vec2(0.0, c.min.y - r.min.y));
            (orb.union(r), Some(r))
        }
    };
    let inside = |r: Rect| Rect::from_min_size(((r.min - window.min) / s).to_pos2(), r.size() / s);
    Small {
        window,
        orb: inside(orb),
        panel: place.map(inside),
    }
}

/// The large window: where it was, if that is still visible, or most of the screen.
pub fn large(before: Option<Rect>, screens: &[Screen], home: Screen) -> Rect {
    if let Some(r) = before {
        let seen: f32 = screens
            .iter()
            .map(|s| s.work.intersect(r))
            .filter(|i| i.is_positive())
            .map(|i| i.area())
            .sum();
        if seen > r.area() * 0.6 {
            return r;
        }
    }
    let w = home.work.size();
    let most = vec2(1500.0, 980.0) * home.scale;
    let size = (w * vec2(0.9, 0.92))
        .min(most)
        .max(min_large() * home.scale)
        .min(w);
    Rect::from_center_size(home.work.center(), size)
}

/// Smallest large window, in points.
pub fn min_large() -> Vec2 {
    vec2(860.0, 580.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f32, y: f32, w: f32, h: f32, scale: f32) -> Screen {
        Screen {
            work: Rect::from_min_size(pos2(x, y), vec2(w, h)),
            scale,
        }
    }

    #[test]
    fn it_starts_bottom_right_above_the_dock() {
        let s = screen(0.0, 25.0, 1440.0, 800.0, 1.0);
        let r = orb(None, &[s], s);
        assert_eq!(r.max, pos2(1440.0 - 24.0, 825.0 - 24.0));
        assert_eq!(r.size(), Vec2::splat(96.0));
        // twice the pixels on a 200 % Windows screen
        let s = screen(0.0, 0.0, 2560.0, 1500.0, 2.0);
        let r = orb(None, &[s], s);
        assert_eq!(r.max, pos2(2560.0 - 48.0, 1500.0 - 48.0));
        assert_eq!(r.width(), 192.0);
    }

    #[test]
    fn a_saved_place_is_kept_and_a_lost_one_comes_back() {
        let a = screen(0.0, 0.0, 1440.0, 900.0, 1.0);
        let b = screen(1440.0, 0.0, 1920.0, 1080.0, 1.0);
        assert_eq!(
            orb(Some((100.0, 200.0)), &[a, b], a).min,
            pos2(100.0, 200.0)
        );
        assert_eq!(
            orb(Some((2000.0, 900.0)), &[a, b], a).min,
            pos2(2000.0, 900.0)
        );
        // the second monitor is gone
        let r = orb(Some((2000.0, 900.0)), &[a], a);
        assert!(a.work.contains_rect(r), "{r:?}");
        for bad in [
            (f32::NAN, 0.0),
            (-9000.0, -9000.0),
            (f32::INFINITY, 3.0),
            (1e9, 1e9),
        ] {
            assert!(a.work.contains_rect(orb(Some(bad), &[a], a)));
        }
        // a monitor to the left has negative places
        let c = screen(-1920.0, 0.0, 1920.0, 1080.0, 1.0);
        assert_eq!(
            orb(Some((-500.0, 50.0)), &[a, c], a).min,
            pos2(-500.0, 50.0)
        );
    }

    #[test]
    fn the_panel_opens_where_there_is_room_and_the_hologram_stays_put() {
        let s = screen(0.0, 0.0, 1440.0, 900.0, 1.0);
        let size = vec2(300.0, 240.0);
        for at in [
            (1320.0, 780.0),
            (0.0, 0.0),
            (0.0, 804.0),
            (1344.0, 0.0),
            (700.0, 400.0),
        ] {
            for scale in [1.0, 2.0] {
                let s = Screen { scale, ..s };
                let o = orb(Some(at), &[s], s);
                let l = small(o, Some(size), s);
                let p = l.panel.unwrap();
                assert!(s.work.expand(0.1).contains_rect(l.window), "{at:?} {l:?}");
                assert!(!p.intersects(l.orb), "{at:?} {l:?}");
                let back = l.window.min + l.orb.min.to_vec2() * scale;
                assert!((back - o.min).length() < 0.01, "{at:?} {l:?}");
            }
        }
        let l = small(orb(None, &[s], s), None, s);
        assert_eq!(l.orb, Rect::from_min_size(Pos2::ZERO, Vec2::splat(96.0)));
    }

    #[test]
    fn the_large_window_fits_and_is_remembered() {
        let s = screen(0.0, 25.0, 1280.0, 730.0, 1.0);
        assert!(s.work.contains_rect(large(None, &[s], s)));
        let tiny = screen(0.0, 0.0, 800.0, 500.0, 1.0);
        assert!(tiny.work.contains_rect(large(None, &[tiny], tiny)));
        let mine = Rect::from_min_size(pos2(50.0, 60.0), vec2(900.0, 600.0));
        assert_eq!(large(Some(mine), &[s], s), mine);
        let gone = mine.translate(vec2(4000.0, 0.0));
        assert!(s.work.contains_rect(large(Some(gone), &[s], s)));
    }
}
