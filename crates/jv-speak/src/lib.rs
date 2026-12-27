//! The voice of Assistant JV: Kokoro's British `bm_george`, always ending its sentences low, close
//! and very even, without any room or echo. Everything runs on this computer; what is said is never logged.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! let dir = std::path::PathBuf::from("voice");
//! if jv_speak::pack_status(&dir) != jv_speak::PackStatus::Ready {
//!     jv_speak::install_pack(&dir, &|done, total| println!("{done} of {total}")).await?;
//! }
//! let voice = tokio::task::spawn_blocking(move || jv_speak::Voice::load(&dir)).await??;
//! voice.say("All systems are ready.").await?;
//! # Ok(())
//! # }
//! ```

mod dsp;
mod engine;
mod g2p;
mod normalize;
mod numbers;
mod pack;
mod pitch;
mod player;
mod shape;

pub use pack::{PACK_BYTES, PackStatus, VoicePack, install_pack, pack_status};

use anyhow::{Context, Result};
use engine::Engine;
use pitch::Melody;
use player::{Clip, Output, Player};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Engine speeds tried for a sentence, in order: the first good take wins, else the best.
const SPEEDS: [f32; 3] = [1.27, 1.35, 1.22];
/// The ready-made phrases are made once and heard often: they get more tries.
const MORE_SPEEDS: [f32; 7] = [1.27, 1.35, 1.22, 1.31, 1.39, 1.16, 1.43];

/// Made right after loading, so they are heard without any delay.
const READY_MADE: &[&str] = &[
    "Yes?",
    "Done.",
    "One moment.",
    "Opening it now.",
    "Stopped.",
    "I am listening.",
    "Okay.",
    "Sorry, I did not catch that.",
];

/// Sentences kept in memory (about 10 MB).
const REMEMBERED: usize = 48;

/// Sound symbols and pace (in percent).
type Key = (String, u32);

#[derive(Default)]
struct Cache {
    kept: HashMap<Key, Clip>,
    recent: VecDeque<(Key, Clip)>,
}

impl Cache {
    fn get(&mut self, key: &Key) -> Option<Clip> {
        if let Some(c) = self.kept.get(key) {
            return Some(c.clone());
        }
        let i = self.recent.iter().position(|(k, _)| k == key)?;
        let hit = self.recent.remove(i)?;
        let clip = hit.1.clone();
        self.recent.push_back(hit);
        Some(clip)
    }

    fn put(&mut self, key: Key, clip: Clip) {
        self.recent.push_back((key, clip));
        while self.recent.len() > REMEMBERED {
            self.recent.pop_front();
        }
    }
}

struct Inner {
    engine: Box<dyn Engine>,
    /// One sentence is made at a time.
    making: Mutex<()>,
    lexicon: g2p::Lexicon,
    player: Player,
    say_as: Mutex<Vec<(String, String)>>,
    /// Pace in percent of the approved one.
    pace: AtomicU32,
    cache: Mutex<Cache>,
    /// Someone is waiting for speech; the ready-made phrases give way.
    asked: AtomicU32,
    /// The last [`Voice`] is gone.
    closing: AtomicBool,
    /// Sentences somebody is waiting for now; what is only made ahead comes after them.
    urgent: AtomicU32,
    /// Goes up with every `stop`.
    stops: AtomicU64,
    /// Calls to `say` that are speaking or waiting, with the `stops` they started at.
    active: Mutex<Vec<u64>>,
    /// One `say` at a time; the others wait their turn.
    turn: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn stopped_since(&self, start: u64) -> bool {
        self.stops.load(Ordering::SeqCst) != start
    }

