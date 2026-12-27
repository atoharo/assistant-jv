//! [`ModelProvider`] over `POST /v1/responses`, within the limits of ChatGPT plan use: always
//! `store: false` and `stream: true`, the whole history every time, tools inside a namespace.

use crate::problem::{AuthError, Problem};
use crate::{ChatGpt, Wish, classify, error_code, guard};
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;
use veilrig_core::EncodedImage;
use veilrig_core::model::*;
use veilrig_core::sse::SseParser;

/// Plan use only accepts function tools that are grouped in a namespace.
const NAMESPACE: &str = "assistant";
/// Turns whose reasoning is remembered.
const MAX_TURNS: usize = 300;

/// After an answer is complete, its last bytes are awaited this long, so that the connection can be
/// used again.
const LAST_BYTES: std::time::Duration = std::time::Duration::from_secs(3);

/// What a model is asked for so that it answers sooner. Not every model or plan takes it: what was
/// refused is remembered here and not asked for again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Wishes {
    /// How much to think when somebody is only talking, and when there is work to do.
    talking: Option<&'static str>,
    working: Option<&'static str>,
    /// Ask for short answers.
    short: bool,
}

impl Default for Wishes {
    fn default() -> Self {
        Self {
            talking: Some("none"),
            working: Some("low"),
            short: true,
        }
    }
}

impl Wishes {
    const NOTHING: Self = Self {
        talking: None,
        working: None,
        short: false,
    };

    /// What the list of models says about one, where it says something.
    pub fn listed(model: &Value) -> Self {
        let mut w = Self::default();
        if let Some(levels) = model["supported_reasoning_levels"].as_array() {
            let has = |l: &&str| levels.iter().any(|x| x["effort"] == **l || *x == **l);
            w.talking = ["none", "minimal", "low"].into_iter().find(|l| has(l));
            w.working = ["low"].into_iter().find(|l| has(l));
        }
        w.short = model["support_verbosity"] != false;
        w
    }

    fn effort(&self, req: &ModelRequest) -> Option<&'static str> {
        if req.quick {
            self.talking
        } else {
            self.working
        }
    }

    /// After a refusal: what is left to ask for. An unknown reason ends all wishes at once, so that
    /// nobody waits for one attempt after another.
    fn without(self, refused: Option<Wish>, req: &ModelRequest) -> Self {
        let mut w = self;
        match refused {
            Some(Wish::Verbosity) if self.short => w.short = false,
            Some(Wish::Effort) if req.quick && self.talking != self.working => {
                w.talking = self.working
            }
            Some(Wish::Effort) if self.effort(req).is_some() => {
                (w.talking, w.working) = (None, None)
            }
            _ => w = Self::NOTHING,
        }
        w
    }
}

/// One finished model turn exactly as it was sent to us. With `store: false` OpenAI keeps
/// nothing, so the (encrypted) reasoning behind a tool call has to be sent back with it.
struct Turn {
    /// The client id and model it belongs to: nobody else can read its reasoning.
    owner: String,
    calls: Vec<String>,
    items: Vec<Value>,
}

type Turns = Arc<Mutex<VecDeque<Turn>>>;

pub struct Provider {
    gpt: ChatGpt,
    model: Option<String>,
    first: OnceLock<String>,
    turns: Turns,
    /// Set once the API turned out not to take pictures inside a tool's output.
    pictures_apart: AtomicBool,
}

impl Provider {
    pub fn new(gpt: ChatGpt, model: Option<String>) -> Self {
        Self {
            gpt,
            model: model.filter(|m| !m.trim().is_empty()),
            first: OnceLock::new(),
            turns: Turns::default(),
            pictures_apart: AtomicBool::new(false),
        }
    }
}

fn picture(img: &EncodedImage) -> Value {
    let mut v = json!({
        "type": "input_image",
        "image_url": format!("data:{};base64,{}", img.mime, img.data),
    });
    // "high" keeps every pixel up to these limits, which clicking needs. Beyond them it would
    // shrink the picture, so leave the choice to the model's own default.
    let patches = u64::from(img.width.div_ceil(32)) * u64::from(img.height.div_ceil(32));
    if img.width <= 2048 && img.height <= 2048 && patches <= 2500 {
        v["detail"] = json!("high");
    }
    v
}

