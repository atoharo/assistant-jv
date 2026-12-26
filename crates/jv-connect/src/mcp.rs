//! A small MCP client over Streamable HTTP. It speaks both forms of the protocol: with the
//! `initialize` handshake (2025-03-26 to 2025-11-25) and without (2026-07-28). It only lists and
//! calls tools; it offers the server nothing (no sampling, no files, no questions).

use crate::net::{self, Http};
use base64::Engine;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use url::Url;
use veilrig_core::sse::SseParser;

const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";
const MAX_PAGES: usize = 10;
const MAX_TOOLS: usize = 200;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    /// Bytes of one answer.
    pub max_bytes: usize,
    /// Characters of one result that the model gets.
    pub max_chars: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(45),
            max_bytes: 4 << 20,
            max_chars: 20_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Challenge {
    pub metadata: Option<String>,
    pub scope: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// 401: sign in, or refresh.
    SignIn(Challenge),
    /// 403 `insufficient_scope`.
    MoreRights(Challenge),
    /// The server forgot our session; start again.
    Session,
    Timeout,
    /// JSON-RPC error; the text comes from the server.
    Server(i64, String),
    /// Our own words, to follow "X: ".
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub schema: Value,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub data: Option<Value>,
    pub is_error: bool,
}

pub struct Client {
    http: Http,
    url: Url,
    limits: Limits,
    next: AtomicU64,
    modern: bool,
    version: String,
    session: Option<String>,
}

fn is_modern_error(status: u16, code: i64) -> bool {
    matches!(code, -32022..=-32020) || (status == 404 && code == -32601)
}

impl Client {
    /// Connect: agree on the protocol. Nothing is kept when it fails.
    pub async fn open(
        http: Http,
        url: Url,
        limits: Limits,
        token: Option<&str>,
    ) -> Result<Self, Fail> {
        let mut c = Self {
            http,
            url,
            limits,
            next: AtomicU64::new(1),
            modern: false,
            version: LEGACY.into(),
            session: None,
        };
        let hello = json!({
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": {"name": "assistant-jv", "title": "Assistant JV", "version": env!("CARGO_PKG_VERSION")},
        });
        match c.request(token, "initialize", hello, &[]).await {
            Ok((v, session)) => {
                let version = v["protocolVersion"].as_str().unwrap_or(LEGACY);
                if !["2024-11-05", "2025-03-26", "2025-06-18", LEGACY].contains(&version) {
                    return Err(Fail::Other(
                        "it speaks a version of the protocol I do not know".into(),
                    ));
                }
                c.version = version.into();
                c.session = session;
                c.notify(token, "notifications/initialized").await?;
                Ok(c)
            }
            // No handshake here: the newer, stateless form.
            Err(Fail::Server(-32022..=-32020 | -32601, _)) => {
                c.modern = true;
                c.version = MODERN.into();
                Ok(c)
            }
            Err(e) => Err(e),
        }
    }

    fn post(&self, token: Option<&str>, body: &Value) -> reqwest::RequestBuilder {
        let mut r = self
            .http
            .for_url(&self.url)
            .post(self.url.clone())
            .header("accept", "application/json, text/event-stream")
            .json(body);
        if body["method"] != "initialize" {
            r = r.header("mcp-protocol-version", &self.version);
        }
        if let Some(s) = &self.session {
            r = r.header("mcp-session-id", s);
        }
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        r
    }

    async fn notify(&self, token: Option<&str>, method: &str) -> Result<(), Fail> {
        let send = self
            .post(token, &json!({"jsonrpc": "2.0", "method": method}))
            .send();
        let resp = tokio::time::timeout(self.limits.timeout, send)
            .await
            .map_err(|_| Fail::Timeout)?
            .map_err(|_| unreachable())?;
        match resp.status().as_u16() {
            401 => Err(Fail::SignIn(challenge(&resp))),
            _ => Ok(()),
        }
    }

    async fn request(
        &self,
        token: Option<&str>,
        method: &str,
        params: Value,
        headers: &[(String, String)],
    ) -> Result<(Value, Option<String>), Fail> {
        tokio::time::timeout(
            self.limits.timeout,
            self.request_now(token, method, params, headers),
        )
        .await
        .map_err(|_| Fail::Timeout)?
    }