    fn sentences(&self, text: &str) -> Vec<String> {
        let list = lock(&self.say_as).clone();
        normalize::sentences(text, &list)
            .iter()
            .map(|s| self.lexicon.sentence(s))
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// One finished sentence with its pause after it. `None` when `wanted` said no meanwhile.
    fn make(
        &self,
        sounds: &str,
        speeds: &[f32],
        wanted: &dyn Fn() -> bool,
    ) -> Result<Option<Clip>> {
        let pace = self.pace.load(Ordering::SeqCst);
        let key = (sounds.to_string(), pace);
        if let Some(c) = lock(&self.cache).get(&key) {
            return Ok(Some(c));
        }
        let _one = lock(&self.making);
        // Someone else may have made it while we waited.
        if let Some(c) = lock(&self.cache).get(&key) {
            return Ok(Some(c));
        }
        let Some(take) = self.best_take(sounds, pace, speeds, wanted)? else {
            return Ok(None);
        };
        let clip = Arc::new(dress(take, pace));
        lock(&self.cache).put(key, clip.clone());
        Ok(Some(clip))
    }

    /// The dry sentence: the first take that ends low without a rise, else the best one.
    fn best_take(
        &self,
        sounds: &str,
        pace: u32,
        speeds: &[f32],
        wanted: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<f32>>> {
        let mut best: Option<(f32, Vec<f32>)> = None;
        for speed in speeds {
            if !wanted() {
                return Ok(None);
            }
            let raw = self.engine.speak(sounds, speed * pace as f32 / 100.0)?;
            let take = tidy_take(raw);
            // Too short to have a melody: nothing to choose between.
            let Some(m) = Melody::of(&take) else {
                best = best.or(Some((f32::MAX, take)));
                break;
            };
            if m.is_good() {
                return Ok(Some(take));
            }
            if best.as_ref().is_none_or(|b| m.score() < b.0) {
                best = Some((m.score(), take));
            }
        }
        Ok(best.map(|b| b.1))
    }
}

fn tidy_take(mut raw: Vec<f32>) -> Vec<f32> {
    shape::restore_tone(&mut raw);
    shape::close_gaps(shape::trim(&raw))
}

/// Played a little slower, like a tape: deeper and with a larger chest, and free of the artefacts
/// that changing the pitch alone leaves.
fn deeper(take: &[f32]) -> Vec<f32> {
    const BY: f64 = 0.95;
    let r = player::Resampler::new(dsp::RATE);
    (0..(take.len() as f64 / BY) as usize)
        .map(|i| r.at(take, i as f64 * BY))
        .collect()
}

/// Level, pause, effect, loudness. The effect ends within the pause, so sentences can be made and
/// played on their own.
fn dress(mut take: Vec<f32>, pace: u32) -> Vec<f32> {
    if take.is_empty() {
        return take;
    }
    shape::finish(&mut take);
    let mut take = deeper(&take);
    let pause_ms = 210 + (take.len() * 10 / dsp::RATE as usize).min(30);
    let pause = pause_ms * dsp::RATE as usize / 1000 * 100 / pace.clamp(80, 120) as usize;
    take.resize(take.len() + pause, 0.0);
    dsp::Exact::new().process(&mut take);
    dsp::level_out(&mut take, dsp::RATE);
    // End the pause in true silence.
    let n = take.len();
    let fade = n.min(240);
    for (i, s) in take[n - fade..].iter_mut().enumerate() {
        *s *= 1.0 - i as f32 / fade as f32;
    }
    take
}

/// The loaded voice. Cloning it is cheap and gives the same voice.
#[derive(Clone)]
pub struct Voice {
    inner: Arc<Inner>,
    background: Arc<Background>,
}

/// Work behind the scenes. It is waited for when the last [`Voice`] goes, because the engine must
/// not be in the middle of a sentence while the program ends.
struct Background {
    inner: Arc<Inner>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Drop for Background {
    fn drop(&mut self) {
        self.inner.closing.store(true, Ordering::SeqCst);
        for t in lock(&self.threads).drain(..) {
            let _ = t.join();
        }
    }
}

impl Voice {
    /// Load the voice from `dir` (see [`install_pack`]). Takes 1-3 seconds: call it from a
    /// blocking thread.
    pub fn load(dir: &Path) -> Result<Self> {
        let pack = VoicePack::new(dir);
        anyhow::ensure!(
            pack.status() == PackStatus::Ready,
            "The voice is not installed yet. Download it first."
        );
        let voice = Self::start(
            load_engine(&pack)?,
            g2p::Lexicon::load(&pack.lexicon())?,
            Output::Device,
        );
        voice.make_ready_made();
        Ok(voice)
    }

    fn start(engine: Box<dyn Engine>, lexicon: g2p::Lexicon, output: Output) -> Self {
        let inner = Arc::new(Inner {
            engine,
            making: Mutex::new(()),
            lexicon,
            player: Player::new(output),
            say_as: Mutex::default(),
            pace: AtomicU32::new(100),
            cache: Mutex::default(),
            asked: AtomicU32::new(0),
            closing: AtomicBool::new(false),
            urgent: AtomicU32::new(0),
            stops: AtomicU64::new(0),
            active: Mutex::default(),
            turn: tokio::sync::Mutex::new(()),
        });
        Self {
            background: Arc::new(Background {
                inner: inner.clone(),
                threads: Mutex::default(),
            }),
            inner,
        }
    }

    /// Prepare the short common phrases in the background, giving way to real speech.
    fn make_ready_made(&self) {
        let inner = self.inner.clone();
        let pace = inner.pace.load(Ordering::SeqCst);
        let work = move || {
            let over = || {
                inner.closing.load(Ordering::SeqCst) || inner.pace.load(Ordering::SeqCst) != pace
            };
            let free = || inner.asked.load(Ordering::SeqCst) == 0;
            for s in READY_MADE.iter().flat_map(|t| inner.sentences(t)) {
                // Given up in the middle when real speech is wanted, and made again later.
                while !over() {
                    std::thread::sleep(Duration::from_millis(100));
                    if !free() {
                        continue;
                    }
                    match inner.make(&s, &MORE_SPEEDS, &|| free() && !over()) {
                        Ok(None) => {}
                        Ok(Some(clip)) => {
                            lock(&inner.cache).kept.insert((s, pace), clip);
                            break;
                        }
                        Err(_) => break,
                    }
                }
            }
        };
        let mut threads = lock(&self.background.threads);
        threads.retain(|t| !t.is_finished());
        threads.extend(
            std::thread::Builder::new()
                .name("jv-phrases".into())
                .spawn(work),
        );
    }

    /// Speaking pace: 1.0 is the approved one, from 0.8 to 1.4.
    pub fn set_speed(&self, factor: f32) {
        let factor = if factor.is_finite() {
            factor.clamp(0.8, 1.4)
        } else {
            1.0
        };
        let pace = (factor * 100.0).round() as u32;
        if self.inner.pace.swap(pace, Ordering::SeqCst) != pace {
            lock(&self.inner.cache).kept.clear();
            self.make_ready_made();
        }
    }

    /// Loudness from 0.0 (silent) to 1.0 (full); works at once, also while speaking.
    pub fn set_volume(&self, v: f32) {
        self.inner.player.set_volume(if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            1.0
        });
    }

    /// The finished sound of `text`: 24 kHz mono, effect applied. Blocking.
    pub fn synthesize(&self, text: &str) -> Result<Vec<f32>> {
        let _asking = Asking::new(&self.inner.asked);
        let mut out = vec![];
        for s in self.inner.sentences(text) {
            if let Some(c) = self.inner.make(&s, &SPEEDS, &|| true)? {
                out.extend_from_slice(&c);
            }
        }
        Ok(out)
    }

    /// Make `text` in the background, so that saying it right after something else leaves no gap.
    /// Forgotten when everything is stopped.
    pub fn prepare(&self, text: &str) {
        let (inner, text) = (self.inner.clone(), text.to_string());
        let start = inner.stops.load(Ordering::SeqCst);
        let work = move || {
            let wanted = || !inner.stopped_since(start) && !inner.closing.load(Ordering::SeqCst);
            for s in inner.sentences(&text) {
                while inner.urgent.load(Ordering::SeqCst) > 0 && wanted() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !wanted() || inner.make(&s, &SPEEDS, &wanted).is_err() {
                    return;
                }
            }
        };
        let mut threads = lock(&self.background.threads);
        threads.retain(|t| !t.is_finished());
        threads.extend(
            std::thread::Builder::new()
                .name("jv-ahead".into())
                .spawn(work),
        );
    }

    /// Speak `text`; returns when it has been heard or was stopped. A second call waits for the
    /// first. Dropping the future stops this speech.
    pub async fn say(&self, text: &str) -> Result<()> {
        let inner = &self.inner;
        let _asking = Asking::new(&inner.asked);
        let start = inner.stops.load(Ordering::SeqCst);
        lock(&inner.active).push(start);
        let hurry = Asking::new(&inner.urgent);
        let mut guard = Speech {
            inner,
            start,
            job: None,
            dropped: Arc::new(AtomicBool::new(false)),
        };
        let _turn = inner.turn.lock().await;
        if inner.stopped_since(start) {
            return Ok(());
        }
        let job = inner.player.begin();
        guard.job = Some(job);
        let (work, text, dropped) = (inner.clone(), text.to_string(), guard.dropped.clone());
        let maker = tokio::task::spawn_blocking(move || -> Result<()> {
            let wanted = || !work.stopped_since(start) && !dropped.load(Ordering::SeqCst);
            // A piece of a sentence, said early to answer sooner, need not end low.
            let speeds = if text.trim_end().ends_with([',', ';', ':']) {
                &SPEEDS[..1]
            } else {
                &SPEEDS[..]
            };
            for s in work.sentences(&text) {
                // Two sentences ahead is enough; more would be wasted when someone says stop.
                while work.player.waiting() >= 2 && wanted() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let Some(clip) = work.make(&s, speeds, &wanted)? else {
                    return Ok(());
                };
                if !wanted() || !work.player.push(job, clip) {
                    return Ok(());
                }
            }
            work.player.complete(job);
            Ok(())
        });
        // `stop` between the check above and `begin` would otherwise be missed.
        if inner.stopped_since(start) {
            inner.player.cancel(job);
        }
        let played = inner.player.wait(job);
        tokio::pin!(played);
        tokio::select! {
            r = &mut played => r,
            made = maker => {
                drop(hurry); // all of it is made: the next text may be prepared
                if let Err(e) = made.context("The voice stopped unexpectedly. Please try again.")? {
                    // What was already queued is still heard to its end.
                    inner.player.complete(job);
                    played.await?;
                    return Err(e);
                }
                played.await
            }
        }
    }

    /// Silence within about 30 ms. Everything waiting to be said is dropped.
    pub fn stop(&self) {
        self.inner.stops.fetch_add(1, Ordering::SeqCst);
        self.inner.player.stop();
    }

    /// Go quiet within 10 ms and keep the place. [`Voice::resume`] goes on from there,
    /// [`Voice::stop`] drops the rest. A forgotten pause ends by itself.
    pub fn pause(&self) {
        self.inner.player.pause();
    }

    pub fn resume(&self) {
        self.inner.player.resume();
    }

    /// True from the call to [`Voice::say`] until the last word was heard or it was stopped.
    pub fn is_speaking(&self) -> bool {
        let now = self.inner.stops.load(Ordering::SeqCst);
        lock(&self.inner.active).contains(&now)
    }

    /// Smoothed loudness (0 to 1) of what is being heard right now, for the animation. It does
    /// not depend on the volume setting.
    pub fn level(&self) -> f32 {
        self.inner.player.level()
    }

    /// Teach a pronunciation: `word` as written, `sounds_like` in plain spelling ("zor blex").
    /// An empty `sounds_like` forgets the word again.
    pub fn say_as(&self, word: &str, sounds_like: &str) {
        let word = word.trim();
        if word.is_empty() {
            return;
        }
        let mut list = lock(&self.inner.say_as);
        list.retain(|(w, _)| w.to_lowercase() != word.to_lowercase());
        if !sounds_like.trim().is_empty() {
            list.push((word.to_string(), sounds_like.trim().to_string()));
            // Longer entries first, so a phrase wins over a word inside it.
            list.sort_by_key(|(w, _)| std::cmp::Reverse(w.chars().count()));
        }
    }
}

/// Counts someone who waits for speech.
struct Asking<'a>(&'a AtomicU32);

impl<'a> Asking<'a> {
    fn new(n: &'a AtomicU32) -> Self {
        n.fetch_add(1, Ordering::SeqCst);
        Self(n)
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One `say` in progress; dropping it (also by dropping the future) cleans up.
struct Speech<'a> {
    inner: &'a Arc<Inner>,
    start: u64,
    job: Option<u64>,
    dropped: Arc<AtomicBool>,
}

impl Drop for Speech<'_> {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        if let Some(job) = self.job {
            self.inner.player.cancel(job);
        }
        let mut a = lock(&self.inner.active);
        if let Some(i) = a.iter().position(|s| *s == self.start) {
            a.swap_remove(i);
        }
    }
}

#[cfg(feature = "engine")]
fn load_engine(pack: &VoicePack) -> Result<Box<dyn Engine>> {
    Ok(Box::new(engine::kokoro::Kokoro::load(pack)?))
}

#[cfg(not(feature = "engine"))]
fn load_engine(_: &VoicePack) -> Result<Box<dyn Engine>> {
    anyhow::bail!("This build of the app has no voice. Please install the full version.")
}

#[async_trait::async_trait]
impl veilrig_core::audio::Tts for Voice {
    fn name(&self) -> &str {
        "jv-voice"
    }

    async fn speak(&self, text: &str) -> veilrig_core::Result<()> {
        self.say(text)
            .await
            .map_err(|e| veilrig_core::Error::platform(e.to_string()))
    }

    fn pause(&self) {
        Voice::pause(self);
    }

    fn resume(&self) {
        Voice::resume(self);
    }

    fn stop(&self) {
        Voice::stop(self);
    }

    fn take_played(&self, out: &mut Vec<veilrig_core::playback::Played>) -> bool {
        self.inner.player.take_measured(out);
        true
    }
}

#[cfg(test)]
mod tests;
