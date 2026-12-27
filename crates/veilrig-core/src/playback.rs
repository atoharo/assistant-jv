//! What the assistant's own voice sounds like, in numbers small enough to compare all the time:
//! the loudness of a few pitch ranges every 10 ms. The player measures what it sends to the
//! loudspeaker, the microphone side measures what comes in, and the difference is somebody else.

use std::time::{Duration, Instant};

/// Pitch ranges, evenly spread from [`LOWEST`] to [`HIGHEST`].
pub const BANDS: usize = 8;
const LOWEST: f32 = 220.0;
const HIGHEST: f32 = 5_500.0;
/// One measurement covers this much time.
pub const HOP: Duration = Duration::from_millis(10);
/// Speech is never held longer than this: whoever paused it has gone.
pub const MAX_HOLD: Duration = Duration::from_secs(45);

/// Power in each range; full scale is about 1.
pub type Levels = [f32; BANDS];

#[derive(Clone, Copy, Default)]
struct Filter {
    b0: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

/// Measures a mono signal of any sample rate. Does not allocate, so it may run on an audio thread.
#[derive(Clone)]
pub struct LevelMeter {
    rate: u32,
    filters: [Filter; BANDS],
    sum: Levels,
    count: u32,
}

impl LevelMeter {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(1_000);
        let mut filters = [Filter::default(); BANDS];
        for (i, f) in filters.iter_mut().enumerate() {
            let hz = LOWEST * (HIGHEST / LOWEST).powf(i as f32 / (BANDS - 1) as f32);
            if hz > 0.45 * rate as f32 {
                continue; // stays silent
            }
            let w = std::f32::consts::TAU * hz / rate as f32;
            let alpha = w.sin() / (2.0 * 2.0);
            let a0 = 1.0 + alpha;
            f.b0 = alpha / a0;
            f.a1 = -2.0 * w.cos() / a0;
            f.a2 = (1.0 - alpha) / a0;
        }
        Self {
            rate,
            filters,
            sum: [0.0; BANDS],
            count: 0,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Add one sample (-1.0 to 1.0); a measurement comes out every [`HOP`].
    #[inline]
    pub fn push(&mut self, x: f32) -> Option<Levels> {
        for (f, sum) in self.filters.iter_mut().zip(&mut self.sum) {
            let y = f.b0 * x + f.z1;
            f.z1 = f.z2 - f.a1 * y;
            f.z2 = -f.b0 * x - f.a2 * y;
            *sum += y * y;
        }
        self.count += 1;
        if self.count < self.rate / 100 {
            return None;
        }
        let n = self.count as f32;
        self.count = 0;
        // Tiny leftovers would make the filters slow on some processors.
        for f in &mut self.filters {
            if f.z1.abs() + f.z2.abs() < 1e-15 {
                (f.z1, f.z2) = (0.0, 0.0);
            }
        }
        Some(std::mem::replace(&mut self.sum, [0.0; BANDS]).map(|s| s / n))
    }
}

/// One measurement of the assistant's own sound and when it left for the loudspeaker.
pub type Played = (Instant, Levels);
