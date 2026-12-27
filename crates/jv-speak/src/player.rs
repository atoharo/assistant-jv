//! Playback. A [`Mixer`] turns queued speech into whatever the loudspeaker wants (sample rate,
//! channels); a small thread keeps the output device open while there is something to say.
//!
//! macOS and Windows use the native audio system through `cpal`. On Linux the sound goes to a
//! system player, so no audio headers are needed to build; without one it plays into nothing at
//! the normal pace.

use anyhow::{Result, anyhow};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use veilrig_core::playback::{HOP, LevelMeter, MAX_HOLD, Played};

const VOICE_RATE: f64 = crate::dsp::RATE as f64;
/// How long a stopped sentence takes to fade out.
const FADE_S: f32 = 0.015;
/// How long going quiet for a pause takes.
const HUSH_S: f32 = 0.008;
/// Measurements kept for whoever compares them with the microphone (3 s).
const MEASURED: usize = 300;
/// The device is given back after this much quiet.
const LINGER: Duration = Duration::from_secs(3);

pub(crate) type Clip = Arc<Vec<f32>>;

/// Band-limited interpolation between the voice's rate and the device's.
pub(crate) struct Resampler {
    rate: u32,
    half: usize,
    /// `PHASES + 1` rows of `2 * half` weights.
    rows: Vec<f32>,
}

const PHASES: usize = 256;

impl Resampler {
    pub fn new(rate: u32) -> Self {
        // For a device slower than the voice the filter gets lower and longer.
        let cut = (rate as f64 / VOICE_RATE).min(1.0) * 0.94;
        let half = (16.0 / cut).ceil() as usize;
        let mut rows = Vec::with_capacity((PHASES + 1) * 2 * half);
        for p in 0..=PHASES {
            let at = p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..2 * half)
                .map(|k| {
                    let t = k as f64 - (half as f64 - 1.0) - at;
                    let x = std::f64::consts::PI * t * cut;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let w = (t / half as f64).clamp(-1.0, 1.0) * std::f64::consts::PI;
                    sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
                })
                .collect();
            let sum: f64 = row.iter().sum();
            rows.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self { rate, half, rows }
    }

    /// The value of `x` at `pos` (in samples); outside `x` is silence.
    pub fn at(&self, x: &[f32], pos: f64) -> f32 {
        let whole = pos.floor();
        let phase = (pos - whole) * PHASES as f64;
        let (p, f) = (phase as usize, phase.fract() as f32);
        let n = 2 * self.half;
        let (a, b) = (
            &self.rows[p * n..][..n],
            &self.rows[(p + 1).min(PHASES) * n..][..n],
        );
        let first = whole as isize - (self.half as isize - 1);
        let sum = |x: &[f32], a: &[f32], b: &[f32]| -> f32 {
            x.iter()
                .zip(a.iter().zip(b))
                .map(|(s, (a, b))| s * (a + (b - a) * f))
                .sum()
        };
        if first >= 0 && first as usize + n <= x.len() {
            sum(&x[first as usize..first as usize + n], a, b)
        } else {
            let skip = (-first).max(0) as usize;
            let start = first.max(0) as usize;
            if skip >= n || start >= x.len() {
                return 0.0;
            }
            sum(&x[start..], &a[skip..], &b[skip..])
        }
    }
}

struct Playing {
    clip: Clip,
    pos: f64,
}

/// What the current speech (one `say`) looks like from the player.
#[derive(Clone, Debug, PartialEq)]
enum End {
    Finished,
    Stopped,
    Failed(String),
}

pub(crate) struct Mixer {
    resampler: Resampler,
    now: Option<Playing>,
    queue: VecDeque<Clip>,
    /// A stopped sentence on its way out, and its gain.
    dying: Option<(Playing, f32)>,
    volume: f32,
    volume_now: f32,
    level: f32,
    rendered: Instant,
    /// Quiet since, with the place kept.
    paused: Option<Instant>,
    /// 1.0 while speaking, 0.0 once a pause has gone quiet.
    hush: f32,
    meter: LevelMeter,
    /// When the next measured piece leaves; an even clock, although blocks come unevenly.
    due: Option<Instant>,
    measured: VecDeque<Played>,
    /// The running job and whether all of it has been queued.
    job: u64,
    running: bool,
    complete: bool,
    ended: watch::Sender<(u64, End)>,
}

