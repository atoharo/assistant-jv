//! The whole voice with a stand-in engine that hums a melody instead of speaking.

use super::*;
use std::time::Instant;

/// Hums; `good_at` is the speed at which the take ends low (all others rise).
struct Hum {
    calls: Arc<Mutex<Vec<(String, f32)>>>,
    good_at: Option<f32>,
    takes: Duration,
}

impl Engine for Hum {
    fn speak(&self, sounds: &str, speed: f32) -> Result<Vec<f32>> {
        lock(&self.calls).push((sounds.into(), speed));
        std::thread::sleep(self.takes);
        anyhow::ensure!(!sounds.contains('ʒ'), "The voice could not say that.");
        let good = self.good_at.is_none_or(|g| (g - speed).abs() < 0.01);
        let end = if good { 80.0 } else { 190.0 };
        Ok(pitch::tests::voice(&[
            (0.0, 140.0),
            (0.35, 130.0),
            (0.6, end),
            (0.7, end),
        ]))
    }
}

type Calls = Arc<Mutex<Vec<(String, f32)>>>;
type Tape = Arc<Mutex<Vec<f32>>>;

fn hum(good_at: Option<f32>, takes_ms: u64) -> (Voice, Calls, Tape) {
    let (calls, tape) = (Calls::default(), Tape::default());
    let engine = Hum {
        calls: calls.clone(),
        good_at,
        takes: Duration::from_millis(takes_ms),
    };
    let v = Voice::start(
        Box::new(engine),
        g2p::tests::small(),
        Output::Record(tape.clone()),
    );
    (v, calls, tape)
}

#[test]
fn the_first_good_take_is_kept() {
    let (v, calls, _) = hum(None, 0);
    v.synthesize("Open it.").unwrap();
    assert_eq!(lock(&calls).len(), 1, "a good first take is not repeated");

    let (v, calls, _) = hum(Some(SPEEDS[1]), 0);
    let x = v.synthesize("Open it.").unwrap();
    assert_eq!(
        lock(&calls).iter().map(|c| c.1).collect::<Vec<_>>(),
        SPEEDS[..2]
    );
    assert!(!x.is_empty());

    let (v, calls, _) = hum(Some(9.0), 0);
    assert!(
        !v.synthesize("Open it.").unwrap().is_empty(),
        "still speaks when no take is good"
    );
    assert_eq!(lock(&calls).len(), 3, "at most two retries");
}

#[test]
fn sentences_are_remembered_and_the_pace_matters() {
    let (v, calls, _) = hum(None, 0);
    let a = v.synthesize("Open it. Stop it?").unwrap();
    assert_eq!(v.synthesize("Open it. Stop it?").unwrap(), a);
    assert_eq!(lock(&calls).len(), 2);
    assert!(
        lock(&calls).iter().all(|c| c.0.ends_with('.')),
        "questions end like statements"
    );
    v.inner.pace.store(120, Ordering::SeqCst);
    v.synthesize("Open it.").unwrap();
    assert!((lock(&calls)[2].1 - SPEEDS[0] * 1.2).abs() < 0.01);
    assert!(v.synthesize("```code```").unwrap().is_empty());
}

#[test]
fn output_is_at_the_right_loudness_and_pauses_are_silent() {
    let (v, _, _) = hum(None, 0);
    let x = v.synthesize("Open it. Stop it.").unwrap();
    let l = dsp::loudness(&x, dsp::RATE).unwrap();
    assert!((l - dsp::TARGET_LUFS).abs() < 1.0, "{l}");
    assert!(x.iter().all(|s| s.abs() <= dsp::CEILING));
    assert!(x[x.len() - 100..].iter().all(|s| s.abs() < 1e-3));
}

#[test]
fn common_phrases_are_ready_before_they_are_needed() {
    let (v, calls, _) = hum(None, 5);
    v.make_ready_made();
    let t = Instant::now();
    while lock(&v.inner.cache).kept.len() < READY_MADE.len() && t.elapsed().as_secs() < 30 {
        std::thread::sleep(Duration::from_millis(20));
    }
    let made = lock(&calls).len();
    assert_eq!(made, READY_MADE.len());
    v.synthesize("Done.").unwrap();
    v.synthesize("One moment.").unwrap();
    assert_eq!(lock(&calls).len(), made, "nothing had to be made again");
    // Closing waits for the work in the background and leaves nothing running.
    v.set_speed(1.2);
    let inner = Arc::downgrade(&v.inner);
    drop(v);
    assert!(inner.upgrade().is_none());
}

