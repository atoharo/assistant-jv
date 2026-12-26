//! Microphone capture.
//!
//! Linux records through a system recorder process (`arecord` / `parecord`), which needs no native
//! build dependencies, so Veilrig stays a pure `cargo build` there. Windows and macOS use the
//! operating system's audio API directly (through `cpal`), because they ship no such program.
//! `voice.mic_command` replaces either with your own command on every system.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, mpsc as std_mpsc};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use veilrig_core::audio::SAMPLE_RATE;
use veilrig_core::{Error, Result};

/// What the microphone is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum MicState {
    #[default]
    Running = 0,
    /// Closed by [`Mic::mute`]: the device is released and the system's microphone light is off.
    Muted = 1,
    /// Unplugged or changed: being opened again.
    Reconnecting = 2,
    /// Open, but nothing except digital silence for several seconds. On macOS this is what a
    /// refused permission looks like.
    OnlySilence = 3,
    /// Stopped for good.
    Stopped = 4,
}

/// Exact digital silence for this long means there is no real sound coming in.
const DEAD_SILENCE_MS: u64 = 4_000;
/// A device that delivers nothing at all for this long is opened again.
const STALLED_MS: u64 = 4_000;

/// The microphone, open and streaming. Dropping it closes the device.
pub struct Mic {
    ctl: std_mpsc::Sender<Ctl>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Shared {
    /// `f32` bits, 0.0 ..= 1.0.
    level: AtomicU32,
    state: AtomicU8,
    muted: AtomicBool,
    /// Milliseconds since `started` when the last chunk arrived.
    last_chunk: AtomicU64,
    started: Instant,
}

impl Shared {
    fn set_state(&self, s: MicState) {
        self.state.store(s as u8, Ordering::SeqCst);
        if s != MicState::Running {
            self.level.store(0f32.to_bits(), Ordering::Relaxed);
        }
    }
    fn state(&self) -> MicState {
        match self.state.load(Ordering::SeqCst) {
            0 => MicState::Running,
            1 => MicState::Muted,
            2 => MicState::Reconnecting,
            3 => MicState::OnlySilence,
            _ => MicState::Stopped,
        }
    }
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

enum Ctl {
    Mute(bool, std_mpsc::Sender<()>),
    Stop,
    /// The stream with this number ended by itself.
    Ended(u64),
}

/// An open device. Dropping it must release the device.
trait Device: Send {
    /// The system reported that this device is gone.
    fn dead(&self) -> bool {
        false
    }
}

type Chunks = mpsc::UnboundedReceiver<Vec<i16>>;

/// Opens the microphone; called again after an unmute or a lost device.
trait Opener: Send {
    fn open(&mut self) -> Result<(Box<dyn Device>, Chunks)>;
    /// The device that would be opened now, if the system says. A change means: open again.
    fn device(&self) -> Option<String> {
        None
    }
    /// Open again when the stream ends by itself? A recorder command that ends is simply done.
    fn reopens(&self) -> bool;
}

struct Recorder(Child);

impl Device for Recorder {}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct CommandOpener(Vec<String>);

impl Opener for CommandOpener {
    fn open(&mut self) -> Result<(Box<dyn Device>, Chunks)> {
        let (child, rx) = record_with(&self.0)?;
        Ok((Box::new(Recorder(child)), rx))
    }
    fn reopens(&self) -> bool {
        false
    }
}

#[cfg(not(target_os = "linux"))]
struct NativeOpener;

#[cfg(not(target_os = "linux"))]
impl Opener for NativeOpener {
    fn open(&mut self) -> Result<(Box<dyn Device>, Chunks)> {
        let (tx, rx) = mpsc::unbounded_channel();
        Ok((Box::new(native::Capture::start(tx)?), rx))
    }
    fn device(&self) -> Option<String> {
        native::default_input_name()
    }
    fn reopens(&self) -> bool {
        true
    }
}

/// Turns loudness into a calm 0..1 value for an animation: quick to rise, slow to fall.
#[derive(Default)]
struct Meter(f32);

impl Meter {
    fn push(&mut self, samples: &[i16]) -> f32 {
        let power =
            samples.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / samples.len().max(1) as f32;
        let db = 20.0 * (power.sqrt() / 32768.0).max(1e-6).log10();
        // A quiet room is about -55 dB, loud speech close to the microphone about -12 dB.
        let now = ((db + 55.0) / 43.0).clamp(0.0, 1.0);
        let speed = if now > self.0 { 0.45 } else { 0.10 };
        self.0 += (now - self.0) * speed;
        self.0
    }
}

/// Forward one stream until it ends or is replaced.
fn pump(
    mut from: Chunks,
    to: mpsc::UnboundedSender<Vec<i16>>,
    shared: Arc<Shared>,
    number: u64,
    current: Arc<AtomicU64>,
    ctl: std_mpsc::Sender<Ctl>,
) {
    let mut meter = Meter::default();
    let mut zeros = 0u64;
    while let Some(chunk) = from.blocking_recv() {
        if current.load(Ordering::SeqCst) != number || shared.muted.load(Ordering::SeqCst) {
            return; // muted or replaced: what is still in the pipe is thrown away
        }
        shared.last_chunk.store(shared.now_ms(), Ordering::Relaxed);
        if chunk.iter().all(|s| *s == 0) {
            zeros += chunk.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
            if zeros >= DEAD_SILENCE_MS {
                shared.set_state(MicState::OnlySilence);
            }
        } else {
            zeros = 0;
            if shared.state() == MicState::OnlySilence {
                shared.set_state(MicState::Running);
            }
        }
        shared
            .level
            .store(meter.push(&chunk).to_bits(), Ordering::Relaxed);
        if to.send(chunk).is_err() {
            return;
        }
    }
    let _ = ctl.send(Ctl::Ended(number));
}

/// Owns the device: opens, closes and reopens it.
fn supervise(
    mut opener: Box<dyn Opener>,
    first: (Box<dyn Device>, Chunks),
    to: mpsc::UnboundedSender<Vec<i16>>,
    shared: Arc<Shared>,
    ctl_tx: std_mpsc::Sender<Ctl>,
    ctl: std_mpsc::Receiver<Ctl>,
    tick: Duration,
) {
    let current = Arc::new(AtomicU64::new(0));
    let start = |rx: Chunks| {
        let n = current.fetch_add(1, Ordering::SeqCst) + 1;
        shared.last_chunk.store(shared.now_ms(), Ordering::Relaxed);
        let (to, shared, current, ctl_tx) =
            (to.clone(), shared.clone(), current.clone(), ctl_tx.clone());
        let _ = std::thread::Builder::new()
            .name("veilrig-mic-pump".into())
            .spawn(move || pump(rx, to, shared, n, current, ctl_tx));
    };
    let mut name = opener.device();
    let mut device = Some(first.0);
    start(first.1);
    let mut next_try = Instant::now();
    let mut wait = Duration::from_millis(500);
    let mut next_name_check = Instant::now() + 10 * tick;
    loop {
        let mut reopen = false;
        match ctl.recv_timeout(tick) {
            Ok(Ctl::Stop) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Ctl::Mute(on, done)) => {
                if on {
                    current.fetch_add(1, Ordering::SeqCst);
                    device = None; // releases the device
                    shared.set_state(MicState::Muted);
                    let _ = to.send(vec![]); // whatever was half said is over
                } else if device.is_none() {
                    shared.set_state(MicState::Reconnecting);
                    next_try = Instant::now();
                    wait = Duration::from_millis(500);
                }
                let _ = done.send(());
            }
            Ok(Ctl::Ended(n)) if n == current.load(Ordering::SeqCst) => {
                if !opener.reopens() {
                    break;
                }
                reopen = true;
            }
            Ok(Ctl::Ended(_)) | Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        if shared.muted.load(Ordering::SeqCst) {
            continue;
        }
        if device.is_some() && opener.reopens() {
            let quiet = shared
                .now_ms()
                .saturating_sub(shared.last_chunk.load(Ordering::Relaxed));
            reopen |= device.as_ref().is_some_and(|d| d.dead()) || quiet > STALLED_MS;
            if !reopen && Instant::now() >= next_name_check {
                next_name_check = Instant::now() + 10 * tick;
                let now = opener.device();
                if now.is_some() && now != name {
                    reopen = true; // a headset was plugged in, or another input was chosen
                }
            }
        }
        if reopen {
            current.fetch_add(1, Ordering::SeqCst);
            device = None;
            shared.set_state(MicState::Reconnecting);
            let _ = to.send(vec![]);
            next_try = Instant::now();
        }
        if device.is_none() && Instant::now() >= next_try {
            match opener.open() {
                Ok((d, rx)) => {
                    device = Some(d);
                    name = opener.device();
                    shared.set_state(MicState::Running);
                    wait = Duration::from_millis(500);
                    start(rx);
                }
                Err(e) => {
                    tracing::debug!("the microphone is not back yet: {e}");
                    next_try = Instant::now() + wait;
                    wait = (wait * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
    current.fetch_add(1, Ordering::SeqCst);
    drop(device);
    shared.set_state(MicState::Stopped);
}

/// Turns what a sound card delivers (any rate, any channel count, floats) into what the speech
/// code wants: 16 kHz mono signed 16-bit, in chunks of 20 ms. Downsampling averages the input
/// samples that fall into each output sample, which keeps most aliasing out of the speech band.
#[cfg(any(test, not(target_os = "linux")))]
struct Resampler {
    channels: usize,
    ratio: f64,
    phase: f64,
    acc: f64,
    count: f64,
    pending: Vec<i16>,
}

#[cfg(any(test, not(target_os = "linux")))]
impl Resampler {
    fn new(channels: u16, rate: u32) -> Self {
        Self {
            channels: channels.max(1) as usize,
            ratio: f64::from(rate.max(1)) / f64::from(SAMPLE_RATE),
            phase: 0.0,
            acc: 0.0,
            count: 0.0,
            pending: Vec::new(),
        }
    }

    /// Feed interleaved samples in -1.0..=1.0; returns every full 20 ms chunk that is ready.
    fn push(&mut self, interleaved: &[f32]) -> Vec<Vec<i16>> {
        let chunk = SAMPLE_RATE as usize / 50;
        let mut out = vec![];
        for frame in interleaved.chunks_exact(self.channels) {
            let mono = frame.iter().sum::<f32>() / self.channels as f32;
            self.acc += f64::from(mono);
            self.count += 1.0;
            self.phase += 1.0;
            if self.phase >= self.ratio {
                self.phase -= self.ratio;
                let v = (self.acc / self.count).clamp(-1.0, 1.0);
                self.pending.push((v * 32767.0).round() as i16);
                self.acc = 0.0;
                self.count = 0.0;
                if self.pending.len() == chunk {
                    out.push(std::mem::take(&mut self.pending));
                }
            }
        }
        out
    }
}

fn candidates() -> Vec<Vec<String>> {
    let rate = SAMPLE_RATE.to_string();
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    vec![
        v(&[
            "arecord", "-q", "-f", "S16_LE", "-r", &rate, "-c", "1", "-t", "raw",
        ]),
        v(&[
            "parecord",
            "--raw",
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
        ]),
        v(&[
            "parec",
            "--raw",
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
        ]),
    ]
}

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// The recorder command that would be used (for `doctor`).
pub fn detect_recorder(custom: Option<&str>) -> Option<Vec<String>> {
    if let Some(c) = custom {
        let parts: Vec<String> = c.split_whitespace().map(String::from).collect();
        return (!parts.is_empty()).then_some(parts);
    }
    if cfg!(target_os = "linux") {
        candidates().into_iter().find(|c| on_path(&c[0]))
    } else {
        None
    }
}

/// The name of the microphone the operating system would use (Windows and macOS), for `doctor`.
/// `None` on Linux, where a recorder program is used instead, and when there is no microphone.
pub fn native_input_name() -> Option<String> {
    #[cfg(not(target_os = "linux"))]
    {
        native::default_input_name()
    }
    #[cfg(target_os = "linux")]
    {
        None
    }
}

/// Run a recorder program and read its output in 20 ms chunks.
fn record_with(cmd: &[String]) -> Result<(Child, Chunks)> {
    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::platform(format!("cannot start {}: {e}", cmd[0])))?;
    let mut out = child
        .stdout
        .take()
        .ok_or_else(|| Error::platform("recorder has no stdout"))?;
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("veilrig-mic".into())
        .spawn(move || {
            let mut buf = vec![0u8; (SAMPLE_RATE as usize / 50) * 2]; // 20 ms
            let mut filled = 0;
            loop {
                match out.read(&mut buf[filled..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        filled += n;
                        if filled == buf.len() {
                            let chunk = (0..buf.len() / 2)
                                .map(|i| i16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]))
                                .collect();
                            if tx.send(chunk).is_err() {
                                break;
                            }
                            filled = 0;
                        }
                    }
                }
            }
        })
        .map_err(Error::platform)?;
    Ok((child, rx))
}

impl Mic {
    /// Start recording 16 kHz mono s16le and stream ~20 ms chunks to the returned receiver.
    ///
    /// The stream survives [`Mic::mute`] and an unplugged or changed microphone: an *empty* chunk
    /// marks such a gap (whatever was half said before it is over). It ends with [`Mic::stop`].
    pub fn start(custom_command: Option<&str>) -> Result<(Mic, mpsc::UnboundedReceiver<Vec<i16>>)> {
        #[cfg(not(target_os = "linux"))]
        if detect_recorder(custom_command).is_none() {
            return Self::with(Box::new(NativeOpener), Duration::from_millis(200));
        }
        let cmd = detect_recorder(custom_command)
            .ok_or_else(|| Error::Unsupported("no recorder found: install alsa-utils (arecord) or pulseaudio-utils (parecord), or set voice.mic_command".into()))?;
        Self::with(Box::new(CommandOpener(cmd)), Duration::from_millis(200))
    }

    fn with(mut opener: Box<dyn Opener>, tick: Duration) -> Result<(Mic, Chunks)> {
        let first = opener.open()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (ctl, ctl_rx) = std_mpsc::channel();
        let shared = Arc::new(Shared {
            level: AtomicU32::new(0),
            state: AtomicU8::new(0),
            muted: AtomicBool::new(false),
            last_chunk: AtomicU64::new(0),
            started: Instant::now(),
        });
        let (s, c) = (shared.clone(), ctl.clone());
        let thread = std::thread::Builder::new()
            .name("veilrig-mic-owner".into())
            .spawn(move || supervise(opener, first, tx, s, c, ctl_rx, tick))
            .map_err(Error::platform)?;
        Ok((
            Mic {
                ctl,
                shared,
                thread: Some(thread),
            },
            rx,
        ))
    }

    /// How loud it is now, 0.0 ..= 1.0, smoothed for an animation.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    /// What the microphone is doing (see [`MicState`]).
    pub fn state(&self) -> MicState {
        self.shared.state()
    }

    pub fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::SeqCst)
    }

    /// `true` closes the device, not just the ears: when this returns, nothing is recorded any
    /// more and the system's microphone light goes off. `false` opens it again.
    pub fn mute(&self, on: bool) {
        if self.shared.muted.swap(on, Ordering::SeqCst) == on {
            return;
        }
        let (tx, rx) = std_mpsc::channel();
        if self.ctl.send(Ctl::Mute(on, tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
    }

    /// Close the device for good and end the stream.
    pub fn stop(&mut self) {
        let _ = self.ctl.send(Ctl::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Capture through the operating system's audio API (WASAPI on Windows, Core Audio on macOS).
#[cfg(not(target_os = "linux"))]
mod native {
    use super::Resampler;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc as std_mpsc};
    use tokio::sync::mpsc;
    use veilrig_core::{Error, Result};

    pub fn default_input_name() -> Option<String> {
        let device = cpal::default_host().default_input_device()?;
        device.description().ok().map(|d| d.name().to_string())
    }

    /// A running capture. The stream lives on its own thread (streams are not `Send` on every
    /// platform); dropping the sender in `stop` makes that thread end it.
    pub struct Capture {
        stop: Option<std_mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
        dead: Arc<AtomicBool>,
    }

    impl super::Device for Capture {
        fn dead(&self) -> bool {
            self.dead.load(Ordering::SeqCst)
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn build<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        tx: mpsc::UnboundedSender<Vec<i16>>,
        dead: Arc<AtomicBool>,
    ) -> Result<cpal::Stream>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let mut resampler = Resampler::new(config.channels, config.sample_rate);
        let mut floats: Vec<f32> = Vec::new();
        device
            .build_input_stream(
                config,
                move |data: &[T], _: &_| {
                    floats.clear();
                    floats.extend(data.iter().map(|s| f32::from_sample(*s)));
                    for chunk in resampler.push(&floats) {
                        let _ = tx.send(chunk);
                    }
                },
                move |e| {
                    use cpal::ErrorKind::*;
                    if matches!(
                        e.kind(),
                        DeviceNotAvailable | StreamInvalidated | HostUnavailable | PermissionDenied
                    ) {
                        dead.store(true, Ordering::SeqCst);
                    }
                    tracing::warn!("microphone stream: {e}");
                },
                None,
            )
            .map_err(|e| Error::platform(format!("cannot open the microphone: {e}")))
    }

    impl Capture {
        pub fn start(tx: mpsc::UnboundedSender<Vec<i16>>) -> Result<Self> {
            let (ready_tx, ready_rx) = std_mpsc::channel::<std::result::Result<(), String>>();
            let (stop_tx, stop_rx) = std_mpsc::channel::<()>();
            let dead = Arc::new(AtomicBool::new(false));
            let gone = dead.clone();
            let thread = std::thread::Builder::new()
                .name("veilrig-mic".into())
                .spawn(move || {
                    let started = (|| -> std::result::Result<cpal::Stream, String> {
                        let device = cpal::default_host()
                            .default_input_device()
                            .ok_or("no microphone found (check the system sound settings and the microphone permission)")?;
                        let supported = device
                            .default_input_config()
                            .map_err(|e| format!("cannot read the microphone's format: {e}"))?;
                        let format = supported.sample_format();
                        let config: cpal::StreamConfig = supported.into();
                        let stream = match format {
                            SampleFormat::F32 => build::<f32>(&device, config, tx, gone),
                            SampleFormat::I16 => build::<i16>(&device, config, tx, gone),
                            SampleFormat::I32 => build::<i32>(&device, config, tx, gone),
                            SampleFormat::I8 => build::<i8>(&device, config, tx, gone),
                            SampleFormat::U8 => build::<u8>(&device, config, tx, gone),
                            SampleFormat::F64 => build::<f64>(&device, config, tx, gone),
                            SampleFormat::U16 => build::<u16>(&device, config, tx, gone),
                            other => {
                                return Err(format!("unsupported microphone format {other}"))
                            }
                        }
                        .map_err(|e| e.to_string())?;
                        stream
                            .play()
                            .map_err(|e| format!("cannot start the microphone: {e}"))?;
                        Ok(stream)
                    })();
                    match started {
                        Ok(stream) => {
                            let _ = ready_tx.send(Ok(()));
                            // Wait until `stop` drops the sender, then end the stream.
                            let _ = stop_rx.recv();
                            drop(stream);
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                })
                .map_err(Error::platform)?;
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    stop: Some(stop_tx),
                    thread: Some(thread),
                    dead,
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(Error::Unsupported(e))
                }
                Err(_) => Err(Error::platform("the microphone thread ended unexpectedly")),
            }
        }

        pub fn stop(&mut self) {
            self.stop.take();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_command_is_split() {
        assert_eq!(
            detect_recorder(Some("myrec --raw -r 16000")).unwrap(),
            ["myrec", "--raw", "-r", "16000"]
        );
        assert!(detect_recorder(Some("   ")).is_none());
    }

    #[tokio::test]
    async fn streams_chunks_from_any_command() {
        // `head -c` over /dev/zero stands in for a recorder: 1 second of silence.
        let (mut mic, mut rx) = Mic::start(Some("head -c 32000 /dev/zero")).unwrap();
        let mut samples = 0;
        while let Some(c) = rx.recv().await {
            assert_eq!(c.len(), 320);
            samples += c.len();
        }
        assert_eq!(samples, 16_000);
        mic.stop();
    }

    #[test]
    fn missing_recorder_is_a_clear_error() {
        let e = Mic::start(Some("definitely-not-a-recorder-xyz"))
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("cannot start"), "{e}");
    }

    #[test]
    fn resampler_averages_down_to_16k_mono_chunks() {
        // 48 kHz stereo, a constant 0.5 on both channels: 3 input frames per output sample.
        let mut r = Resampler::new(2, 48_000);
        let frames = 48_000 / 50; // 20 ms of input
        let input = vec![0.5f32; frames * 2];
        let chunks = r.push(&input);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len(), 320);
        assert!(
            chunks[0].iter().all(|&v| (v - 16384).abs() <= 1),
            "{:?}",
            &chunks[0][..4]
        );
    }

    #[test]
    fn resampler_keeps_partial_chunks_between_calls() {
        let mut r = Resampler::new(1, 16_000);
        assert!(r.push(&vec![0.0; 100]).is_empty());
        assert!(r.push(&vec![0.0; 100]).is_empty());
        let out = r.push(&vec![0.0; 120]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 320);
    }

    #[test]
    fn resampler_clamps_and_handles_44_1k() {
        let mut r = Resampler::new(1, 44_100);
        let out = r.push(&vec![2.0; 44_100 / 5 + 3]); // a little over 200 ms, over full scale
        assert_eq!(out.len(), 10);
        assert!(out.iter().flatten().all(|&v| v == 32767));
    }

    /// A pretend sound card: counts how often it is opened and whether it is open now.
    #[derive(Default)]
    struct Card {
        opened: AtomicU64,
        open: AtomicBool,
        dead: AtomicBool,
        plugged_out: AtomicBool,
        name: std::sync::Mutex<String>,
        tx: std::sync::Mutex<Option<mpsc::UnboundedSender<Vec<i16>>>>,
    }
    struct FakeDevice(Arc<Card>);
    impl Device for FakeDevice {
        fn dead(&self) -> bool {
            self.0.dead.load(Ordering::SeqCst)
        }
    }
    impl Drop for FakeDevice {
        fn drop(&mut self) {
            self.0.open.store(false, Ordering::SeqCst);
            self.0.tx.lock().unwrap().take();
        }
    }
    struct FakeOpener(Arc<Card>);
    impl Opener for FakeOpener {
        fn open(&mut self) -> Result<(Box<dyn Device>, Chunks)> {
            if self.0.plugged_out.load(Ordering::SeqCst) {
                return Err(Error::platform("no microphone found"));
            }
            let (tx, rx) = mpsc::unbounded_channel();
            *self.0.tx.lock().unwrap() = Some(tx);
            self.0.opened.fetch_add(1, Ordering::SeqCst);
            self.0.dead.store(false, Ordering::SeqCst);
            self.0.open.store(true, Ordering::SeqCst);
            Ok((Box::new(FakeDevice(self.0.clone())), rx))
        }
        fn device(&self) -> Option<String> {
            Some(self.0.name.lock().unwrap().clone())
        }
        fn reopens(&self) -> bool {
            true
        }
    }
    impl Card {
        fn hear(&self, v: i16) {
            if let Some(tx) = &*self.tx.lock().unwrap() {
                let _ = tx.send(vec![v; 320]);
            }
        }
        fn is_open(&self) -> bool {
            self.open.load(Ordering::SeqCst)
        }
    }
    fn fake() -> (Arc<Card>, Mic, Chunks) {
        let card = Arc::new(Card::default());
        let (mic, rx) =
            Mic::with(Box::new(FakeOpener(card.clone())), Duration::from_millis(5)).unwrap();
        (card, mic, rx)
    }
    fn until(what: &str, mut f: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never happened: {what}");
    }

    #[test]
    fn mute_really_closes_the_device_and_unmute_opens_it() {
        let (card, mut mic, mut rx) = fake();
        card.hear(5000);
        assert_eq!(rx.blocking_recv().unwrap(), vec![5000; 320]);
        assert!(card.is_open() && mic.state() == MicState::Running);
        mic.mute(true);
        assert!(!card.is_open(), "closed by the time mute returns");
        assert_eq!(
            (mic.state(), mic.is_muted(), mic.level()),
            (MicState::Muted, true, 0.0)
        );
        assert_eq!(
            rx.blocking_recv().unwrap(),
            Vec::<i16>::new(),
            "the gap is marked"
        );
        std::thread::sleep(Duration::from_millis(60));
        assert!(!card.is_open(), "and it stays closed");
        mic.mute(false);
        until("open again", || card.is_open());
        card.hear(7);
        assert_eq!(rx.blocking_recv().unwrap(), vec![7; 320]);
        assert_eq!(card.opened.load(Ordering::SeqCst), 2);
        mic.stop();
        assert!(!card.is_open());
        assert_eq!(mic.state(), MicState::Stopped);
        assert!(rx.blocking_recv().is_none(), "the stream ends");
    }

    #[test]
    fn an_unplugged_or_changed_microphone_is_opened_again() {
        let (card, mic, mut rx) = fake();
        card.plugged_out.store(true, Ordering::SeqCst);
        card.dead.store(true, Ordering::SeqCst);
        until("noticed", || mic.state() == MicState::Reconnecting);
        assert!(!card.is_open());
        card.plugged_out.store(false, Ordering::SeqCst);
        until("back", || {
            mic.state() == MicState::Running && card.is_open()
        });
        assert_eq!(rx.blocking_recv().unwrap(), Vec::<i16>::new());
        let opened = card.opened.load(Ordering::SeqCst);
        *card.name.lock().unwrap() = "headset".into();
        until("follows the new default", || {
            card.opened.load(Ordering::SeqCst) > opened && card.is_open()
        });
        // The stream ending without a word is the same thing.
        let opened = card.opened.load(Ordering::SeqCst);
        card.tx.lock().unwrap().take();
        until("reopened after the stream ended", || {
            card.opened.load(Ordering::SeqCst) > opened
        });
    }

    #[test]
    fn only_digital_silence_is_reported_until_real_sound_arrives() {
        let (card, mic, _rx) = fake();
        for _ in 0..(DEAD_SILENCE_MS / 20 - 1) {
            card.hear(0);
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(mic.state(), MicState::Running);
        card.hear(0);
        card.hear(0);
        until("reported", || mic.state() == MicState::OnlySilence);
        card.hear(3);
        until("cleared", || mic.state() == MicState::Running);
    }

    #[test]
    fn the_level_rises_fast_falls_slowly_and_stays_in_range() {
        let mut m = Meter::default();
        for _ in 0..20 {
            assert!(m.push(&[3; 320]) < 0.05, "a silent room");
        }
        let loud: Vec<i16> = (0..320)
            .map(|i| if i % 2 == 0 { 8000 } else { -8000 })
            .collect();
        let up = (0..5).map(|_| m.push(&loud)).last().unwrap();
        assert!(up > 0.75, "{up}");
        let down = (0..5).map(|_| m.push(&[0; 320])).last().unwrap();
        assert!(down < up && down > 0.4 * up, "{down}");
        assert!((0..200).map(|_| m.push(&[i16::MIN; 320])).last().unwrap() <= 1.0);
        assert!(m.push(&[]) <= 1.0);
    }
}
