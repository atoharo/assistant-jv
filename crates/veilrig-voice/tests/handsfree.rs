//! Hands-free listening with a name: what is acted on, what is ignored without a trace, and how
//! little is recognised to find out. No microphone and no speech model: the "speech" is tones of
//! different lengths and the recogniser is a script.

use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use veilrig_agent::Agent;
use veilrig_core::action::Action;
use veilrig_core::audio::{Pcm, Quick, SAMPLE_RATE, Stt, Tts, VoiceCommand, said_meanwhile};
use veilrig_core::config::{BargeIn, Config, SpeedProfile, VoiceConfig};
use veilrig_core::confirm::ConfirmBroker;
use veilrig_core::event::{Event, SessionState};
use veilrig_core::executor::Confirmer;
use veilrig_core::mock::MockPlatform;
use veilrig_models::MockProvider;
use veilrig_models::mock::{ScriptedCall, Turn};
use veilrig_voice::{MockTts, Speaker, VoiceController, VoiceEvent};

/// Says the next line of its script for every utterance; short clips get the quick line.
struct Script {
    lines: Vec<(&'static str, &'static str)>,
    /// Utterances so far: every one is first checked for speech.
    heard: AtomicUsize,
    kind: Quick,
    quick: AtomicUsize,
    full: AtomicUsize,
    speech: bool,
    broken: bool,
}