#[test]
fn pronunciation_list() {
    let (v, calls, _) = hum(None, 0);
    v.say_as("Zorblex", "zebra box");
    v.say_as("Zorblex", "zebra call");
    v.synthesize("open zorblex").unwrap();
    assert_eq!(lock(&calls)[0].0, "ˈQpᵊn zˈɛbɹə kˈɔːl.");
    v.say_as("zorblex", "");
    v.say_as("  ", "x");
    v.synthesize("open zorblex").unwrap();
    assert!(!lock(&calls)[1].0.contains("kˈɔːl"));
}

#[tokio::test]
async fn say_plays_all_and_returns_at_the_end() {
    let (v, _, tape) = hum(None, 50);
    assert!(!v.is_speaking());
    let t = Instant::now();
    let w = v.clone();
    let job = tokio::spawn(async move { w.say("Open it. Stop it.").await });
    let mut loudest = 0f32;
    while loudest < 0.3 && t.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        loudest = loudest.max(v.level());
    }
    assert!(v.is_speaking() && loudest >= 0.3, "level {loudest}");
    job.await.unwrap().unwrap();
    assert!(!v.is_speaking());
    let want = v.synthesize("Open it. Stop it.").unwrap().len() as f32 / 24_000.0;
    let took = t.elapsed().as_secs_f32();
    assert!(
        took > want - 0.1 && took < want + 6.0,
        "{took} s for {want} s of speech"
    );
    let loud = lock(&tape).iter().filter(|s| s.abs() > 0.05).count();
    assert!(loud > 20_000, "{loud}");
    v.say("").await.unwrap();
    v.say("\u{1f44d}").await.unwrap();
}