impl Mixer {
    fn new() -> Self {
        Self {
            resampler: Resampler::new(48_000),
            now: None,
            queue: VecDeque::new(),
            dying: None,
            volume: 1.0,
            volume_now: 1.0,
            level: 0.0,
            rendered: Instant::now(),
            paused: None,
            hush: 1.0,
            meter: LevelMeter::new(48_000),
            due: None,
            measured: VecDeque::with_capacity(MEASURED + 1),
            job: 0,
            running: false,
            complete: false,
            ended: watch::Sender::new((0, End::Finished)),
        }
    }

    fn finish(&mut self, how: End) {
        if self.running {
            self.running = false;
            self.complete = false;
            self.ended.send_replace((self.job, how));
        }
    }

    fn stop(&mut self, how: End) {
        self.queue.clear();
        if let Some(p) = self.now.take() {
            // What is already quiet makes no sound on its way out.
            if self.hush > 0.0 {
                self.dying = Some((p, self.hush));
            }
        }
        self.finish(how);
    }

    /// Note how loud each pitch range is in what leaves for the loudspeaker.
    fn measure(&mut self, s: f32, now: Instant) {
        let Some(levels) = self.meter.push(s) else {
            return;
        };
        let t = match self.due {
            // Blocks are asked for early or late; the sound itself is even. A long wait is a gap.
            Some(due) if now <= due + Duration::from_millis(40) => {
                due + now.saturating_duration_since(due) / 200
            }
            _ => now,
        };
        self.due = Some(t + HOP);
        if self.measured.len() >= MEASURED {
            self.measured.pop_front();
        }
        self.measured.push_back((t, levels));
    }

    fn has_sound(&self) -> bool {
        self.now.is_some() || self.dying.is_some() || !self.queue.is_empty()
    }

    /// Fill one device block (interleaved). Runs on the audio thread: no waiting, no files.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        let step = VOICE_RATE / self.resampler.rate as f64;
        let fade = 1.0 / (FADE_S * self.resampler.rate as f32);
        let glide = 1.0 / (0.01 * self.resampler.rate as f32);
        let hush = 1.0 / (HUSH_S * self.resampler.rate as f32);
        let mut energy = 0f32;
        let now = Instant::now();
        if self.meter.rate() != self.resampler.rate.max(1_000) {
            self.meter = LevelMeter::new(self.resampler.rate);
        }
        if self.paused.is_some_and(|t| t.elapsed() >= MAX_HOLD) {
            self.paused = None; // whoever paused him has gone
        }
        for frame in out.chunks_mut(channels) {
            let mut s = 0.0;
            self.hush = if self.paused.is_some() {
                (self.hush - hush).max(0.0)
            } else {
                (self.hush + hush).min(1.0)
            };
            let held = self.paused.is_some() && self.hush == 0.0;
            if self.now.is_none() && !held {
                self.now = self
                    .queue
                    .pop_front()
                    .map(|clip| Playing { clip, pos: 0.0 });
            }
            if let Some(p) = self.now.as_mut().filter(|_| !held) {
                s = self.resampler.at(&p.clip, p.pos) * self.hush;
                p.pos += step;
                let over = p.pos - p.clip.len() as f64;
                if over >= 0.0 {
                    self.now = self
                        .queue
                        .pop_front()
                        .map(|clip| Playing { clip, pos: over });
                }
            }
            if let Some((p, gain)) = &mut self.dying {
                s += self.resampler.at(&p.clip, p.pos) * *gain;
                p.pos += step;
                *gain -= fade;
                if *gain <= 0.0 {
                    self.dying = None;
                }
            }
            energy += s * s;
            self.volume_now += (self.volume - self.volume_now).clamp(-glide, glide);
            let v = (s * self.volume_now).clamp(-1.0, 1.0);
            self.measure(v, now);
            for (c, o) in frame.iter_mut().enumerate() {
                // Front left and right; surround speakers stay quiet.
                *o = if c < 2 { v } else { 0.0 };
            }
        }
        let frames = (out.len() / channels).max(1) as f32;
        let loud = ((energy / frames).sqrt() / 0.2).min(1.0).powf(0.6);
        let time = frames / self.resampler.rate as f32;
        let tau = if loud > self.level { 0.015 } else { 0.09 };
        self.level += (loud - self.level) * (1.0 - (-time / tau).exp());
        self.rendered = Instant::now();
        if self.running && self.complete && self.now.is_none() && self.queue.is_empty() {
            self.finish(End::Finished);
        }
    }

    fn level(&self) -> f32 {
        // Nothing asked for sound lately: what was heard is dying away.
        let late = self.rendered.elapsed().as_secs_f32() - 0.1;
        let l = self.level * (-late.max(0.0) / 0.09).exp();
        if l < 0.005 { 0.0 } else { l.min(1.0) }
    }
}