/// The history as Responses input items.
struct Input {
    items: Vec<Value>,
    /// Remembered reasoning was included.
    replayed: bool,
    /// Some tool output has a picture inside.
    pictures_in_output: bool,
}

fn convert(messages: &[Message], turns: &VecDeque<Turn>, owner: &str, apart: bool) -> Input {
    let mut out: Vec<Value> = vec![];
    let mut replayed = false;
    let mut pictures_in_output = false;
    for m in messages {
        if m.role == Role::Assistant {
            let calls: Vec<&str> = m
                .content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .collect();
            let turn = turns.iter().find(|t| {
                t.owner == owner
                    && !calls.is_empty()
                    && t.calls.len() >= calls.len()
                    && t.calls.iter().zip(&calls).all(|(a, b)| a == b)
            });
            if let (Some(turn), Some(last)) = (turn, calls.last()) {
                // The person may have interrupted the turn: send it up to the last call that ran.
                let end = turn.items.iter().position(|i| i["call_id"] == *last);
                out.extend(turn.items.iter().take(end.map_or(0, |e| e + 1)).cloned());
                replayed = true;
                continue;
            }
        }
        let mut parts: Vec<Value> = vec![];
        for b in &m.content {
            match (b, m.role) {
                (ContentBlock::Text { text }, _) if text.is_empty() => {}
                (ContentBlock::Text { text }, Role::Assistant) => {
                    out.push(json!({"role": "assistant", "content": text}));
                }
                (ContentBlock::Text { text }, Role::User) => {
                    parts.push(json!({"type": "input_text", "text": text}));
                }
                (ContentBlock::Image { image }, Role::User) => parts.push(picture(image)),
                (ContentBlock::Image { .. }, Role::Assistant) => {}
                (ContentBlock::ToolUse { id, name, input }, _) => out.push(json!({
                    "type": "function_call",
                    "call_id": id,
                    "namespace": NAMESPACE,
                    "name": name,
                    "arguments": if input.is_null() { "{}".into() } else { input.to_string() },
                })),
                (
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    },
                    _,
                ) => {
                    let mut text = String::new();
                    let mut pictures = vec![];
                    for c in content {
                        match c {
                            ContentBlock::Text { text: t } => {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(t);
                            }
                            ContentBlock::Image { image } => pictures.push(picture(image)),
                            _ => {}
                        }
                    }
                    let text = match (is_error, text.is_empty()) {
                        (true, true) => "error".into(),
                        (true, false) => format!("error: {text}"),
                        (false, true) => "ok".into(),
                        (false, false) => text,
                    };
                    let output = if apart || pictures.is_empty() {
                        parts.extend(pictures);
                        json!(text)
                    } else {
                        pictures_in_output = true;
                        pictures.insert(0, json!({"type": "input_text", "text": text}));
                        json!(pictures)
                    };
                    out.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_use_id,
                        "output": output,
                    }));
                }
            }
        }
        if !parts.is_empty() {
            out.push(json!({"role": "user", "content": parts}));
        }
    }
    Input {
        items: pair_up(out),
        replayed,
        pictures_in_output,
    }
}

/// The API refuses a tool call without an output, and an output without its call.
fn pair_up(items: Vec<Value>) -> Vec<Value> {
    let ids = |kind: &str| -> HashSet<String> {
        items
            .iter()
            .filter(|i| i["type"] == kind)
            .filter_map(|i| Some(i["call_id"].as_str()?.to_string()))
            .collect()
    };
    let (calls, outputs) = (ids("function_call"), ids("function_call_output"));
    let has =
        |set: &HashSet<String>, i: &Value| i["call_id"].as_str().is_some_and(|c| set.contains(c));
    let mut out = Vec::with_capacity(items.len());
    for i in items {
        if i["type"] == "function_call_output" && !has(&calls, &i) {
            continue;
        }
        let missing = (i["type"] == "function_call" && !has(&outputs, &i)).then(|| {
            json!({"type": "function_call_output", "call_id": i["call_id"], "output": "not run"})
        });
        out.push(i);
        out.extend(missing);
    }
    out
}