    async fn request_now(
        &self,
        token: Option<&str>,
        method: &str,
        mut params: Value,
        headers: &[(String, String)],
    ) -> Result<(Value, Option<String>), Fail> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientInfo": {"name": "assistant-jv", "version": env!("CARGO_PKG_VERSION")},
                "io.modelcontextprotocol/clientCapabilities": {},
            });
        }
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut req = self.post(token, &body);
        if self.modern {
            req = req.header("mcp-method", method);
            for (k, v) in headers {
                req = req.header(k, v);
            }
        }
        let resp = req.send().await.map_err(|_| unreachable())?;
        let status = resp.status().as_u16();
        match status {
            401 => return Err(Fail::SignIn(challenge(&resp))),
            403 if www(&resp).contains("insufficient_scope") => {
                return Err(Fail::MoreRights(challenge(&resp)));
            }
            300..=399 => {
                return Err(Fail::Other(
                    "it has moved to another address; please ask for the new one".into(),
                ));
            }
            _ => {}
        }
        let session = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let events = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.to_ascii_lowercase().starts_with("text/event-stream"));
        if events && status == 200 {
            return Ok((self.read_events(resp, id).await?, session));
        }
        let bytes = net::body(resp, self.limits.max_bytes)
            .await
            .map_err(|e| Fail::Other(e.to_string()))?;
        let answer: Option<Value> = serde_json::from_slice(&bytes).ok();
        if let Some(v) = &answer
            && let Some(e) = v.get("error").filter(|e| e.is_object())
        {
            let code = e["code"].as_i64().unwrap_or(0);
            // An old server answers an unknown session with 404 and any error body.
            // Some answer 400 with the general code -32000. Both refuse before doing anything.
            let forgot = (status == 404 && !is_modern_error(status, code))
                || (status == 400 && code == -32000);
            if forgot && self.session.is_some() {
                return Err(Fail::Session);
            }
            if status < 500 {
                return Err(rpc_error(e));
            }
        }
        match (status, answer) {
            (200, Some(v)) => Ok((result_of(v)?, session)),
            (404, _) if self.session.is_some() => Err(Fail::Session),
            (404 | 405, _) => Err(Fail::Other(
                "there is no connection service at that address; please check it".into(),
            )),
            (403, _) => Err(Fail::Other("it does not allow this".into())),
            (429, _) => Err(Fail::Other(
                "it is too busy; please try again in a minute".into(),
            )),
            (500..=599, _) => Err(Fail::Other(
                "it has a problem of its own at the moment".into(),
            )),
            _ => Err(Fail::Other("it gave an answer I do not understand".into())),
        }
    }

    async fn read_events(&self, resp: reqwest::Response, id: u64) -> Result<Value, Fail> {
        let mut parser = SseParser::default();
        let mut total = 0;
        let mut s = resp.bytes_stream();
        loop {
            let chunk = s.next().await;
            let evs = match &chunk {
                Some(Ok(b)) => {
                    total += b.len();
                    if total > self.limits.max_bytes {
                        return Err(Fail::Other(net::TOO_LARGE.into()));
                    }
                    parser.feed(b)
                }
                Some(Err(_)) => return Err(Fail::Other("the connection broke off".into())),
                None => parser.finish().into_iter().collect(),
            };
            for e in evs {
                let Ok(v) = serde_json::from_str::<Value>(&e.data) else {
                    continue;
                };
                // Progress notes and questions of the server are left alone.
                if v["id"] == json!(id) && v.get("method").is_none() {
                    return match v.get("error").filter(|e| e.is_object()) {
                        Some(e) => Err(rpc_error(e)),
                        None => result_of(v),
                    };
                }
            }
            if chunk.is_none() {
                return Err(Fail::Other("it ended without an answer".into()));
            }
        }
    }

    pub async fn tools(&self, token: Option<&str>) -> Result<Vec<ToolDef>, Fail> {
        let mut out: Vec<ToolDef> = vec![];
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let (v, _) = self.request(token, "tools/list", params, &[]).await?;
            for t in v["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"]
                    .as_str()
                    .filter(|n| !n.is_empty() && n.len() <= 128)
                else {
                    continue;
                };
                let schema = t["inputSchema"].clone();
                if self.modern && param_headers(&schema, &json!({})).is_none() {
                    tracing::warn!("a tool with invalid header notes was left out");
                    continue;
                }
                let hints = &t["annotations"];
                if out.len() < MAX_TOOLS && !out.iter().any(|o| o.name == name) {
                    out.push(ToolDef {
                        name: name.into(),
                        description: t["description"].as_str().unwrap_or("").into(),
                        schema,
                        read_only: hints["readOnlyHint"] == json!(true)
                            && hints["destructiveHint"] != json!(true),
                    });
                }
            }
            cursor = v["nextCursor"].as_str().map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn call(
        &self,
        token: Option<&str>,
        tool: &ToolDef,
        args: &Value,
    ) -> Result<Reply, Fail> {
        let mut headers = vec![("mcp-name".to_string(), header_value(&tool.name))];
        headers.extend(param_headers(&tool.schema, args).unwrap_or_default());
        let (v, _) = self
            .request(
                token,
                "tools/call",
                json!({"name": tool.name, "arguments": args}),
                &headers,
            )
            .await?;
        if v["resultType"] == "input_required" {
            return Err(Fail::Other(
                "it needs more information that I cannot give it here; please do this one on its own page"
                    .into(),
            ));
        }
        let mut text = vec![];
        for c in v["content"].as_array().into_iter().flatten() {
            text.push(match c["type"].as_str() {
                Some("text") => c["text"].as_str().unwrap_or("").to_string(),
                Some("image") => "[a picture, not shown]".into(),
                Some("audio") => "[a sound, not played]".into(),
                Some("resource") => c["resource"]["text"]
                    .as_str()
                    .unwrap_or("[a file, not shown]")
                    .to_string(),
                Some("resource_link") => format!(
                    "[link: {} {}]",
                    c["name"].as_str().unwrap_or(""),
                    c["uri"].as_str().unwrap_or("")
                ),
                _ => continue,
            });
        }
        let data = v.get("structuredContent").filter(|d| !d.is_null()).cloned();
        if text.is_empty()
            && let Some(d) = &data
        {
            text.push(d.to_string());
        }
        Ok(Reply {
            text: text.join("\n"),
            data,
            is_error: v["isError"] == json!(true),
        })
    }
}