struct Shared {
    mixer: Mutex<Mixer>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Where the sound goes.
#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Output {
    Device,
    /// Nowhere, at the normal pace; every rendered sample (48 kHz mono) is kept for tests.
    Record(Arc<Mutex<Vec<f32>>>),
    /// A device that never opens.
    Broken,
}

/// An open output; dropping it closes the device.
type Open = Box<dyn std::any::Any>;

pub(crate) struct Player {
    shared: Arc<Shared>,
    quit: Arc<std::sync::atomic::AtomicBool>,
}

impl Player {
    pub fn new(output: Output) -> Self {
        let shared = Arc::new(Shared {
            mixer: Mutex::new(Mixer::new()),
            wake: Condvar::new(),
        });
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (s, q) = (shared.clone(), quit.clone());
        if let Err(e) = std::thread::Builder::new()
            .name("jv-player".into())
            .spawn(move || keep_open(&s, &q, &output))
        {
            tracing::error!("cannot start the player: {e}");
        }
        Self { shared, quit }
    }

    /// Start a new stretch of speech; returns its number.
    pub fn begin(&self) -> u64 {
        let mut m = self.shared.lock();
        m.stop(End::Stopped);
        m.job += 1;
        m.running = true;
        m.complete = false;
        m.job
    }

    /// Queue more of `job`. False when the job is over (stopped or failed).
    pub fn push(&self, job: u64, clip: Clip) -> bool {
        let mut m = self.shared.lock();
        if !m.running || m.job != job {
            return false;
        }
        if !clip.is_empty() {
            m.queue.push_back(clip);
        }
        self.shared.wake.notify_all();
        true
    }

    /// Everything of `job` has been queued.
    pub fn complete(&self, job: u64) {
        let mut m = self.shared.lock();
        if m.running && m.job == job {
            m.complete = true;
            if !m.has_sound() {
                m.finish(End::Finished);
            }
        }
    }

    /// Clips not started yet.
    pub fn waiting(&self) -> usize {
        self.shared.lock().queue.len()
    }

    /// Silence, now (with a short fade).
    pub fn stop(&self) {
        let mut m = self.shared.lock();
        m.stop(End::Stopped);
        m.paused = None;
    }

    /// Go quiet and keep the place. What is queued or begun meanwhile waits as well.
    pub fn pause(&self) {
        let mut m = self.shared.lock();
        m.paused.get_or_insert_with(Instant::now);
        if m.now.is_none() {
            m.hush = 0.0; // nothing to fade out: what comes waits from its first sample
        }
    }

    pub fn resume(&self) {
        self.shared.lock().paused = None;
    }

    /// How loud each pitch range was in what has been played since the last call.
    pub fn take_measured(&self, out: &mut Vec<Played>) {
        out.extend(self.shared.lock().measured.drain(..));
    }

    /// Stop `job` only, if it is still the one running.
    pub fn cancel(&self, job: u64) {
        let mut m = self.shared.lock();
        if m.job == job && m.running {
            m.stop(End::Stopped);
        }
    }

    pub async fn wait(&self, job: u64) -> Result<()> {
        let mut rx = self.shared.lock().ended.subscribe();
        let end = rx
            .wait_for(|(j, _)| *j >= job)
            .await
            .map_err(|_| anyhow!("The voice was closed."))?
            .clone();
        match end {
            (j, End::Failed(m)) if j == job => Err(anyhow!(m)),
            _ => Ok(()),
        }
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.lock().volume = v;
    }

