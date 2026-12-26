//! The pieces of the browser sign-in: the address to open, the page that catches the answer, and
//! the check of the signed ID token.

use crate::problem::{AuthError, Problem};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use ring::rand::SecureRandom;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

pub const NEW_CLIENT: &str = "dynamic_agent_client";
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const PATH: &str = "/auth/callback";
/// Windows refuses to open much longer addresses, so the optional ID token hint must fit in this.
const MAX_URL: usize = 2000;
/// How far this computer's clock may be off when checking the ID token's expiry.
const CLOCK_SLACK: u64 = 120;

/// The secrets of one sign-in attempt. Fresh every time.
pub struct Attempt {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

fn random() -> Result<String, AuthError> {
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| AuthError::from(Problem::Other))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

pub struct Ask<'a> {
    pub endpoint: &'a str,
    pub host_id: &'a str,
    pub redirect: &'a str,
    /// The issued client id when signing in again.
    pub client_id: Option<&'a str>,
    pub email: &'a str,
    pub id_token: Option<&'a str>,
    pub ask_consent: bool,
}

impl Attempt {
    pub fn new() -> Result<Self, AuthError> {
        Ok(Self {
            state: random()?,
            nonce: random()?,
            verifier: random()?,
        })
    }

    pub fn url(&self, ask: &Ask<'_>) -> Result<String, AuthError> {
        let challenge = URL_SAFE_NO_PAD.encode(ring::digest::digest(
            &ring::digest::SHA256,
            self.verifier.as_bytes(),
        ));
        let mut url = Url::parse(ask.endpoint).map_err(|_| AuthError::from(Problem::Other))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("client_id", ask.client_id.unwrap_or(NEW_CLIENT))
                .append_pair("ext_agent_host_id", ask.host_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", ask.redirect)
                .append_pair("scope", SCOPES)
                .append_pair("resource", RESOURCE)
                .append_pair("state", &self.state)
                .append_pair("nonce", &self.nonce)
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
            if ask.client_id.is_none() {
                q.append_pair("agent_name_hint", "Assistant JV");
            } else if !ask.email.is_empty() {
                q.append_pair("login_hint", ask.email);
            }
            if ask.ask_consent {
                q.append_pair("prompt", "consent");
            }
        }
        if let (Some(_), Some(id)) = (ask.client_id, ask.id_token) {
            let mut hinted = url.clone();
            hinted.query_pairs_mut().append_pair("id_token_hint", id);
            if hinted.as_str().len() <= MAX_URL {
                url = hinted;
            }
        }
        Ok(url.into())
    }
}

/// Listen on this computer only. The usual port first, any free one if it is taken.
pub async fn listen(port: u16) -> Result<(TcpListener, u16), AuthError> {
    let l = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| {
            AuthError::other(
                "I could not get ready for the sign-in. Close other apps that are signing in and try again.",
            )
        })?,
    };
    let port = l
        .local_addr()
        .map_err(|_| AuthError::from(Problem::Other))?
        .port();
    Ok((l, port))
}

pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{PATH}")
}

/// The browser came back with the right state. It is still waiting for a page.
pub struct Callback {
    pub params: HashMap<String, String>,
    browser: TcpStream,
}

/// Wait for the one request that carries our state. Everything else (a favicon, a stray tab, a
/// connection that says nothing) gets a short answer and does not end the wait. Dropping the
/// future closes the listener and every open connection.
pub async fn wait_for_callback(listener: TcpListener, port: u16, state: &str) -> Callback {
    let mut open: JoinSet<Option<Callback>> = JoinSet::new();
    loop {
        tokio::select! {
            conn = listener.accept() => match conn {
                Ok((browser, _)) if open.len() < 64 => {
                    let state = state.to_string();
                    open.spawn(async move {
                        tokio::time::timeout(Duration::from_secs(10), read_callback(browser, port, &state))
                            .await
                            .ok()
                            .flatten()
                    });
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
            Some(done) = open.join_next() => {
                if let Ok(Some(cb)) = done {
                    return cb;
                }
            }
        }
    }
}

async fn read_callback(mut browser: TcpStream, port: u16, state: &str) -> Option<Callback> {
    let mut buf = Vec::new();
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > 32 * 1024 || browser.read_buf(&mut buf).await.ok()? == 0 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    match parse_request(&head, port, state) {
        Ok(params) => Some(Callback { params, browser }),
        Err(status) => {
            respond(&mut browser, status, NOTHING_HERE).await;
            None
        }
    }
}

fn parse_request(
    head: &str,
    port: u16,
    state: &str,
) -> Result<HashMap<String, String>, &'static str> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    if first.next() != Some("GET") {
        return Err("405 Method Not Allowed");
    }
    let target = first.next().unwrap_or("");
    if target.split('?').next() != Some(PATH) {
        return Err("404 Not Found");
    }
    let origin = format!("127.0.0.1:{port}");
    let host_ok = lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(k, v)| k.eq_ignore_ascii_case("host") && v.trim() == origin)
    });
    let url = Url::parse(&format!("http://{origin}{target}")).map_err(|_| "400 Bad Request")?;
    let mut params = HashMap::new();
    for (k, v) in url.query_pairs() {
        if params.insert(k.into_owned(), v.into_owned()).is_some() {
            return Err("400 Bad Request"); // the same name twice is never right
        }
    }
    if !host_ok || params.get("state").map(String::as_str) != Some(state) {
        return Err("400 Bad Request");
    }
    Ok(params)
}