/// `temperature`, `max_tokens` and `service_tier` are left out on purpose: plan use refuses them.
/// `wishes`: think only a little and be brief. A person is waiting, and every step on the screen is
/// checked with the next picture anyway.
fn build_body(model: &str, req: &ModelRequest, input: &[Value], wishes: Wishes) -> Value {
    let mut body = json!({"model": model, "store": false, "stream": true, "input": input});
    if let Some(effort) = wishes.effort(req) {
        body["reasoning"] = json!({"effort": effort});
    }
    if wishes.short {
        body["text"] = json!({"verbosity": "low"});
    }
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        body["instructions"] = json!(s);
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                    // Strict mode would make the model fill in every optional argument.
                    "strict": false,
                })
            })
            .collect();
        body["tools"] = json!([{
            "type": "namespace",
            "name": NAMESPACE,
            "description": "Everything the assistant can do on this computer and with the person's connections.",
            "tools": tools,
        }]);
    }
    body
}

#[async_trait]
impl ModelProvider for Provider {
    fn name(&self) -> &str {
        "chatgpt"
    }

    fn model(&self) -> &str {
        self.model
            .as_deref()
            .or(self.first.get().map(String::as_str))
            .unwrap_or("default")
    }

    async fn warm(&self) {
        self.gpt.warm(self.model.is_none()).await
    }

    async fn stream(&self, req: ModelRequest) -> veilrig_core::Result<ChunkStream> {
        let model = match &self.model {
            Some(m) => m.clone(),
            None => {
                let m = self.gpt.first_model().await?;
                let _ = self.first.set(m.clone());
                m
            }
        };
        let owner = format!("{} {model}", self.gpt.client_id());
        let mut apart = self.pictures_apart.load(Ordering::Relaxed);
        let known = guard(&self.gpt.0.wishes).get(&owner).copied();
        let known = known.unwrap_or_default();
        let mut wishes = known;
        let (mut tried_apart, mut forgot) = (false, false);
        let resp = loop {
            let input = convert(&req.messages, &guard(&self.turns), &owner, apart);
            let body = Bytes::from(serde_json::to_vec(&build_body(
                &model,
                &req,
                &input.items,
                wishes,
            ))?);
            let f = match self.gpt.call("/responses", Some(body)).await {
                Ok(r) => break r,
                Err(f) => f,
            };
            if f.code == "invalid_encrypted_content" && input.replayed && !forgot {
                // The remembered reasoning cannot be read any more: go on without it.
                forgot = true;
                guard(&self.turns).retain(|t| t.owner != owner);
            } else if f.status == 400
                && wishes != Wishes::NOTHING
                && (f.unwanted.is_some() || !input.pictures_in_output || tried_apart)
                && !matches!(
                    f.code.as_str(),
                    "context_length_exceeded" | "model_not_found"
                )
            {
                wishes = wishes.without(f.unwanted, &req);
            } else if f.status == 400
                && !matches!(
                    f.code.as_str(),
                    "context_length_exceeded" | "model_not_found"
                )
                && input.pictures_in_output
                && !tried_apart
            {
                // Not the same request again: the pictures move to a message after the outputs.
                tried_apart = true;
                apart = true;
            } else {
                if f.code == "model_not_found" {
                    *guard(&self.gpt.0.first_model) = None;
                }
                return Err(f.error.into());
            }
        };
        if wishes != known {
            guard(&self.gpt.0.wishes).insert(owner.clone(), wishes);
        }
        if tried_apart {
            self.pictures_apart.store(true, Ordering::Relaxed);
        }
        // Read in a task of its own. The agent runs each tool while the answer is still coming
        // in; without this a slow tool would leave the connection unread until it drops.
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(read_stream(resp, tx, owner, self.turns.clone()));
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            let chunk: Result<ModelChunk, AuthError> = rx.recv().await?;
            Some((chunk.map_err(Into::into), rx))
        })
        .boxed())
    }
}

type Sender = mpsc::UnboundedSender<Result<ModelChunk, AuthError>>;