    pub fn level(&self) -> f32 {
        self.shared.lock().level()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.quit.store(true, std::sync::atomic::Ordering::SeqCst);
        self.shared.lock().stop(End::Stopped);
        self.shared.wake.notify_all();
    }
}

/// The device thread: opens the output when there is something to play, opens it again when the
/// device went away in the middle, and closes it after a quiet while.
fn keep_open(shared: &Arc<Shared>, quit: &std::sync::atomic::AtomicBool, output: &Output) {
    let quitting = || quit.load(std::sync::atomic::Ordering::SeqCst);
    let mut open: Option<(Open, Arc<std::sync::atomic::AtomicBool>)> = None;
    let mut failures = 0;
    let mut quiet_since = Instant::now();
    while !quitting() {
        let busy = {
            let m = shared.lock();
            if m.has_sound() || m.running && open.is_some() {
                true
            } else {
                // Woken by the next clip; the timeout only matters for closing the device.
                let wait = if open.is_some() {
                    Duration::from_millis(200)
                } else {
                    Duration::from_secs(5)
                };
                let (m, _) = shared
                    .wake
                    .wait_timeout_while(m, wait, |m| !m.has_sound() && !quitting())
                    .unwrap_or_else(|e| e.into_inner());
                m.has_sound()
            }
        };
        if !busy {
            if quiet_since.elapsed() > LINGER {
                open = None;
            }
            continue;
        }
        quiet_since = Instant::now();
        if open
            .as_ref()
            .is_some_and(|(_, lost)| lost.load(std::sync::atomic::Ordering::SeqCst))
        {
            tracing::info!("the sound device went away; looking for another");
            open = None;
        }
        if open.is_none() {
            let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
            match open_output(shared, &lost, output) {
                Ok(o) => {
                    open = Some((o, lost));
                    failures = 0;
                }
                Err(e) => {
                    failures += 1;
                    tracing::debug!("no sound output yet: {e:#}");
                    if failures >= 5 {
                        failures = 0;
                        shared.lock().stop(End::Failed(
                            "No speaker or headphones were found. Connect one, or choose it in your computer's sound settings, and try again.".into(),
                        ));
                        shared.lock().dying = None;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                    continue;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open_output(
    shared: &Arc<Shared>,
    lost: &Arc<std::sync::atomic::AtomicBool>,
    output: &Output,
) -> Result<Open> {
    match output {
        Output::Device => device::open(shared, lost),
        Output::Record(tape) => {
            let tape = tape.clone();
            Ok(clocked(shared, lost, move |b| {
                tape.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(b);
                Ok(())
            }))
        }
        Output::Broken => Err(anyhow!("no device")),
    }
}

/// Renders 48 kHz mono in 10 ms steps at the pace of the clock, 30 ms ahead at most.
fn clocked(
    shared: &Arc<Shared>,
    lost: &Arc<std::sync::atomic::AtomicBool>,
    mut sink: impl FnMut(&[f32]) -> std::io::Result<()> + Send + 'static,
) -> Open {
    struct Guard(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    const RATE: u32 = 48_000;
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    shared.lock().resampler = Resampler::new(RATE);
    let (shared, lost, stop) = (shared.clone(), lost.clone(), closed.clone());
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut block = vec![0f32; RATE as usize / 100];
        let mut blocks = 0u32;
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            shared.lock().render(&mut block, 1);
            if sink(&block).is_err() {
                lost.store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            blocks += 1;
            let due = Duration::from_millis(10) * blocks;
            let ahead = due.saturating_sub(start.elapsed());
            std::thread::sleep(
                ahead
                    .saturating_sub(Duration::from_millis(30))
                    .min(Duration::from_millis(50)),
            );
        }
    });
    Box::new(Guard(closed))
}

#[cfg(target_os = "linux")]
mod device {
    use super::*;
    use std::io::Write;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicBool;

    const PLAYERS: &[&[&str]] = &[
        &[
            "paplay",
            "--raw",
            "--rate=48000",
            "--format=s16le",
            "--channels=1",
            "--latency-msec=40",
        ],
        &[
            "aplay",
            "-q",
            "-t",
            "raw",
            "-f",
            "S16_LE",
            "-r",
            "48000",
            "-c",
            "1",
            "--buffer-time=60000",
        ],
    ];

    struct Running(Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub fn open(shared: &Arc<Shared>, lost: &Arc<AtomicBool>) -> Result<Open> {
        let child = PLAYERS.iter().find_map(|p| {
            Command::new(p[0])
                .args(&p[1..])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        });
        let Some(child) = child else {
            tracing::warn!("no audio player (paplay or aplay) found: speaking without sound");
            return Ok(clocked(shared, lost, |_| Ok(())));
        };
        let mut child = Running(child);
        let mut bytes = vec![];
        Ok(clocked(shared, lost, move |block| {
            bytes.clear();
            for s in block {
                bytes.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
            }
            child
                .0
                .stdin
                .as_mut()
                .ok_or(std::io::ErrorKind::BrokenPipe)?
                .write_all(&bytes)
        }))
    }
}

#[cfg(not(target_os = "linux"))]
mod device {
    use super::*;
    use anyhow::Context;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{Error, ErrorKind, FromSample, I24, SampleFormat, SizedSample, StreamConfig};
    use std::sync::atomic::{AtomicBool, Ordering};

    pub fn open(shared: &Arc<Shared>, lost: &Arc<AtomicBool>) -> Result<Open> {
        let device = cpal::default_host()
            .default_output_device()
            .context("no output device")?;
        let config = device.default_output_config()?;
        let format = config.sample_format();
        let config = config.config();
        if config.channels == 0 || config.sample_rate == 0 {
            return Err(anyhow!("the output device reports no format"));
        }
        let filter = Resampler::new(config.sample_rate);
        shared.lock().resampler = filter;
        let stream = match format {
            SampleFormat::F32 => run::<f32>(&device, config, shared, lost),
            SampleFormat::F64 => run::<f64>(&device, config, shared, lost),
            SampleFormat::I8 => run::<i8>(&device, config, shared, lost),
            SampleFormat::I16 => run::<i16>(&device, config, shared, lost),
            SampleFormat::I24 => run::<I24>(&device, config, shared, lost),
            SampleFormat::I32 => run::<i32>(&device, config, shared, lost),
            SampleFormat::U8 => run::<u8>(&device, config, shared, lost),
            SampleFormat::U16 => run::<u16>(&device, config, shared, lost),
            SampleFormat::U32 => run::<u32>(&device, config, shared, lost),
            other => Err(anyhow!("the output device wants {other} samples")),
        }?;
        stream.play()?;
        Ok(Box::new(stream))
    }

    fn run<T: SizedSample + FromSample<f32> + Send + 'static>(
        device: &cpal::Device,
        config: StreamConfig,
        shared: &Arc<Shared>,
        lost: &Arc<AtomicBool>,
    ) -> Result<cpal::Stream> {
        let (shared, lost) = (shared.clone(), lost.clone());
        let channels = config.channels as usize;
        let mut block: Vec<f32> = vec![0.0; 8192 * channels];
        Ok(device.build_output_stream(
            config,
            move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
                if block.len() < out.len() {
                    block.resize(out.len(), 0.0);
                }
                let b = &mut block[..out.len()];
                shared.lock().render(b, channels);
                for (o, s) in out.iter_mut().zip(b.iter()) {
                    *o = T::from_sample(*s);
                }
            },
            move |e: Error| match e.kind() {
                // The system moved the sound by itself, or a hiccup: carry on.
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {}
                _ => lost.store(true, Ordering::SeqCst),
            },
            None,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, secs: f32) -> Clip {
        Arc::new(
            (0..(secs * 24_000.0) as usize)
                .map(|i| 0.3 * (std::f32::consts::TAU * hz * i as f32 / 24_000.0).sin())
                .collect(),
        )
    }

    fn mixer(rate: u32, clips: Vec<Clip>) -> Mixer {
        let mut m = Mixer::new();
        m.resampler = Resampler::new(rate);
        m.queue.extend(clips);
        m
    }

    #[test]
    fn any_device_rate_and_channel_count() {
        for (rate, channels) in [
            (8_000, 1),
            (16_000, 1),
            (24_000, 2),
            (44_100, 2),
            (48_000, 2),
            (96_000, 6),
            (192_000, 8),
        ] {
            let mut m = mixer(rate, vec![sine(700.0, 0.5)]);
            let mut out = vec![0f32; rate as usize / 2 * channels];
            for b in out.chunks_mut(480 * channels) {
                m.render(b, channels);
            }
            // The same tone, clean: compare with an ideal one away from the edges.
            let mut worst = 0f32;
            for (i, f) in out.chunks(channels).enumerate().skip(rate as usize / 50) {
                if i > rate as usize * 48 / 100 {
                    break;
                }
                let want = 0.3 * (std::f32::consts::TAU * 700.0 * i as f32 / rate as f32).sin();
                worst = worst.max((f[0] - want).abs());
                assert_eq!(f[0], f[channels.min(2) - 1], "left and right are equal");
                assert!(f.iter().skip(2).all(|s| *s == 0.0));
            }
            assert!(worst < 0.003, "{rate} Hz: off by {worst}");
            // Rounding may leave the clip a sample short of its end.
            m.render(&mut out[..2 * channels], channels);
            assert!(!m.has_sound());
        }
    }

    #[test]
    fn sentences_join_without_a_seam() {
        let whole = sine(500.0, 0.4);
        let (a, b) = whole.split_at(4800);
        // Clips are only ever cut in silence, so test the clock: no sample lost or added.
        let mut m = mixer(48_000, vec![Arc::new(a.to_vec()), Arc::new(b.to_vec())]);
        let mut out = vec![0f32; 19_200];
        m.render(&mut out, 1);
        assert!(!m.has_sound());
        let at = |i: usize| 0.3 * (std::f32::consts::TAU * 500.0 * i as f32 / 48_000.0).sin();
        for (i, s) in out.iter().enumerate().take(19_000).skip(12_000) {
            assert!((s - at(i)).abs() < 0.003, "sample {i}");
        }
    }

    #[test]
    fn stop_fades_within_30_ms_without_a_click() {
        let mut m = mixer(48_000, vec![sine(200.0, 2.0), sine(200.0, 2.0)]);
        m.running = true;
        let mut out = vec![0f32; 4800];
        m.render(&mut out, 1);
        let before = *out.last().unwrap();
        m.stop(End::Stopped);
        let mut after = vec![0f32; 2400];
        m.render(&mut after, 1);
        assert!(after[720..].iter().all(|s| *s == 0.0), "silent after 15 ms");
        let mut last = before;
        for s in &after {
            assert!((s - last).abs() < 0.02, "a jump of {}", (s - last).abs());
            last = *s;
        }
        assert!(!m.has_sound() && !m.running);
        assert_eq!(m.ended.borrow().1, End::Stopped);
    }

    #[test]
    fn a_pause_keeps_the_place_and_never_lasts_for_ever() {
        let clip = sine(200.0, 1.0);
        let mut whole = vec![0f32; 48_000];
        mixer(48_000, vec![clip.clone()]).render(&mut whole, 1);
        let mut m = mixer(48_000, vec![clip.clone(), clip]);
        m.running = true;
        let mut b = vec![0f32; 4800];
        m.render(&mut b, 1);
        m.paused = Some(Instant::now());
        m.render(&mut b, 1);
        assert!(b[480..].iter().all(|s| *s == 0.0), "quiet within 10 ms");
        m.render(&mut b, 1);
        assert!(b.iter().all(|s| *s == 0.0) && m.running && m.has_sound());
        m.paused = None;
        m.render(&mut b, 1);
        // On from where it went quiet (384 samples), after a short fade in.
        for (i, s) in b.iter().enumerate().skip(500) {
            assert!((s - whole[4800 + 384 + i]).abs() < 0.01, "sample {i}");
        }
        assert!(b.windows(2).all(|w| (w[1] - w[0]).abs() < 0.02), "no click");
        // Stopped while quiet: not even the fade is heard.
        m.paused = Some(Instant::now());
        m.render(&mut b, 1);
        m.stop(End::Stopped);
        assert!(!m.has_sound() && !m.running);
        // Forgotten: he goes on by himself.
        let mut m = mixer(48_000, vec![sine(200.0, 1.0)]);
        m.paused = Instant::now().checked_sub(MAX_HOLD);
        m.render(&mut b, 1);
        assert!(m.paused.is_none() && b.iter().any(|s| s.abs() > 0.1));
        // What was played is measured, evenly spaced, and silence measures nothing.
        let t: Vec<Played> = m.measured.drain(..).collect();
        assert_eq!(t.len(), 10);
        assert!(t.windows(2).all(|w| w[1].0 - w[0].0 >= HOP));
        assert!(t[5].1.iter().any(|l| *l > 1e-3));
    }

    #[tokio::test]
    async fn a_new_text_waits_for_the_end_of_the_pause_and_stop_ends_it() {
        let tape = Arc::new(Mutex::new(vec![]));
        let p = Player::new(Output::Record(tape.clone()));
        p.pause();
        let job = p.begin();
        assert!(p.push(job, sine(300.0, 0.2)));
        p.complete(job);
        let wait = Duration::from_millis(500);
        assert!(tokio::time::timeout(wait, p.wait(job)).await.is_err());
        assert!(tape.lock().unwrap().iter().all(|s| *s == 0.0));
        p.resume();
        tokio::time::timeout(Duration::from_secs(5), p.wait(job))
            .await
            .unwrap()
            .unwrap();
        assert!(tape.lock().unwrap().iter().any(|s| s.abs() > 0.2));
        p.pause();
        let job = p.begin();
        p.push(job, sine(300.0, 0.2));
        p.stop();
        p.wait(job).await.unwrap();
        assert!(p.shared.lock().paused.is_none(), "the next text is heard");
    }

    #[test]
    fn level_follows_what_is_heard() {
        let mut m = mixer(48_000, vec![sine(300.0, 0.5), Arc::new(vec![0.0; 24_000])]);
        assert_eq!(m.level(), 0.0);
        let mut b = vec![0f32; 480];
        let mut seen = vec![];
        for _ in 0..100 {
            m.render(&mut b, 1);
            seen.push(m.level());
        }
        assert!(
            seen[20] > 0.6 && seen[45] <= 1.0,
            "loud while speaking: {}",
            seen[20]
        );
        assert!(
            seen[..10].windows(2).all(|w| w[1] >= w[0]),
            "rises smoothly"
        );
        assert_eq!(seen[99], 0.0, "gone after half a second of silence");
        assert!(seen[52] > 0.05, "falls softly, not at once");
    }

    #[test]
    fn volume_changes_glide() {
        let mut m = mixer(48_000, vec![sine(100.0, 1.0)]);
        let mut b = vec![0f32; 4800];
        m.render(&mut b, 1);
        m.volume = 0.0;
        m.render(&mut b, 1);
        assert!(b[600..].iter().all(|s| *s == 0.0));
        assert!(b.windows(2).all(|w| (w[1] - w[0]).abs() < 0.02));
        assert!(m.level() > 0.3, "the animation still moves when muted");
    }

    #[tokio::test]
    async fn jobs_finish_stop_and_fail() {
        let tape = Arc::new(Mutex::new(vec![]));
        let p = Player::new(Output::Record(tape.clone()));
        let job = p.begin();
        assert!(p.push(job, sine(300.0, 0.2)));
        p.complete(job);
        let t = Instant::now();
        p.wait(job).await.unwrap();
        assert!(
            t.elapsed() > Duration::from_millis(120),
            "waits for the sound to end"
        );
        assert!(tape.lock().unwrap().iter().any(|s| s.abs() > 0.2));
        // Stopped: the waiter returns at once and late clips are refused.
        let job = p.begin();
        assert!(p.push(job, sine(300.0, 5.0)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        p.stop();
        tokio::time::timeout(Duration::from_millis(50), p.wait(job))
            .await
            .unwrap()
            .unwrap();
        assert!(!p.push(job, sine(300.0, 1.0)));
        // Nothing to say ends at once.
        let job = p.begin();
        p.complete(job);
        p.wait(job).await.unwrap();

        let p = Player::new(Output::Broken);
        let job = p.begin();
        p.push(job, sine(300.0, 0.2));
        p.complete(job);
        let e = tokio::time::timeout(Duration::from_secs(5), p.wait(job))
            .await
            .unwrap()
            .unwrap_err();
        assert!(e.to_string().contains("No speaker"), "{e}");
    }
}
