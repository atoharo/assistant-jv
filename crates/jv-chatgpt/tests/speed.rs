//! How long a request takes, against a pretend server that is as far away as OpenAI is from the
//! Philippines. The measurement prints its numbers:
//!
//! ```bash
//! cargo test --release -p jv-chatgpt --test speed -- --ignored --nocapture
//! ```

use jv_chatgpt::{ChatGpt, Endpoints};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use veilrig_agent::{Agent, StartOptions};
use veilrig_core::config::{Config, SpeedProfile};
use veilrig_core::event::Event;
use veilrig_core::mock::MockPlatform;
use veilrig_core::{Frame, model::ModelProvider};

/// There and back.
const TRIP: Duration = Duration::from_millis(200);
/// How long the model thinks before its first word, whatever it is asked.
const THINKS: Duration = Duration::from_millis(500);
/// Upload speed: 10 Mbit/s.
const BYTES_PER_MS: usize = 1250;

#[derive(Default)]
struct Far {
    connections: AtomicUsize,
    /// Size of every request for an answer.
    asked: Mutex<Vec<usize>>,
    /// What to answer, in turn; the last one stays.
    script: Mutex<Vec<Vec<Value>>>,
}

impl Far {
    async fn start(self: Arc<Self>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                self.connections.fetch_add(1, SeqCst);
                let me = self.clone();
                tokio::spawn(async move {
                    // One trip for TCP and one for TLS, which this server does not have.
                    tokio::time::sleep(TRIP * 2).await;
                    me.serve(s).await
                });
            }
        });
        at
    }

    async fn serve(&self, mut s: TcpStream) -> Option<()> {
        s.set_nodelay(true).ok()?;
        loop {
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                head.push(s.read_u8().await.ok()?);
            }
            let head = String::from_utf8(head).ok()?.to_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: ")?.trim().parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; len];
            s.read_exact(&mut body).await.ok()?;
            tokio::time::sleep(TRIP + Duration::from_millis((len / BYTES_PER_MS) as u64)).await;
            if !head.starts_with("post /v1/responses") {
                let list = r#"{"models":[{"slug":"m","visibility":"list"}]}"#;
                let list = if head.starts_with("head") { "" } else { list };
                let n = list.len();
                let r = format!("HTTP/1.1 200 OK\r\ncontent-length: {n}\r\n\r\n{list}");
                s.write_all(r.as_bytes()).await.ok()?;
                continue;
            }
            self.asked.lock().unwrap().push(len);
            tokio::time::sleep(THINKS).await;
            let events = {
                let mut q = self.script.lock().unwrap();
                if q.len() > 1 {
                    q.remove(0)
                } else {
                    q[0].clone()
                }
            };
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").await.ok()?;
            for e in events {
                let e = format!("data: {e}\n\n");
                let chunk = format!("{:x}\r\n{e}\r\n", e.len());
                s.write_all(chunk.as_bytes()).await.ok()?;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            s.write_all(b"0\r\n\r\n").await.ok()?;
        }
    }
}

fn says(t: &str) -> Value {
    json!({"type": "response.output_text.delta", "delta": t})
}

fn calls(name: &str, args: Value) -> Value {
    static N: AtomicUsize = AtomicUsize::new(0);
    let id = format!("c{}", N.fetch_add(1, SeqCst));
    json!({"type": "response.output_item.done", "item": {"type": "function_call",
        "call_id": id, "name": name, "namespace": "assistant", "arguments": args.to_string()}})
}

fn answer(mut events: Vec<Value>) -> Vec<Value> {
    events.push(json!({"type": "response.completed", "response": {"usage": {}}}));
    events
}

/// A signed-in account without the sign-in.
fn account(at: &str) -> (ChatGpt, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("chatgpt.json"),
        json!({"client_id": "c", "sub": "u", "tokens": {"access": "a", "refresh": "r", "id": "i",
            "expires_at": 9_999_999_999u64, "scopes": ["chatgpt.tokens.use.direct"]}})
        .to_string(),
    )
    .unwrap();
    let gpt = ChatGpt::with_endpoints(dir.path(), Endpoints::local(at)).unwrap();
    (gpt, dir)
}

/// Lines of something like small text on coloured panels, so that the picture has a real size.
fn screen(version: usize) -> Frame {
    let (w, h) = (2560u32, 1600u32);
    let mut f = Frame::solid(w, h, [246, 247, 249, 255]);
    let mut seed = 7u32 + version as u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 16
    };
    for line in 0..h / 40 {
        let words = next() % 60 + 10;
        for letter in 0..words * 2 {
            if next() % 6 == 0 {
                continue;
            }
            let (x0, y0) = (60 + letter * 18, line * 40 + 8);
            for _ in 0..3 {
                let (dx, dy, tall) = (next() % 10, next() % 12, next() % 2 == 0);
                for i in 0..12 {
                    let (x, y) = if tall { (dx, i) } else { (i, dy) };
                    for (x, y) in [(x, y), (x + 1, y + 1)] {
                        let at = (((y0 + y) * w + x0 + x) * 4) as usize;
                        if x0 + x < w && at + 3 < f.rgba.len() {
                            f.rgba[at..at + 3].copy_from_slice(&[40, 44, 52]);
                        }
                    }
                }
            }
        }
    }
    f
}