async fn read_stream(resp: reqwest::Response, tx: Sender, owner: String, turns: Turns) {
    let mut bytes = resp.bytes_stream();
    let mut parser = SseParser::default();
    let mut reader = Reader {
        owner,
        turns,
        items: vec![],
        calls: vec![],
    };
    let end = loop {
        let next = tokio::select! {
            _ = tx.closed() => return, // nobody is listening any more: hang up
            next = bytes.next() => next,
        };
        let (events, last) = match next {
            Some(Ok(b)) => (parser.feed(&b), false),
            Some(Err(_)) => break Err(Problem::Offline.into()),
            None => (parser.finish().into_iter().collect(), true),
        };
        let mut finished = None;
        for ev in events {
            match reader.event(ev.data.trim()) {
                Ok(None) => {}
                Ok(Some(done @ ModelChunk::Done { .. })) => finished = Some(Ok(done)),
                Ok(Some(chunk)) => {
                    let _ = tx.send(Ok(chunk));
                }
                Err(e) => finished = Some(Err(e)),
            }
            if finished.is_some() {
                break;
            }
        }
        if let Some(f) = finished {
            break f;
        }
        if last {
            // Only `response.completed` means success.
            break Err(Problem::Offline.into());
        }
    };
    let complete = end.is_ok();
    let _ = tx.send(end);
    if complete {
        // Hanging up here would cost the next request a new connection.
        let rest = async { while let Some(Ok(_)) = bytes.next().await {} };
        let _ = tokio::time::timeout(LAST_BYTES, rest).await;
    }
}

struct Reader {
    owner: String,
    turns: Turns,
    items: Vec<Value>,
    calls: Vec<String>,
}

impl Reader {
    fn event(&mut self, data: &str) -> Result<Option<ModelChunk>, AuthError> {
        if data.is_empty() || data == "[DONE]" {
            return Ok(None);
        }
        let unreadable =
            || AuthError::other("ChatGPT sent an answer I could not read. Please try again.");
        let mut v: Value = serde_json::from_str(data).map_err(|_| unreadable())?;
        match v["type"].as_str().unwrap_or("") {
            "response.output_text.delta" | "response.refusal.delta" => Ok(v["delta"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|t| ModelChunk::TextDelta(t.to_string()))),
            "response.output_item.done" => {
                let item = v["item"].take();
                self.item(item).map_err(|_| unreadable())
            }
            "response.completed" => {
                let count = |name: &str| {
                    let n = v["response"]["usage"][name].as_u64().unwrap_or(0);
                    u32::try_from(n).unwrap_or(u32::MAX)
                };
                Ok(Some(ModelChunk::Done {
                    stop_reason: if self.calls.is_empty() {
                        StopReason::EndTurn
                    } else {
                        StopReason::ToolUse
                    },
                    usage: Usage {
                        input_tokens: count("input_tokens"),
                        output_tokens: count("output_tokens"),
                    },
                }))
            }
            "response.failed" => Err(stream_failure(&v["response"])),
            "response.incomplete" => Err(AuthError::other(
                "ChatGPT stopped before the answer was finished. Please try again.",
            )),
            "error" => Err(stream_failure(&v)),
            _ => Ok(None),
        }
    }

    fn item(&mut self, item: Value) -> Result<Option<ModelChunk>, ()> {
        let kind = item["type"].as_str().unwrap_or("");
        let mut chunk = None;
        match kind {
            "message" => {}
            // Without its encrypted part it would point at something OpenAI did not keep.
            "reasoning" if item["encrypted_content"].is_string() => {}
            "function_call" => {
                let text = |k: &str| {
                    item[k]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                let (id, name) = (text("call_id").ok_or(())?, text("name").ok_or(())?);
                let input = match item["arguments"].as_str().map(str::trim) {
                    None | Some("") => json!({}),
                    Some(a) => serde_json::from_str(a).map_err(|_| ())?,
                };
                self.calls.push(id.clone());
                chunk = Some(ModelChunk::ToolCall { id, name, input });
            }
            _ => return Ok(None),
        }
        self.items.push(item);
        if chunk.is_some() {
            // Remember it now: the person may interrupt before the answer is complete.
            let mut turns = guard(&self.turns);
            turns.retain(|t| t.calls.first() != self.calls.first());
            turns.push_back(Turn {
                owner: self.owner.clone(),
                calls: self.calls.clone(),
                items: self.items.clone(),
            });
            while turns.len() > MAX_TURNS {
                turns.pop_front();
            }
        }
        Ok(chunk)
    }
}

fn stream_failure(v: &Value) -> AuthError {
    let code = error_code(v);
    tracing::warn!(code, "ChatGPT ended an answer with an error");
    classify(0, &code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(width: u32) -> ContentBlock {
        ContentBlock::Image {
            image: EncodedImage {
                mime: "image/jpeg".into(),
                data: "AAAA".into(),
                width,
                height: 800,
            },
        }
    }

    fn call(id: &str) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.into(),
            name: "click".into(),
            input: json!({"x": 1}),
        }
    }