fn unreachable() -> Fail {
    Fail::Other("I could not reach it; please check the internet connection".into())
}

fn rpc_error(e: &Value) -> Fail {
    Fail::Server(
        e["code"].as_i64().unwrap_or(0),
        e["message"].as_str().unwrap_or("").to_string(),
    )
}

fn result_of(mut v: Value) -> Result<Value, Fail> {
    match v.get_mut("result") {
        Some(r) if r.is_object() => Ok(r.take()),
        _ => Err(Fail::Other("it gave an answer I do not understand".into())),
    }
}

fn www(resp: &reqwest::Response) -> String {
    resp.headers()
        .get_all("www-authenticate")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ")
}

fn challenge(resp: &reqwest::Response) -> Challenge {
    let h = www(resp);
    Challenge {
        metadata: auth_param(&h, "resource_metadata"),
        scope: auth_param(&h, "scope"),
    }
}

/// `key="value"` or `key=value` in a `WWW-Authenticate` header.
fn auth_param(h: &str, key: &str) -> Option<String> {
    let mut rest = h;
    loop {
        let at = rest.find(key)?;
        let before = rest[..at].chars().next_back();
        let after = rest[at + key.len()..].trim_start();
        if before.is_none_or(|c| c == ' ' || c == ',')
            && let Some(v) = after.strip_prefix('=')
        {
            let v = v.trim_start();
            let v = match v.strip_prefix('"') {
                Some(q) => q.split('"').next()?,
                None => v.split([',', ' ']).next()?,
            };
            return (!v.is_empty()).then(|| v.to_string());
        }
        rest = &rest[at + key.len()..];
    }
}

/// Plain text as it is, everything else in the Base64 form of the specification.
fn header_value(s: &str) -> String {
    let plain = s.bytes().all(|b| b == b'\t' || (0x20..=0x7e).contains(&b))
        && s.trim() == s
        && !(s.starts_with("=?base64?") && s.ends_with("?="));
    if plain {
        s.into()
    } else {
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s)
        )
    }
}

/// The `x-mcp-header` arguments of a call. `None` when the server's notes are invalid.
fn param_headers(schema: &Value, args: &Value) -> Option<Vec<(String, String)>> {
    fn walk(s: &Value, a: &Value, out: &mut Vec<(String, Option<String>)>) -> Option<()> {
        let empty = Map::new();
        for (k, p) in s["properties"].as_object().unwrap_or(&empty) {
            if let Some(h) = p.get("x-mcp-header") {
                let h = h.as_str().filter(|h| {
                    !h.is_empty()
                        && h.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
                })?;
                if !matches!(p["type"].as_str(), Some("string" | "integer" | "boolean")) {
                    return None;
                }
                let name = format!("mcp-param-{}", h.to_ascii_lowercase());
                if out.iter().any(|o| o.0 == name) {
                    return None;
                }
                let v = match &a[k] {
                    Value::String(s) => Some(header_value(s)),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                out.push((name, v));
            }
            walk(p, &a[k], out)?;
        }
        Some(())
    }
    let mut out = vec![];
    walk(schema, args, &mut out)?;
    Some(out.into_iter().filter_map(|(k, v)| Some((k, v?))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sign_in_challenge() {
        let h = r#"Bearer realm="x", resource_metadata="https://a.example/.well-known/x", scope="read write""#;
        assert_eq!(
            auth_param(h, "resource_metadata").unwrap(),
            "https://a.example/.well-known/x"
        );
        assert_eq!(auth_param(h, "scope").unwrap(), "read write");
        assert_eq!(auth_param("Bearer error=x", "scope"), None);
        assert_eq!(
            auth_param("Bearer noscope=1, scope=a", "scope").unwrap(),
            "a"
        );
    }

    #[test]
    fn header_values_and_marked_parameters() {
        assert_eq!(header_value("us-west1"), "us-west1");
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        let s = json!({"properties": {"region": {"type": "string", "x-mcp-header": "Region"}, "n": {"type": "object", "properties": {"k": {"type": "integer", "x-mcp-header": "K"}}}}});
        assert_eq!(
            param_headers(&s, &json!({"region": "a\nb", "n": {"k": 4}}))
                .unwrap()
                .len(),
            2
        );
        assert!(param_headers(&s, &json!({})).unwrap().is_empty());
        let bad = json!({"properties": {"r": {"type": "string", "x-mcp-header": "a b"}}});
        assert!(param_headers(&bad, &json!({})).is_none());
    }
}