/// What the app switches on, as far as this version knows it.
fn config() -> Config {
    let mut c: Config = serde_json::from_value(json!({
        "agent": {"picture_when_needed": true, "keep_images": KEEP}
    }))
    .unwrap();
    c.agent.show_overlay = false;
    c.agent.finish_what_was_asked = true;
    c.agent.speed = SpeedProfile::Fastest;
    c.agent.settle_max_ms = 700;
    c.agent.max_image_side = 1536;
    c
}

const KEEP: usize = 1;

async fn measure(what: &str, task: &str, script: Vec<Vec<Value>>, warm: bool) {
    let far = Arc::new(Far::default());
    *far.script.lock().unwrap() = script;
    let at = far.clone().start().await;
    let (gpt, _dir) = account(&at);
    let mock = Arc::new(MockPlatform::new(2560, 1600));
    let screens: Vec<Frame> = (0..6).map(screen).collect();
    let seen = far.clone();
    mock.set_frame_generator(move |_| screens[seen.asked.lock().unwrap().len().min(5)].clone());
    // The first request after a while: no connection is open.
    let provider: Arc<dyn ModelProvider> = gpt.provider(Some("m".into()));
    let agent = Agent::new(mock, provider, config());
    if warm {
        agent.note_activity();
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    let before = far.connections.load(SeqCst);
    let t = Instant::now();
    let s = agent.start(task, StartOptions::default());
    let (past, mut rx) = s.subscribe();
    let (mut word, mut action) = (None, None);
    let mut look = |e: &Event| {
        match e {
            Event::Thinking { .. } => {
                word.get_or_insert(t.elapsed().as_millis());
            }
            Event::ActionStarted { .. } => {
                action.get_or_insert(t.elapsed().as_millis());
            }
            _ => {}
        }
        matches!(e, Event::State { state } if state.is_terminal())
    };
    if !past.iter().any(&mut look) {
        while !look(&rx.recv().await.unwrap()) {}
    }
    let total = t.elapsed().as_millis();
    let sent = far.asked.lock().unwrap().clone();
    let show = |x: Option<u128>| x.map_or("-".into(), |x| format!("{x} ms"));
    println!(
        "{what:<34} first word {:>8}  first action {:>8}  end {total:>5} ms  requests {}  sent {:>4} KB  new connections {}",
        show(word),
        show(action),
        sent.len(),
        sent.iter().sum::<usize>() / 1024,
        far.connections.load(SeqCst) - before,
    );
    assert_eq!(s.wait().await.error, None);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement: run it by hand, in release"]
async fn how_long_requests_take() {
    let done = |s: &str| calls("done", json!({"summary": s}));
    let key = || calls("key", json!({"keys": "a"}));
    for warm in [false, true] {
        println!("spoken first: {warm}");
        measure(
            "question",
            "what is the capital of France?",
            vec![
                answer(vec![says("It is "), says("Paris.")]),
                answer(vec![done("")]),
            ],
            warm,
        )
        .await;
        measure(
            "one step, told in words",
            "press the blue button",
            vec![
                answer(vec![says("Right away."), key()]),
                answer(vec![says("It is pressed.")]),
                answer(vec![done("")]),
            ],
            warm,
        )
        .await;
        measure(
            "four steps",
            "fill in the form and then save it",
            vec![
                answer(vec![says("Right away."), key()]),
                answer(vec![key()]),
                answer(vec![key()]),
                answer(vec![key()]),
                answer(vec![done("It is saved.")]),
            ],
            warm,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_connection_serves_one_answer_after_another() {
    let far = Arc::new(Far::default());
    *far.script.lock().unwrap() = vec![answer(vec![says("Yes.")])];
    let at = far.clone().start().await;
    let (gpt, _dir) = account(&at);
    let p = gpt.provider(Some("m".into()));
    p.warm().await;
    for _ in 0..3 {
        let mut req = veilrig_core::model::ModelRequest::default();
        req.messages
            .push(veilrig_core::model::Message::user_text("Is it?"));
        assert_eq!(p.complete(req).await.unwrap().text(), "Yes.");
        // The last bytes arrive while the person listens.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(far.connections.load(SeqCst), 1);
}