    fn result(id: &str, content: Vec<ContentBlock>, is_error: bool) -> ContentBlock {
        ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content,
            is_error,
        }
    }

    fn user(content: Vec<ContentBlock>) -> Message {
        Message {
            role: Role::User,
            content,
        }
    }

    #[test]
    fn history_becomes_input_items_with_pictures() {
        let history = [
            user(vec![ContentBlock::text("go"), img(1280)]),
            Message::assistant(vec![ContentBlock::text("ok"), call("a"), call("b")]),
            user(vec![
                result("a", vec![], false),
                result("b", vec![ContentBlock::text("seen"), img(4000)], true),
                ContentBlock::text("Current screen"),
            ]),
        ];
        let got = convert(&history, &VecDeque::new(), "me", false);
        assert!(got.pictures_in_output && !got.replayed);
        let url = "data:image/jpeg;base64,AAAA";
        let call = |id: &str| {
            json!({"type": "function_call", "call_id": id, "namespace": NAMESPACE,
                   "name": "click", "arguments": "{\"x\":1}"})
        };
        assert_eq!(
            json!(got.items),
            json!([
                {"role": "user", "content": [
                    {"type": "input_text", "text": "go"},
                    {"type": "input_image", "image_url": url, "detail": "high"}]},
                {"role": "assistant", "content": "ok"},
                call("a"),
                call("b"),
                {"type": "function_call_output", "call_id": "a", "output": "ok"},
                {"type": "function_call_output", "call_id": "b", "output": [
                    {"type": "input_text", "text": "error: seen"},
                    {"type": "input_image", "image_url": url}]},
                {"role": "user", "content": [{"type": "input_text", "text": "Current screen"}]},
            ])
        );
        // The other way of sending the same pictures.
        let got = convert(&history, &VecDeque::new(), "me", true);
        assert!(!got.pictures_in_output);
        assert_eq!(got.items[5]["output"], "error: seen");
        assert_eq!(got.items[6]["content"][0]["type"], "input_image");
        assert_eq!(got.items[6]["content"][1]["text"], "Current screen");
    }

    #[test]
    fn a_remembered_turn_is_sent_back_as_it_came_up_to_the_last_call_that_ran() {
        let item =
            |id: &str| json!({"type": "function_call", "call_id": id, "id": format!("fc_{id}")});
        let think = json!({"type": "reasoning", "id": "rs", "encrypted_content": "x"});
        let turns = VecDeque::from([Turn {
            owner: "me".into(),
            calls: vec!["a".into(), "b".into()],
            items: vec![think.clone(), item("a"), item("b")],
        }]);
        let history = [
            Message::assistant(vec![call("a")]),
            user(vec![result("a", vec![], false)]),
        ];
        let got = convert(&history, &turns, "me", false);
        assert!(got.replayed);
        assert_eq!(got.items[..2], [think, item("a")]);
        assert_eq!(got.items.len(), 3);
        // Another account or model cannot use it.
        let got = convert(&history, &turns, "someone else", false);
        assert!(!got.replayed);
        assert_eq!(got.items.len(), 2);
    }

    #[test]
    fn calls_and_outputs_always_come_in_pairs() {
        let history = [
            user(vec![result("gone", vec![], false)]),
            Message::assistant(vec![call("a")]),
        ];
        let got = convert(&history, &VecDeque::new(), "me", false).items;
        assert_eq!(got.len(), 2);
        assert_eq!(got[1]["type"], "function_call_output");
        assert_eq!(got[1]["call_id"], "a");
    }
}