impl Script {
    /// `(what the quick look writes, what the good model writes)` per utterance.
    fn new(lines: &[(&'static str, &'static str)]) -> Arc<Self> {
        Arc::new(Self::of(lines))
    }
    fn of(lines: &[(&'static str, &'static str)]) -> Self {
        Self {
            lines: lines.to_vec(),
            heard: AtomicUsize::new(0),
            kind: Quick::Separate,
            quick: AtomicUsize::new(0),
            full: AtomicUsize::new(0),
            speech: true,
            broken: false,
        }
    }
    fn same(lines: &[&'static str]) -> Arc<Self> {
        Self::new(&lines.iter().map(|l| (*l, *l)).collect::<Vec<_>>())
    }
    fn line(&self) -> (&'static str, &'static str) {
        let n = self.heard.load(Ordering::SeqCst).saturating_sub(1);
        self.lines.get(n).copied().unwrap_or(("", ""))
    }
    fn looks(&self) -> (usize, usize) {
        (
            self.quick.load(Ordering::SeqCst),
            self.full.load(Ordering::SeqCst),
        )
    }
}

#[async_trait::async_trait]
impl Stt for Script {
    fn name(&self) -> &str {
        "script"
    }
    async fn transcribe(&self, _: &Pcm) -> veilrig_core::Result<String> {
        self.full.fetch_add(1, Ordering::SeqCst);
        if self.broken {
            return Err(veilrig_core::Error::Config(
                "/secret/path/x.onnx is missing".into(),
            ));
        }
        Ok(self.line().1.into())
    }
    fn quick(&self) -> Quick {
        self.kind
    }
    async fn transcribe_quick(&self, p: &Pcm) -> veilrig_core::Result<String> {
        assert!(
            p.duration_ms() <= 3_600,
            "a quick look is short: {}",
            p.duration_ms()
        );
        self.quick.fetch_add(1, Ordering::SeqCst);
        Ok(self.line().0.into())
    }
    async fn is_speech(&self, _: &Pcm) -> bool {
        self.heard.fetch_add(1, Ordering::SeqCst);
        self.speech
    }
}

fn tone(ms: u32) -> Vec<i16> {
    (0..(SAMPLE_RATE * ms / 1000))
        .map(|i| (6000.0 * (i as f64 * 0.1178).sin()) as i16)
        .collect()
}
fn silence(ms: u32) -> Vec<i16> {
    vec![0; (SAMPLE_RATE * ms / 1000) as usize]
}
/// One utterance of `ms`, with room around it.
fn say(ms: u32) -> Vec<i16> {
    let mut a = silence(300);
    a.extend(tone(ms));
    a.extend(silence(900));
    a
}

fn agent(turns: usize) -> (Agent, Arc<MockProvider>) {
    let turn = |name: &str, input| Turn {
        text: String::new(),
        tool_calls: vec![ScriptedCall {
            name: name.into(),
            input,
        }],
    };
    let provider = Arc::new(MockProvider::new(
        (0..turns)
            .map(|_| turn("done", json!({"summary": "ok"})))
            .collect(),
    ));
    (with(provider.clone()), provider)
}
/// An agent that works for ten seconds on whatever it is given.
fn slow_agent() -> Agent {
    let wait = |_| Turn {
        text: String::new(),
        tool_calls: vec![ScriptedCall {
            name: "wait".into(),
            input: json!({"ms": 10000}),
        }],
    };
    with(Arc::new(MockProvider::new((0..5).map(wait).collect())))
}
fn with(p: Arc<MockProvider>) -> Agent {
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    cfg.agent.show_overlay = false;
    Agent::new(Arc::new(MockPlatform::new(100, 100)), p, cfg)
}

fn cfg() -> VoiceConfig {
    VoiceConfig {
        wake_words: vec!["JV".into()],
        ..Default::default()
    }
}

struct Outcome {
    session: Option<veilrig_agent::Session>,
    events: Vec<VoiceEvent>,
}

impl Outcome {
    /// Everything except the "listening" and "someone talks" markers.
    fn told(&self) -> Vec<&VoiceEvent> {
        self.events
            .iter()
            .filter(|e| !matches!(e, VoiceEvent::Listening { .. } | VoiceEvent::SpeechStart))
            .collect()
    }
    fn requests(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|e| match e {
                VoiceEvent::Transcript(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Feed the parts one after the other, pausing `ms` of real time after each.
async fn run(c: VoiceController, parts: Vec<(Vec<i16>, u64)>) -> Outcome {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (audio, pause) in parts {
            for c in audio.chunks(320) {
                let _ = tx.send(c.to_vec());
                tokio::time::sleep(Duration::from_micros(400)).await;
            }
            // Keep the loop turning like a real microphone does.
            for _ in 0..pause / 20 {
                let _ = tx.send(vec![1; 320]);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let (etx, mut erx) = mpsc::unbounded_channel();
    let session = tokio::time::timeout(Duration::from_secs(30), c.run(rx, etx))
        .await
        .expect("voice loop hung");
    let mut events = vec![];
    while let Ok(e) = erx.try_recv() {
        events.push(e);
    }
    Outcome { session, events }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_by_name_starts_a_task_without_the_name() {
    let (ag, provider) = agent(1);
    let stt = Script::same(&["Hey JV, find the invoice from March."]);
    let o = run(
        VoiceController::new(ag, stt.clone(), cfg()),
        vec![(say(1800), 0)],
    )
    .await;
    assert_eq!(o.requests(), ["find the invoice from March."]);
    assert_eq!(
        o.session.unwrap().wait().await.state,
        SessionState::Finished
    );
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(o.events[0], VoiceEvent::Listening { follow_up: false });
    assert!(o.events.contains(&VoiceEvent::SpeechStart));
}

#[tokio::test(flavor = "multi_thread")]
async fn other_talk_is_dropped_without_a_trace_and_without_the_big_model() {
    let private = "I told the doctor about it yesterday";
    for text in [
        private,
        "open the window it is hot in here",
        "please close the door",
    ] {
        let (ag, provider) = agent(1);
        let stt = Script::same(&[text]);
        let o = run(
            VoiceController::new(ag, stt.clone(), cfg()),
            vec![(say(1500), 0)],
        )
        .await;
        assert!(
            o.session.is_none() && provider.requests().is_empty(),
            "{text}"
        );
        assert_eq!(o.told(), [&VoiceEvent::Ignored(String::new())], "{text}");
        assert!(
            !format!("{:?}", o.events).contains(text),
            "no words of it in any event"
        );
        assert_eq!(stt.looks(), (1, 0), "one quick look, never the good model");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn long_talk_costs_two_short_looks_and_very_long_talk_one() {
    for (ms, quick) in [(6_000, 2), (13_000, 1)] {
        let (ag, _) = agent(1);
        let stt = Script::same(&["so the traffic was bad all morning"]);
        // Even tones become "the room", so this one swings like a voice does.
        let mut audio = silence(300);
        for k in 0..ms / 250 {
            audio.extend(
                tone(190)
                    .iter()
                    .map(|s| (f32::from(*s) * (0.4 + 0.15 * (k % 5) as f32)) as i16),
            );
            audio.extend(silence(60));
        }
        audio.extend(silence(900));
        let o = run(
            VoiceController::new(ag, stt.clone(), cfg()),
            vec![(audio, 0)],
        )
        .await;
        assert_eq!(o.told(), [&VoiceEvent::Ignored(String::new())]);
        assert_eq!(stt.looks(), (quick, 0), "{ms}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sounds_that_are_not_speech_are_never_recognised() {
    let (ag, _) = agent(1);
    let stt = Arc::new(Script {
        speech: false,
        ..Script::of(&[("JV open Chrome", "JV open Chrome")])
    });
    let o = run(
        VoiceController::new(ag, stt.clone(), cfg()),
        vec![(say(1500), 0)],
    )
    .await;
    assert!(o.session.is_none());
    assert_eq!(stt.looks(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_name_alone_calls_and_the_next_sentence_needs_no_name() {
    let (ag, _) = agent(1);
    let stt = Script::same(&["JV?", "yung pangalawa, buksan mo"]);
    let o = run(
        VoiceController::new(ag, stt.clone(), cfg()),
        vec![(say(600), 200), (say(1500), 0)],
    )
    .await;
    assert!(o.events.contains(&VoiceEvent::Called));
    assert!(
        o.events
            .contains(&VoiceEvent::Listening { follow_up: true })
    );
    assert_eq!(o.requests(), ["yung pangalawa, buksan mo"]);
    assert!(o.session.is_some());
    assert_eq!(stt.looks().1, 1, "the name alone needs only the quick look");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_follow_up_window_closes_and_thanks_are_not_a_request() {
    let c = VoiceConfig {
        follow_up_secs: 1,
        ..cfg()
    };
    let (ag, _) = agent(1);
    let stt = Script::same(&["JV", "salamat", "make it bigger"]);
    let o = run(
        VoiceController::new(ag, stt, c),
        vec![(say(600), 100), (say(700), 1400), (say(900), 0)],
    )
    .await;
    assert!(o.session.is_none(), "{:?}", o.events);
    assert!(o.requests().is_empty());
    let windows: Vec<bool> = o
        .events
        .iter()
        .filter_map(|e| match e {
            VoiceEvent::Listening { follow_up } => Some(*follow_up),
            _ => None,
        })
        .collect();
    assert_eq!(
        (windows.first(), windows.last()),
        (Some(&false), Some(&false)),
        "{windows:?}"
    );
    assert!(windows.contains(&true));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_can_take_a_request_itself() {
    let (ag, provider) = agent(1);
    let taken = Arc::new(Mutex::new(vec![]));
    let t = taken.clone();
    let stt = Script::same(&["JV, ano ang plan natin today?", "and tomorrow?"]);
    let c = VoiceController::new(ag, stt, cfg()).on_request(move |r| {
        t.lock().unwrap().push(r.to_string());
        veilrig_core::grammar::asks_for_today(r)
    });
    let o = run(c, vec![(say(1500), 200), (say(900), 0)]).await;
    assert_eq!(
        *taken.lock().unwrap(),
        ["ano ang plan natin today?", "and tomorrow?"]
    );
    assert!(o.events.contains(&VoiceEvent::Handled));
    let started = o
        .events
        .iter()
        .filter(|e| matches!(e, VoiceEvent::SessionStarted { .. }))
        .count();
    assert_eq!(started, 1, "only the one the app did not take");
    o.session.unwrap().wait().await;
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn while_he_works_only_the_name_or_a_stop_reaches_him() {
    let c = VoiceConfig {
        follow_up_secs: 0,
        ..cfg()
    };
    // Talk in the room does not steer; "JV, ..." does; a bare "tama na" stops.
    let stt = Script::same(&[
        "JV, do the long thing",
        "let's have lunch at noon",
        "JV, use the blue one",
        "tama na",
    ]);
    let parts = vec![
        (say(1500), 200),
        (say(1300), 100),
        (say(1300), 100),
        (say(700), 100),
    ];
    let o = run(VoiceController::new(slow_agent(), stt, c), parts).await;
    let s = o.session.unwrap();
    assert_eq!(s.wait().await.state, SessionState::Stopped);
    let steered: Vec<String> = s
        .events()
        .iter()
        .filter_map(|e| match e {
            Event::UserMessage { text } if text.contains("do the long thing") => {
                Some(said_meanwhile(text).to_string())
            }
            _ => None,
        })
        .collect();
    assert_eq!(steered, ["use the blue one"]);
    assert!(o.events.contains(&VoiceEvent::Command(VoiceCommand::Stop)));
    assert!(!format!("{:?}", o.events).contains("lunch"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_good_model_may_misspell_a_name_the_quick_look_heard() {
    let (ag, _) = agent(1);
    let stt = Script::new(&[("JV, open the report", "Jobie, find the report")]);
    let o = run(VoiceController::new(ag, stt, cfg()), vec![(say(1500), 0)]).await;
    assert_eq!(o.requests(), ["find the report"]);
}

// ---- answering a question ---------------------------------------------------------------------

type Setup = Box<dyn FnOnce(VoiceController) -> VoiceController>;

/// Ask, say the lines, and return the answer that was given (if any) with the events.
async fn asked_with(lines: &[&'static str], setup: Setup) -> (Option<bool>, Outcome) {
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(20)));
    let (tx, rx) = std::sync::mpsc::channel();
    let b2 = b.clone();
    std::thread::spawn(move || {
        let _ = tx.send(b2.confirm(&Action::Type { text: "x".into() }, "this sends the email"));
    });
    while b.pending().is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (ag, _) = agent(1);
    let c = VoiceController::new(ag, Script::same(lines), cfg()).with_confirms(b.clone());
    let o = run(setup(c), lines.iter().map(|_| (say(900), 60)).collect()).await;
    let answer = rx.recv_timeout(Duration::from_millis(300)).ok();
    b.resolve(false);
    (answer, o)
}
async fn asked(text: &'static str) -> (Option<bool>, Outcome) {
    asked_with(&[text], Box::new(|c| c)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_needs_the_name_or_the_whole_phrase_and_a_no_needs_nothing() {
    for t in [
        "JV, yes.",
        "Yes, JV.",
        "Oo, JV.",
        "JV, go ahead.",
        "Yes, send it.",
        "Yes, go ahead.",
        "Oo, ipadala mo.",
        "Sige, ituloy mo.",
    ] {
        let (a, o) = asked(t).await;
        assert_eq!(a, Some(true), "{t}: {:?}", o.events);
        assert!(
            o.events.contains(&VoiceEvent::Answered(true)) && o.session.is_none(),
            "{t}"
        );
    }
    for t in [
        "Huwag.",
        "not yet",
        "Mamaya na.",
        "JV, no.",
        "Hindi.",
        "No.",
    ] {
        assert_eq!(asked(t).await.0, Some(false), "{t}");
    }
    for t in ["stop", "Cancel.", "tama na"] {
        let (a, o) = asked(t).await;
        assert_eq!(a, Some(false), "{t}");
        assert!(
            o.events.contains(&VoiceEvent::Command(VoiceCommand::Stop)),
            "{t}"
        );
    }
    for t in [
        "yes", "Okay.", "sure", "go", "sige", "Oo.", "pwede", "go ahead", "send it",
    ] {
        let (a, o) = asked(t).await;
        assert_eq!(a, None, "{t}");
        assert_eq!(o.told(), [&VoiceEvent::NeedsName], "{t}");
    }
    for t in [
        "oo pero teka",
        "Okay...",
        "yes sir that is what he said",
        "kumain ka na ba",
    ] {
        let (a, o) = asked(t).await;
        assert_eq!(a, None, "{t}");
        assert!(o.session.is_none(), "{t}: and it is not a task either");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_name_is_asked_for_once_per_question() {
    let (a, o) = asked_with(&["yes", "okay", "JV, yes"], Box::new(|c| c)).await;
    assert_eq!(a, Some(true));
    let want = [
        VoiceEvent::NeedsName,
        VoiceEvent::Ignored(String::new()),
        VoiceEvent::Answered(true),
    ];
    assert_eq!(o.told(), want.iter().collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread")]
async fn some_questions_only_take_the_button_for_a_yes() {
    let guarded =
        || -> Setup { Box::new(|c| c.voice_may_approve(|q| !q.reason.contains("sends"))) };
    let (a, o) = asked_with(&["JV, yes, send it"], guarded()).await;
    assert_eq!((a, o.told()), (None, vec![&VoiceEvent::NeedsButton]));
    assert_eq!(asked_with(&["no"], guarded()).await.0, Some(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn his_own_voice_never_approves() {
    // The question's own words come back through the microphone after he has finished.
    let sp = Arc::new(Speaker::new(Arc::new(MockTts::default()), 500));
    sp.say("Shall I send it? Say yes, send it.");
    let s2 = sp.clone();
    let (a, o) = asked_with(&["Yes, send it."], Box::new(move |c| c.with_speaker(s2))).await;
    assert_eq!(a, None, "{:?}", o.events);
    assert!(o.events.contains(&VoiceEvent::Echo(String::new())));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_that_began_before_the_question_does_not_answer_it() {
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(20)));
    let (ag, _) = agent(1);
    let c = VoiceController::new(ag, Script::same(&["yes"]), cfg()).with_confirms(b.clone());
    let b2 = b.clone();
    let asker = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await; // in the middle of the sentence
        tokio::task::spawn_blocking(move || {
            b2.confirm(&Action::Type { text: "x".into() }, "this pays")
        })
        .await
    });
    let mut audio = silence(100);
    audio.extend(tone(4000));
    audio.extend(silence(900));
    let o = run(c, vec![(audio, 300)]).await;
    assert!(
        !o.events
            .iter()
            .any(|e| matches!(e, VoiceEvent::Answered(_))),
        "{:?}",
        o.events
    );
    assert!(b.pending().is_some(), "still waiting");
    b.resolve(false);
    let _ = asker.await;
}

// ---- while he talks ---------------------------------------------------------------------------

struct Slow;
#[async_trait::async_trait]
impl Tts for Slow {
    fn name(&self) -> &str {
        "slow"
    }
    async fn speak(&self, _: &str) -> veilrig_core::Result<()> {
        tokio::time::sleep(Duration::from_secs(4)).await;
        Ok(())
    }
}

async fn over_his_voice(heard: &'static str, mode: BargeIn, ms: u32) -> (Outcome, bool) {
    let speaker = Arc::new(Speaker::new(Arc::new(Slow), 500));
    speaker.say("Here is the plan for today. To interrupt me you can say stop.");
    let (ag, _) = agent(1);
    let c = VoiceConfig {
        barge_in: mode,
        ..cfg()
    };
    let c = VoiceController::new(ag, Script::same(&[heard, heard, heard]), c)
        .with_speaker(speaker.clone());
    let o = run(c, vec![(say(ms), 100)]).await;
    let still = speaker.is_speaking();
    speaker.stop();
    (o, still)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_name_and_stop_interrupt_him() {
    for t in ["JV, stop.", "Tama na, JV.", "JV, teka lang"] {
        let (o, still) = over_his_voice(t, BargeIn::Auto, 900).await;
        assert!(!still, "{t}");
        assert!(
            o.events.contains(&VoiceEvent::BargeIn)
                && o.events.contains(&VoiceEvent::Command(VoiceCommand::Stop)),
            "{t}: {:?}",
            o.events
        );
    }
    for t in ["stop", "you can say stop", "let us go now", "yes"] {
        let (o, still) = over_his_voice(t, BargeIn::Auto, 900).await;
        assert!(still, "{t} must not cut him off");
        assert!(
            o.session.is_none() && !o.events.contains(&VoiceEvent::BargeIn),
            "{t}"
        );
    }
    // Half-duplex (the default): the microphone is not listened to at all.
    let (o, still) = over_his_voice("JV, stop.", BargeIn::Off, 900).await;
    assert!(still && !o.events.contains(&VoiceEvent::SpeechStart));
}

#[tokio::test(flavor = "multi_thread")]
async fn he_can_be_stopped_although_his_own_voice_never_pauses() {
    // The room is loud for 3.5 s without a gap: the utterance has not ended when he must stop.
    let speaker = Arc::new(Speaker::new(Arc::new(Slow), 500));
    speaker.say("A long story about many things.");
    let (ag, _) = agent(1);
    let c = VoiceConfig {
        barge_in: BargeIn::Auto,
        ..cfg()
    };
    let c = VoiceController::new(ag, Script::new(&[("many things JV stop", "")]), c)
        .with_speaker(speaker.clone());
    let mut audio = silence(200);
    audio.extend(tone(3500));
    let o = run(c, vec![(audio, 100)]).await;
    assert!(o.events.contains(&VoiceEvent::BargeIn), "{:?}", o.events);
    assert!(!speaker.is_speaking());
}

/// Speaks for 100 ms, long enough for the loop to notice.
struct Brief;
#[async_trait::async_trait]
impl Tts for Brief {
    fn name(&self) -> &str {
        "brief"
    }
    async fn speak(&self, _: &str) -> veilrig_core::Result<()> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reminder_opens_no_window_but_a_question_does() {
    for (line, heard, taken) in [
        ("Which one do you want?", "the blue one", true),
        ("Your meeting starts in ten minutes.", "the blue one", false),
        (
            "Your meeting starts in ten minutes.",
            "open the window",
            false,
        ),
    ] {
        let speaker = Arc::new(Speaker::new(Arc::new(Brief), 500));
        let (ag, _) = agent(1);
        let c =
            VoiceController::new(ag, Script::same(&[heard]), cfg()).with_speaker(speaker.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            speaker.say(line);
        });
        let o = run(c, vec![(silence(100), 500), (say(900), 0)]).await;
        assert_eq!(
            !o.requests().is_empty(),
            taken,
            "{line} / {heard}: {:?}",
            o.events
        );
        assert_eq!(
            o.events
                .contains(&VoiceEvent::Listening { follow_up: true }),
            taken,
            "{line}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn after_an_answer_only_something_like_a_request_is_a_follow_up() {
    for (heard, taken) in [
        ("what about tomorrow", true),
        ("buksan mo ang mail", true),
        ("the soup is ready", false),
        ("umuulan na sa labas", false),
    ] {
        let (ag, _) = agent(2);
        let stt = Script::same(&["JV, find the report", heard]);
        let c = VoiceController::new(ag, stt, cfg()).on_request(|_| true);
        let o = run(c, vec![(say(900), 200), (say(900), 0)]).await;
        assert_eq!(o.requests().len() == 2, taken, "{heard}: {:?}", o.events);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_closes_by_itself_even_without_sound() {
    let (ag, _) = agent(1);
    let c = VoiceController::new(
        ag,
        Script::same(&["JV"]),
        VoiceConfig {
            follow_up_secs: 1,
            ..cfg()
        },
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let (etx, mut erx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { c.run(rx, etx).await });
    for c in say(700).chunks(320) {
        tx.send(c.to_vec()).unwrap();
    }
    let mut windows = vec![];
    while windows.len() < 3 {
        let e = tokio::time::timeout(Duration::from_secs(5), erx.recv()).await;
        if let VoiceEvent::Listening { follow_up } = e.expect("no event").unwrap() {
            windows.push(follow_up);
        }
    }
    assert_eq!(windows, [false, true, false]);
    drop(tx);
    let _ = task.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_from_elsewhere_can_be_stopped_and_gets_the_requests() {
    let (ag, provider) = agent(1);
    let got = Arc::new(Mutex::new(vec![]));
    let g = got.clone();
    let stt = Script::same(&["stop", "JV, use the other file", "let us eat"]);
    let c = VoiceController::new(ag, stt, cfg())
        .busy_when(|| true)
        .on_request(move |r| {
            g.lock().unwrap().push(r.to_string());
            true
        });
    let o = run(c, vec![(say(700), 60), (say(900), 60), (say(900), 0)]).await;
    assert!(
        o.events.contains(&VoiceEvent::Command(VoiceCommand::Stop)),
        "{:?}",
        o.events
    );
    assert_eq!(*got.lock().unwrap(), ["use the other file"]);
    assert!(o.session.is_none() && provider.requests().is_empty());
}

// ---- trouble ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_gap_in_the_microphone_drops_what_was_half_said() {
    let (ag, _) = agent(1);
    let stt = Script::same(&["JV open the report"]);
    let mut half = silence(300);
    half.extend(tone(800));
    let (tx, rx) = mpsc::unbounded_channel();
    for c in half.chunks(320) {
        tx.send(c.to_vec()).unwrap();
    }
    tx.send(vec![]).unwrap(); // muted, or unplugged
    for c in silence(1500).chunks(320) {
        tx.send(c.to_vec()).unwrap();
    }
    drop(tx);
    let (etx, _erx) = mpsc::unbounded_channel();
    assert!(
        VoiceController::new(ag, stt.clone(), cfg())
            .run(rx, etx)
            .await
            .is_none()
    );
    assert_eq!(stt.looks(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn problems_are_told_in_plain_words() {
    let (ag, _) = agent(1);
    let o = run(
        VoiceController::new(ag, Script::same(&[]), cfg()),
        vec![(silence(5200), 0)],
    )
    .await;
    let errors: Vec<&VoiceEvent> = o.told();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(errors[0], VoiceEvent::Error(e) if e.contains("no sound") && e.contains("privacy settings"))
    );
    // One real sample is enough to know the microphone works.
    let (ag, _) = agent(1);
    let mut a = silence(5200);
    a[100] = 2;
    let o = run(
        VoiceController::new(ag, Script::same(&[]), cfg()),
        vec![(a, 0)],
    )
    .await;
    assert!(o.told().is_empty());

    let (ag, _) = agent(1);
    let stt = Arc::new(Script {
        broken: true,
        ..Script::of(&[("JV open", "")])
    });
    let o = run(VoiceController::new(ag, stt, cfg()), vec![(say(900), 0)]).await;
    assert!(
        matches!(o.told()[..], [VoiceEvent::Error(e)] if e.contains("download the speech pack") && !e.contains("secret")),
        "{:?}",
        o.events
    );
}

#[test]
fn the_voice_loop_can_be_spawned() {
    fn send<T: Send>(_: &T) {}
    let (ag, _) = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { agent(1) });
    let c = VoiceController::new(ag, Script::same(&[]), cfg());
    let (_tx, rx) = mpsc::unbounded_channel();
    let (etx, _erx) = mpsc::unbounded_channel();
    let f = c.run(rx, etx);
    send(&f);
    send(&veilrig_voice::pack::install(
        veilrig_voice::pack::Pack::Light,
        std::path::Path::new("x"),
        &|_, _| {},
    ));
}

/// Stands in for the voice model: how loud a clip gets is "who" it is.
struct Loudness;
impl veilrig_voice::VoiceId for Loudness {
    fn embed(&self, p: &Pcm) -> Option<Vec<f32>> {
        let top = p.samples.iter().map(|s| s.unsigned_abs()).max()?;
        Some(if top > 5000 {
            vec![1.0, 0.0]
        } else {
            vec![0.0, 1.0]
        })
    }
}
fn knows_me(c: VoiceController) -> VoiceController {
    c.with_owner(
        Arc::new(Loudness),
        veilrig_voice::VoicePrint::new(&[vec![1.0, 0.0]]).unwrap(),
    )
}
/// The same as [`say`], in another person's "voice".
fn stranger(ms: u32) -> Vec<i16> {
    say(ms).iter().map(|s| s / 2).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_known_voice_needs_no_name_and_others_still_do() {
    for (audio, text, works) in [
        (say(1500), "open the browser please", true),
        (say(1500), "ano ang schedule ko bukas?", true),
        (stranger(1500), "open the browser please", false),
        (stranger(1500), "JV, open the browser", true),
        // Talk that is no request, with nothing going on before it.
        (say(1500), "I told her about the trip", false),
        (say(1500), "the weather was nice yesterday", false),
    ] {
        let (ag, _) = agent(1);
        let c = VoiceController::new(ag, Script::same(&[text]), cfg());
        let o = run(knows_me(c), vec![(audio, 0)]).await;
        assert_eq!(o.session.is_some(), works, "{text}: {:?}", o.events);
        if !works {
            assert!(!format!("{:?}", o.events).contains(text), "no trace");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_known_voice_does_not_make_a_bare_yes_enough() {
    let (ag, _) = agent(1);
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(3)));
    let asking = b.clone();
    let q = std::thread::spawn(move || asking.confirm(&Action::ClipboardGet, "send it?"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let c = VoiceController::new(ag, Script::same(&["yes"]), cfg()).with_confirms(b);
    let o = run(knows_me(c), vec![(say(800), 100)]).await;
    assert!(o.events.contains(&VoiceEvent::NeedsName), "{:?}", o.events);
    assert!(!q.join().unwrap());
}

/// Real time: how long after the last word the request is acted on.
async fn wait_after_speech(text: &'static str) -> Duration {
    let (ag, _) = agent(1);
    let c = VoiceController::new(ag, Script::same(&[text]), cfg());
    let (tx, rx) = mpsc::unbounded_channel();
    let (etx, mut erx) = mpsc::unbounded_channel();
    let feed = tokio::spawn(async move {
        let mut a = silence(200);
        a.extend(tone(900));
        for f in a.chunks(320) {
            let _ = tx.send(f.to_vec());
        }
        let done = std::time::Instant::now();
        let start = tokio::time::Instant::now();
        for i in 1..100u32 {
            tokio::time::sleep_until(start + Duration::from_millis(20) * i).await;
            let _ = tx.send(vec![1; 320]);
        }
        done
    });
    let heard = tokio::spawn(async move {
        while let Some(e) = erx.recv().await {
            if matches!(e, VoiceEvent::Transcript(_)) {
                return std::time::Instant::now();
            }
        }
        panic!("nothing heard");
    });
    c.run(rx, etx).await;
    heard.await.unwrap() - feed.await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_request_does_not_wait_but_an_unfinished_one_does() {
    let quick = wait_after_speech("JV, open Chrome.").await;
    assert!(quick < Duration::from_millis(600), "{quick:?}");
    let slow = wait_after_speech("JV, open Chrome and").await;
    assert!(slow > Duration::from_millis(1000), "{slow:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_breath_in_the_middle_does_not_cut_or_repeat_the_request() {
    let (ag, _) = agent(1);
    let mut a = silence(300);
    a.extend(tone(700));
    a.extend(silence(220));
    a.extend(tone(700));
    a.extend(silence(900));
    let stt = Script::new(&[
        ("JV, open", "JV, open"),
        ("JV, open Chrome", "JV, open Chrome"),
    ]);
    let o = run(VoiceController::new(ag, stt, cfg()), vec![(a, 200)]).await;
    assert_eq!(o.requests(), ["open Chrome"], "{:?}", o.events);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_look_is_announced_only_when_it_is_probably_for_him() {
    struct Slow(Arc<Script>);
    #[async_trait::async_trait]
    impl Stt for Slow {
        fn name(&self) -> &str {
            "slow"
        }
        async fn transcribe(&self, p: &Pcm) -> veilrig_core::Result<String> {
            tokio::time::sleep(Duration::from_millis(500)).await;
            self.0.transcribe(p).await
        }
        fn quick(&self) -> Quick {
            Quick::Separate
        }
        async fn transcribe_quick(&self, p: &Pcm) -> veilrig_core::Result<String> {
            tokio::time::sleep(Duration::from_millis(500)).await;
            self.0.transcribe_quick(p).await
        }
        async fn is_speech(&self, p: &Pcm) -> bool {
            self.0.is_speech(p).await
        }
    }
    let (ag, _) = agent(2);
    let stt = Arc::new(Slow(Script::same(&["JV", "open Chrome"])));
    // Ending right after the words: the rest comes at the speed of a real microphone.
    let clip = |ms| {
        let mut a = silence(200);
        a.extend(tone(ms));
        a
    };
    let o = run(
        VoiceController::new(ag, stt, cfg()),
        vec![(clip(600), 1500), (clip(900), 1500)],
    )
    .await;
    let at = |want: &VoiceEvent| o.events.iter().position(|e| e == want);
    let told = at(&VoiceEvent::Understanding).expect("announced");
    assert!(
        told > at(&VoiceEvent::Called).unwrap(),
        "not before the call"
    );
    assert_eq!(o.requests(), ["open Chrome"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_request_the_known_voice_may_chat_without_being_taken_at_its_word() {
    let (ag, _) = agent(3);
    let c = VoiceConfig {
        follow_up_secs: 0,
        ..cfg()
    };
    let stt = Script::same(&["open the browser please", "the weather was nice yesterday"]);
    let o = run(
        knows_me(VoiceController::new(ag, stt, c)),
        vec![(say(1500), 1800), (say(1500), 200)],
    )
    .await;
    assert_eq!(o.requests(), ["open the browser please"], "{:?}", o.events);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_leaves_time_to_take_it_back() {
    let (ag, _) = agent(1);
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(3)));
    let asking = b.clone();
    let q = std::thread::spawn(move || asking.confirm(&Action::ClipboardGet, "send it?"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut a = silence(300);
    a.extend(tone(700));
    a.extend(silence(600)); // "yes, send it ... no, wait"
    a.extend(tone(700));
    a.extend(silence(1300));
    let stt = Script::same(&["JV, yes, send it", "JV, yes, send it, no wait"]);
    let c = VoiceController::new(ag, stt, cfg()).with_confirms(b);
    let o = run(c, vec![(a, 200)]).await;
    assert!(
        !o.events.contains(&VoiceEvent::Answered(true)),
        "{:?}",
        o.events
    );
    assert!(!q.join().unwrap());
}

// ---- talking over him -------------------------------------------------------------------------

/// A loudspeaker, a microphone and the air between them. His voice comes back late and quieter,
/// and somebody else can talk over it. Runs at real speed.
#[derive(Default)]
struct Air {
    state: Mutex<AirState>,
}

#[derive(Default)]
struct AirState {
    speaking: bool,
    paused: bool,
    /// Samples of him that were heard.
    said: usize,
    /// What left the loudspeaker, for the echo.
    out: Vec<f32>,
    played: Vec<veilrig_core::playback::Played>,
    dropped: bool,
}

/// How long his answer is, in samples.
const ANSWER: usize = 7 * SAMPLE_RATE as usize;

#[async_trait::async_trait]
impl Tts for Air {
    fn name(&self) -> &str {
        "air"
    }
    async fn speak(&self, _: &str) -> veilrig_core::Result<()> {
        self.state.lock().unwrap().speaking = true;
        while self.state.lock().unwrap().speaking {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }
    fn pause(&self) {
        self.state.lock().unwrap().paused = true;
    }
    fn resume(&self) {
        self.state.lock().unwrap().paused = false;
    }
    fn stop(&self) {
        let mut s = self.state.lock().unwrap();
        (s.speaking, s.dropped) = (false, true);
    }
    fn take_played(&self, out: &mut Vec<veilrig_core::playback::Played>) -> bool {
        out.append(&mut self.state.lock().unwrap().played);
        true
    }
}

/// Syllables of changing pitch and loudness.
fn babble(i: usize, hz: f32) -> f32 {
    let t = i as f32 / SAMPLE_RATE as f32;
    let k = (t / 0.21) as usize;
    let part = (t / 0.21).fract();
    if part > 0.8 || k % 9 == 7 {
        return 0.0;
    }
    let f = hz * (1.0 + 0.1 * (k * 7 % 5) as f32);
    let loud = 0.12 + 0.05 * (k * 3 % 4) as f32;
    let sum: f32 = (1..18)
        .map(|h| (std::f32::consts::TAU * f * h as f32 * t).sin() / (1.0 + ((h + k) % 6) as f32))
        .sum();
    loud * (std::f32::consts::PI * part / 0.8).sin() * sum
}

struct Talk {
    from_ms: usize,
    ms: usize,
}

struct Heard {
    events: Vec<(Duration, VoiceEvent)>,
    air: Arc<Air>,
    session: Option<veilrig_agent::Session>,
}

impl Heard {
    fn at(&self, want: &VoiceEvent) -> Option<Duration> {
        self.events.iter().find(|(_, e)| e == want).map(|(t, _)| *t)
    }
    fn has(&self, want: &VoiceEvent) -> bool {
        self.at(want).is_some()
    }
    fn complete(&self) -> bool {
        let s = self.air.state.lock().unwrap();
        s.said >= ANSWER && !s.dropped
    }
}

const HIS_WORDS: &str = "The horse is almost ready and the legs are next";

/// He gives a long answer; the others talk at their times. Returns after `ms`.
async fn over_the_air(
    c: impl FnOnce(VoiceController) -> VoiceController,
    ag: Agent,
    stt: Arc<Script>,
    echo: f32,
    others: Vec<Talk>,
    ms: usize,
) -> Heard {
    let air = Arc::new(Air::default());
    let speaker = Arc::new(Speaker::new(air.clone(), 500));
    let cfg = VoiceConfig {
        barge_in: BargeIn::Auto,
        ..cfg()
    };
    let c = c(VoiceController::new(ag, stt, cfg).with_speaker(speaker.clone()));
    let (tx, rx) = mpsc::unbounded_channel();
    let (etx, mut erx) = mpsc::unbounded_channel();
    let a = air.clone();
    let start = std::time::Instant::now();
    let feed = tokio::spawn(async move {
        let mut meter = veilrig_core::playback::LevelMeter::new(SAMPLE_RATE);
        let delay = 90 * 16;
        for n in 0..ms / 20 {
            if n == 15 {
                speaker.say(HIS_WORDS);
            }
            let due = Duration::from_millis(20 * n as u64);
            tokio::time::sleep(due.saturating_sub(start.elapsed())).await;
            let chunk: Vec<i16> = {
                let mut s = a.state.lock().unwrap();
                let begin = s.out.len();
                for i in 0..320 {
                    let x = if s.speaking && !s.paused {
                        s.said += 1;
                        babble(s.said, 110.0)
                    } else {
                        0.0
                    };
                    s.out.push(x);
                    if let Some(l) = meter.push(x) {
                        let at = std::time::Instant::now() + Duration::from_micros(62 * i);
                        s.played.push((at, l));
                    }
                }
                if s.said >= ANSWER {
                    s.speaking = false;
                }
                (begin..begin + 320)
                    .map(|i| {
                        let him = i.checked_sub(delay).map_or(0.0, |i| echo * s.out[i]);
                        let them = others
                            .iter()
                            .find(|t| (t.from_ms * 16..(t.from_ms + t.ms) * 16).contains(&i))
                            .map_or(0.0, |t| 1.6 * babble(i - t.from_ms * 16, 205.0));
                        let hiss = ((i * 7919) % 211) as f32 / 211.0 * 0.002 - 0.001;
                        ((him + them + hiss) * 32767.0).clamp(-32768.0, 32767.0) as i16
                    })
                    .collect()
            };
            if tx.send(chunk).is_err() {
                return;
            }
        }
    });
    let events = tokio::spawn(async move {
        let mut all = vec![];
        while let Some(e) = erx.recv().await {
            all.push((start.elapsed(), e));
        }
        all
    });
    let session = tokio::time::timeout(Duration::from_secs(40), c.run(rx, etx))
        .await
        .expect("voice loop hung");
    feed.await.unwrap();
    Heard {
        events: events.await.unwrap(),
        air,
        session,
    }
}

fn millis(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_addition_over_his_voice_stops_him_and_reaches_the_task() {
    // With a loudspeaker and with headphones.
    for echo in [0.4, 0.0] {
        let stt = Script::same(&["I also want a human riding the horse."; 4]);
        let got = Arc::new(Mutex::new(vec![]));
        let g = got.clone();
        let o = over_the_air(
            |c| {
                c.busy_when(|| true).on_request(move |t| {
                    g.lock().unwrap().push(t.to_string());
                    true
                })
            },
            agent(1).0,
            stt,
            echo,
            vec![Talk {
                from_ms: 3_000,
                ms: 1_800,
            }],
            6_500,
        )
        .await;
        let hushed = o.at(&VoiceEvent::Hushed).expect("he goes quiet");
        assert!(
            hushed > millis(3_050) && hushed < millis(3_700),
            "echo {echo}: {hushed:?}"
        );
        assert_eq!(
            *got.lock().unwrap(),
            ["I also want a human riding the horse."]
        );
        assert!(o.has(&VoiceEvent::BargeIn) && !o.has(&VoiceEvent::GoesOn));
        assert!(!o.complete(), "the rest is not said");
        assert!(!o.air.state.lock().unwrap().paused);
        let done = o.at(&VoiceEvent::Handled).unwrap();
        println!(
            "echo {echo}: quiet after {:?}, acted on {:?} after the last word",
            hushed - millis(3_000),
            done - millis(4_800)
        );
        assert!(done < millis(5_600), "{done:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_for_him_only_makes_him_wait_a_moment() {
    let cases: [(Arc<Script>, usize); 3] = [
        // Said to somebody else.
        (Script::same(&["the soup is ready"; 4]), 900),
        // A cough.
        (
            Arc::new(Script {
                speech: false,
                ..Script::of(&[("", "")])
            }),
            300,
        ),
        // A television that goes on: he does not wait for its end.
        (Script::same(&["and the weather was nice"; 8]), 3_400),
    ];
    for (n, (stt, ms)) in cases.into_iter().enumerate() {
        let (ag, provider) = agent(1);
        let talk = vec![Talk { from_ms: 3_000, ms }];
        let o = over_the_air(|c| c, ag, stt, 0.4, talk, 12_000).await;
        let hushed = o.at(&VoiceEvent::Hushed).expect("he goes quiet");
        let on = o.at(&VoiceEvent::GoesOn).expect("and goes on");
        println!("case {n}: waited {:?}", on - hushed);
        if ms > 2_000 {
            assert!(on < millis(3_000 + ms as u64), "case {n}: {on:?}");
        } else {
            assert!(on < millis(3_000 + ms as u64 + 900), "case {n}: {on:?}");
        }
        assert!(o.complete(), "case {n}: nothing of his answer is lost");
        assert!(!o.has(&VoiceEvent::BargeIn) && o.session.is_none());
        assert!(provider.requests().is_empty());
        assert!(!format!("{:?}", o.events).contains("soup"), "no trace");
        let times = o.events.iter().filter(|e| e.1 == VoiceEvent::Hushed);
        assert!(times.count() <= 3, "case {n}: he does not stutter");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_talks_so_he_never_stops() {
    let stt = Script::same(&[HIS_WORDS; 4]);
    let o = over_the_air(|c| c, agent(1).0, stt, 0.7, vec![], 8_500).await;
    assert!(!o.has(&VoiceEvent::Hushed), "{:?}", o.events);
    assert!(o.complete());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_over_his_own_voice_never_approves() {
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(20)));
    let b2 = b.clone();
    let q = std::thread::spawn(move || {
        b2.confirm(&Action::Type { text: "x".into() }, "this sends the email")
    });
    while b.pending().is_none() {
        tokio::time::sleep(millis(5)).await;
    }
    let b3 = b.clone();
    let talk = vec![Talk {
        from_ms: 3_000,
        ms: 1_000,
    }];
    let stt = Script::same(&["JV, yes, send it"; 4]);
    let o = over_the_air(|c| c.with_confirms(b3), agent(1).0, stt, 0.4, talk, 6_000).await;
    assert!(o.has(&VoiceEvent::Hushed) && o.has(&VoiceEvent::GoesOn));
    assert!(!o.has(&VoiceEvent::Answered(true)));
    assert!(b.pending().is_some(), "still waiting");
    b.resolve(false);
    assert!(!q.join().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_known_voice_may_say_anything_over_him_and_another_voice_may_not() {
    for (amp, works) in [(1.0, true), (0.0, false)] {
        // The stand-in for the voice model only says yes or no here.
        struct Fixed(f32);
        impl veilrig_voice::VoiceId for Fixed {
            fn embed(&self, _: &Pcm) -> Option<Vec<f32>> {
                Some(vec![self.0, 1.0 - self.0])
            }
        }
        let print = veilrig_voice::VoicePrint::new(&[vec![1.0, 0.0]]).unwrap();
        // Does not sound like a request at all.
        let stt = Script::same(&["the rider should wear a hat"; 6]);
        let talk = vec![Talk {
            from_ms: 3_000,
            ms: 1_900,
        }];
        let o = over_the_air(
            |c| {
                c.with_owner(Arc::new(Fixed(amp)), print)
                    .on_request(|_| true)
            },
            agent(1).0,
            stt,
            0.4,
            talk,
            6_500,
        )
        .await;
        assert_eq!(o.has(&VoiceEvent::Handled), works, "{:?}", o.events);
        assert_eq!(o.has(&VoiceEvent::GoesOn), !works);
    }
}

#[tokio::test]
async fn closing_the_microphone_never_leaves_him_silent() {
    let air = Arc::new(Air::default());
    let speaker = Arc::new(Speaker::new(air.clone(), 500));
    let c =
        VoiceController::new(agent(1).0, Script::same(&[]), cfg()).with_speaker(speaker.clone());
    speaker.say(HIS_WORDS);
    tokio::time::sleep(millis(30)).await;
    let (_tx, rx) = mpsc::unbounded_channel();
    let (etx, _erx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { c.run(rx, etx).await });
    tokio::time::sleep(millis(50)).await;
    assert!(speaker.pause() && speaker.is_paused() && speaker.is_speaking());
    // A new text waits like the old one.
    speaker.say("Another thing.");
    assert!(speaker.is_paused() && air.state.lock().unwrap().paused);
    task.abort();
    let _ = task.await;
    assert!(!speaker.is_paused() && !air.state.lock().unwrap().paused);
    speaker.pause();
    speaker.stop();
    assert!(!speaker.is_speaking() && !speaker.is_paused());
    assert!(!air.state.lock().unwrap().paused);
    assert!(!speaker.pause(), "nothing to pause");
}