type Page = (&'static str, &'static str);
const NOTHING_HERE: Page = (
    "Nothing to see here.",
    "You can close this tab and go back to Assistant JV.",
);
const CONNECTED: Page = (
    "You're connected.",
    "You can close this tab and go back to Assistant JV.",
);
const DECLINED: Page = (
    "Nothing was connected.",
    "You can close this tab and go back to Assistant JV.",
);
const FAILED: Page = (
    "The sign-in did not finish.",
    "Close this tab, go back to Assistant JV and try again.",
);

impl Callback {
    pub async fn answer<T>(mut self, result: &Result<T, AuthError>) {
        let page = match result {
            Ok(_) => CONNECTED,
            Err(e) if e.problem() == Problem::Declined => DECLINED,
            Err(_) => FAILED,
        };
        let send = respond(&mut self.browser, "200 OK", page);
        let _ = tokio::time::timeout(Duration::from_secs(3), send).await;
    }
}

/// Every page is made of our own fixed words: nothing from the request is ever put in it.
async fn respond(browser: &mut TcpStream, status: &str, (title, text): Page) {
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>Assistant JV</title>\
         <style>:root{{color-scheme:light dark}}body{{font:18px/1.5 system-ui,sans-serif;\
         max-width:26em;margin:20vh auto;padding:0 1em}}h1{{font-size:1.5em}}</style></head>\
         <body><h1>{title}</h1><p>{text}</p></body></html>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = browser.write_all((head + &body).as_bytes()).await;
    let _ = browser.shutdown().await;
}

/// The parts of the ID token we use, once it has been checked.
pub struct Identity {
    pub sub: String,
    pub email: String,
    pub name: String,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Value,
    azp: Option<String>,
    exp: f64,
    nonce: Option<String>,
    email: Option<String>,
    name: Option<String>,
}

/// Check signature, issuer, audience, expiry and nonce. The reason is for the log only.
pub fn check_id_token(
    token: &str,
    jwks: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, &'static str> {
    let (signed, sig) = token.rsplit_once('.').ok_or("not a token")?;
    let (head, body) = signed.split_once('.').ok_or("not a token")?;
    let decode = |s: &str| URL_SAFE_NO_PAD.decode(s).map_err(|_| "bad encoding");
    let head: Value = serde_json::from_slice(&decode(head)?).map_err(|_| "bad header")?;
    // OpenAI signs with RS256. Accepting only that also shuts out "none" and shared-secret tricks.
    if head["alg"] != "RS256" {
        return Err("unexpected signing method");
    }
    let sig = decode(sig)?;
    let signed_by = |key: &Value| {
        let part = |name: &str| {
            let b = URL_SAFE_NO_PAD.decode(key[name].as_str()?).ok()?;
            let start = b.iter().position(|x| *x != 0)?;
            Some(b[start..].to_vec())
        };
        let (Some(n), Some(e)) = (part("n"), part("e")) else {
            return false;
        };
        RsaPublicKeyComponents { n, e }
            .verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &sig)
            .is_ok()
    };
    let good = jwks["keys"].as_array().ok_or("no keys")?.iter().any(|k| {
        k["kty"] == "RSA"
            && (k["use"].is_null() || k["use"] == "sig")
            && (k["alg"].is_null() || k["alg"] == "RS256")
            && (head["kid"].is_null() || k["kid"] == head["kid"])
            && signed_by(k)
    });
    if !good {
        return Err("bad signature");
    }
    let c: Claims = serde_json::from_slice(&decode(body)?).map_err(|_| "bad claims")?;
    if c.iss != issuer {
        return Err("wrong issuer");
    }
    let audience_ok = match &c.aud {
        Value::String(a) => a == client_id,
        Value::Array(a) => {
            a.iter().any(|a| a == client_id)
                && (a.len() == 1 || c.azp.as_deref() == Some(client_id))
        }
        _ => false,
    };
    if !audience_ok {
        return Err("wrong audience");
    }
    if c.exp + CLOCK_SLACK as f64 <= now as f64 {
        return Err("expired");
    }
    if c.nonce.as_deref() != Some(nonce) {
        return Err("wrong nonce");
    }
    if c.sub.is_empty() {
        return Err("no account");
    }
    Ok(Identity {
        sub: c.sub,
        email: c.email.unwrap_or_default(),
        name: c.name.unwrap_or_default(),
    })
}