#[tokio::test]
async fn stop_is_quick_and_drops_everything_waiting() {
    let (v, calls, tape) = hum(None, 0);
    let (a, b) = (v.clone(), v.clone());
    let first = tokio::spawn(async move { a.say("Open it. Stop it. Make it. Go.").await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = tokio::spawn(async move { b.say("Three files.").await });
    tokio::time::sleep(Duration::from_millis(350)).await;
    v.stop();
    assert!(!v.is_speaking());
    tokio::time::timeout(Duration::from_millis(100), async {
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
    })
    .await
    .expect("both return at once");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let n = lock(&tape).len();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(lock(&tape)[n..].iter().all(|s| *s == 0.0), "silent");
    assert!(
        !lock(&calls).iter().any(|c| c.0.contains("θɹ")),
        "the second was never made"
    );
    // And it speaks again afterwards.
    v.say("Go.").await.unwrap();
}

#[tokio::test]
async fn dropping_the_future_stops_and_errors_are_reported() {
    let (v, _, tape) = hum(None, 0);
    let r = tokio::time::timeout(Duration::from_millis(250), v.say("Open it. Stop it.")).await;
    assert!(r.is_err());
    assert!(!v.is_speaking());
    tokio::time::sleep(Duration::from_millis(60)).await;
    let n = lock(&tape).len();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(lock(&tape)[n..].iter().all(|s| *s == 0.0));

    v.inner.lexicon.word("go");
    let e = v.say("Open it. The invasion.").await;
    // "invasion" has the sound the stand-in refuses.
    assert!(e.unwrap_err().to_string().contains("could not say"));
    assert!(!v.is_speaking());
}

#[tokio::test]
async fn works_as_the_apps_tts_and_loading_nothing_is_a_clear_error() {
    let (v, _, _) = hum(None, 0);
    let tts: Arc<dyn veilrig_core::audio::Tts> = Arc::new(v);
    tts.speak("Go.").await.unwrap();
    assert_eq!(tts.name(), "jv-voice");
    let tmp = tempfile::tempdir().unwrap();
    let e = Voice::load(tmp.path()).err().unwrap();
    assert!(e.to_string().contains("not installed"), "{e}");
}

/// A look at every take of the lines in a text file, with the real voice:
/// `JV_VOICE=<folder> JV_LINES=<file> JV_OUT=<folder> cargo test --release -p jv-speak takes -- --ignored --nocapture`
#[cfg(feature = "engine")]
#[test]
#[ignore = "needs the installed voice"]
fn takes() {
    let get = |k: &str| std::path::PathBuf::from(std::env::var(k).unwrap());
    let pack = VoicePack::new(get("JV_VOICE"));
    let engine = load_engine(&pack).unwrap();
    let lexicon = g2p::Lexicon::load(&pack.lexicon()).unwrap();
    let speeds: Vec<f32> = std::env::var("JV_SPEEDS")
        .map(|s| s.split(',').map(|s| s.parse().unwrap()).collect())
        .unwrap_or(SPEEDS.to_vec());
    let text = std::fs::read_to_string(get("JV_LINES")).unwrap();
    for (n, s) in normalize::sentences(&text, &[]).iter().enumerate() {
        let sounds = lexicon.sentence(s);
        println!("{s}\n    {sounds}");
        for speed in &speeds {
            let t = Instant::now();
            let raw = engine.speak(&sounds, *speed).unwrap();
            let took = t.elapsed().as_secs_f32();
            let t = Instant::now();
            let take = tidy_take(raw);
            let m = Melody::of(&take);
            let secs = take.len() as f32 / 24_000.0;
            println!(
                "    {speed}: {secs:.2} s, made in {took:.2}, judged in {:.3}, {} {m:?}",
                t.elapsed().as_secs_f32(),
                if m.is_none_or(|m| m.is_good()) {
                    "GOOD"
                } else {
                    "bad"
                }
            );
            let pcm = take.iter().map(|s| (s * 32767.0) as i16).collect();
            let name = format!("{n:02}_{speed}.wav");
            std::fs::write(
                get("JV_OUT").join(name),
                veilrig_core::audio::Pcm::new(24_000, pcm).to_wav(),
            )
            .unwrap();
        }
    }
}

/// Every line of a file as finished sound and as the dry take under it, for measuring:
/// `JV_VOICE=<folder> JV_LINES=<name|text per line> JV_OUT=<folder> cargo test ... samples -- --ignored`
#[cfg(feature = "engine")]
#[test]
#[ignore = "needs the installed voice"]
fn samples() {
    let get = |k: &str| std::path::PathBuf::from(std::env::var(k).unwrap());
    let pack = VoicePack::new(get("JV_VOICE"));
    let lexicon = g2p::Lexicon::load(&pack.lexicon()).unwrap();
    let v = Voice::start(load_engine(&pack).unwrap(), lexicon, Output::Broken);
    let save = |name: String, x: &[f32]| {
        let pcm = x.iter().map(|s| (s * 32767.0) as i16).collect();
        let wav = veilrig_core::audio::Pcm::new(24_000, pcm).to_wav();
        std::fs::write(get("JV_OUT").join(name), wav).unwrap();
    };
    for line in std::fs::read_to_string(get("JV_LINES")).unwrap().lines() {
        let (name, text) = line.split_once('|').unwrap();
        let t = Instant::now();
        let x = v.synthesize(text).unwrap();
        let (took, secs) = (t.elapsed().as_secs_f32(), x.len() as f32 / 24_000.0);
        println!(
            "{name}: {secs:.2} s in {took:.2} s, real-time factor {:.2}",
            took / secs
        );
        save(format!("{name}.wav"), &x);
        let mut dry = vec![];
        for s in v.inner.sentences(text) {
            dry.extend(
                v.inner
                    .best_take(&s, 100, &SPEEDS, &|| true)
                    .unwrap()
                    .unwrap(),
            );
            dry.extend(vec![0.0; 5500]);
        }
        save(format!("dry/{name}.wav"), &dry);
    }
}

/// How the lines of a file would be said, as sound symbols (no engine needed):
/// `JV_VOICE=<folder> JV_LINES=<file> cargo test -p jv-speak sounds_of -- --ignored --nocapture`
#[test]
#[ignore = "needs the installed voice"]
fn sounds_of_lines() {
    let dir = std::path::PathBuf::from(std::env::var("JV_VOICE").unwrap());
    let lexicon = g2p::Lexicon::load(&VoicePack::new(dir).lexicon()).unwrap();
    let text = std::fs::read_to_string(std::env::var("JV_LINES").unwrap()).unwrap();
    for s in normalize::sentences(&text, &[]) {
        println!("{s}\n    {}", lexicon.sentence(&s));
    }
}

/// The gap between two texts is what makes an answer sound choppy.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_text_is_made_while_the_first_is_heard() {
    let (v, calls, _) = hum(None, 200);
    let t = Instant::now();
    let ((), ()) = tokio::join!(async { v.say("Open it.").await.unwrap() }, async {
        v.prepare("Close it.")
    });
    let first = t.elapsed();
    let made: Vec<String> = lock(&calls).iter().map(|c| c.0.clone()).collect();
    assert_eq!(made.len(), 2, "both were made in the meantime");
    assert_ne!(made[0], made[1]);
    let t = Instant::now();
    v.say("Close it.").await.unwrap();
    assert!(
        t.elapsed() + Duration::from_millis(120) < first,
        "{first:?}, then {:?}",
        t.elapsed()
    );
    assert_eq!(lock(&calls).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_also_drops_what_is_made_ahead() {
    let (v, calls, _) = hum(None, 50);
    let urgent = Asking::new(&v.inner.urgent);
    v.prepare("Close it.");
    v.stop();
    drop(urgent);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(lock(&calls).is_empty());
}
