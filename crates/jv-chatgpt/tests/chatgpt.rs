//! The whole crate against a local stand-in for OpenAI. No real account or network is used.
//! `fixtures/test-only-rsa.pk8` is a throwaway key made for these tests.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use futures::StreamExt;
use jv_chatgpt::*;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use veilrig_core::EncodedImage;
use veilrig_core::model::*;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SECRETS: [&str; 6] = [
    "at-secret",
    "rt-secret",
    "code-secret",
    "ada@example.com",
    "prompt-secret",
    "Ada Example",
];

struct Sim {
    base: String,
    // What the next ID token says.
    sub: &'static str,
    nonce: Option<String>,
    claims: Value,
    break_signature: bool,
    scope: String,
    expires_in: u64,
    // Token endpoint.
    serial: u32,
    refreshes: u32,
    refresh_fails: Option<(u16, Value)>,
    refresh_delay: Duration,
    code_delay: Duration,
    revoke_delay: Duration,
    challenge: String,
    // API.
    answers: VecDeque<ResponseTemplate>,
    calls: Vec<Value>,
    models_calls: u32,
    /// Connections opened ahead of time.
    heads: u32,
    /// Added to what the list says about the first model.
    models: Value,
    reject_all: bool,
    revoked: Vec<String>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<Sim>>);

fn form(req: &Request) -> HashMap<String, String> {
    let url = format!("http://x/?{}", String::from_utf8_lossy(&req.body));
    reqwest::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

fn key() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(include_bytes!("fixtures/test-only-rsa.pk8")).unwrap()
}

fn unix() -> u64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs()
}

impl Sim {
    fn id_token(&self, client: &str) -> String {
        let mut claims = json!({
            "iss": self.base, "aud": client, "sub": self.sub, "exp": unix() + 3600,
            "nonce": self.nonce, "email": "ada@example.com", "name": "Ada Example",
        });
        for (k, v) in self.claims.as_object().unwrap() {
            claims[k] = v.clone();
        }
        let part = |v: Value| B64.encode(v.to_string());
        let signed = format!(
            "{}.{}",
            part(json!({"alg": "RS256", "kid": "k1"})),
            part(claims)
        );
        let k = key();
        let mut sig = vec![0; k.public().modulus_len()];
        k.sign(
            &RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            signed.as_bytes(),
            &mut sig,
        )
        .unwrap();
        if self.break_signature {
            sig[10] ^= 1;
        }
        format!("{signed}.{}", B64.encode(sig))
    }

    fn token(&mut self, f: &HashMap<String, String>) -> ResponseTemplate {
        assert_eq!(f["resource"], "https://api.openai.com/v1");
        assert!(f["client_id"].starts_with("oaiapp_"));
        if f["grant_type"] == "authorization_code" {
            assert_eq!(f["code"], "code-secret");
            assert!(f["redirect_uri"].starts_with("http://127.0.0.1:"));
            let hash = ring::digest::digest(&ring::digest::SHA256, f["code_verifier"].as_bytes());
            assert_eq!(B64.encode(hash), self.challenge);
        } else {
            self.refreshes += 1;
            if let Some((status, body)) = &self.refresh_fails {
                return ResponseTemplate::new(*status).set_body_json(body);
            }
            if f["refresh_token"] != format!("rt-secret-{}", self.serial) {
                return ResponseTemplate::new(400)
                    .set_body_json(json!({"error": {"code": "refresh_token_reused"}}));
            }
        }
        self.serial += 1;
        let mut answer = json!({
            "access_token": format!("at-secret-{}", self.serial),
            "refresh_token": format!("rt-secret-{}", self.serial),
            "token_type": "Bearer", "expires_in": self.expires_in, "scope": self.scope,
        });
        let wait = if f["grant_type"] == "authorization_code" {
            answer["id_token"] = json!(self.id_token(&f["client_id"]));
            self.code_delay
        } else {
            self.refresh_delay
        };
        ResponseTemplate::new(200)
            .set_body_json(answer)
            .set_delay(wait)
    }
}

impl Respond for Fake {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut s = self.0.lock().unwrap();
        let path = req.url.path();
        if path.starts_with("/v1/") {
            if path == "/v1/models" {
                s.models_calls += u32::from(req.method.as_str() == "GET");
            } else {
                s.calls.push(req.body_json().unwrap());
            }
            if req.method.as_str() == "HEAD" {
                // Only opening the connection: nothing about the person may be in it.
                assert!(!req.headers.contains_key("authorization") && req.body.is_empty());
                s.heads += 1;
                return ResponseTemplate::new(401);
            }
            let want = format!("Bearer at-secret-{}", s.serial);
            if s.reject_all || req.headers["authorization"] != want.as_str() {
                return ResponseTemplate::new(401)
                    .set_body_json(json!({"detail": "at-secret is not valid"}));
            }
        }
        match path {
            "/.well-known/openid-configuration" => {
                ResponseTemplate::new(200).set_body_json(json!({
                    "issuer": s.base,
                    "jwks_uri": format!("{}/jwks", s.base),
                    "revocation_endpoint": format!("{}/revoke", s.base),
                }))
            }
            "/jwks" => {
                let k = RsaPublicKeyComponents::<Vec<u8>>::from(key().public());
                ResponseTemplate::new(200).set_body_json(json!({"keys": [
                    {"kty": "EC", "kid": "k0"},
                    {"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "k1",
                     "n": B64.encode(k.n), "e": B64.encode(k.e)},
                ]}))
            }
            "/revoke" => {
                let f = form(req);
                assert_eq!(f["token_type_hint"], "refresh_token");
                s.revoked.push(f["token"].clone());
                ResponseTemplate::new(200).set_delay(s.revoke_delay)
            }
            "/api/accounts/oauth/token" => s.token(&form(req)),
            "/v1/models" => {
                let mut b =
                    json!({"slug": "model-b", "display_name": "Model B", "visibility": "list"});
                for (k, v) in s.models.as_object().unwrap() {
                    b[k] = v.clone();
                }
                ResponseTemplate::new(200).set_body_json(json!({"models": [
                    {"slug": "hidden", "display_name": "Hidden", "visibility": "hide"},
                    b,
                    {"slug": "model-a", "visibility": "list"},
                ]}))
            }
            "/v1/responses" => s.answers.pop_front().unwrap_or_else(|| sse(&[completed()])),
            _ => ResponseTemplate::new(404),
        }
    }
}

fn completed() -> Value {
    json!({"type": "response.completed",
           "response": {"usage": {"input_tokens": 9, "output_tokens": 3}}})
}

fn sse(events: &[Value]) -> ResponseTemplate {
    let body: String = events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect();
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

fn refused(status: u16, code: &str) -> ResponseTemplate {
    // The message repeats private things, as a careless server might.
    ResponseTemplate::new(status).set_body_json(json!({"error": {
        "code": code, "message": "prompt-secret at-secret ada@example.com"}}))
}

struct World {
    sim: Arc<Mutex<Sim>>,
    ep: Endpoints,
    dir: tempfile::TempDir,
    gpt: ChatGpt,
    _server: MockServer,
}

fn plan_scope() -> String {
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct".into()
}

impl World {
    async fn new() -> Self {
        keep_the_log();
        let server = MockServer::start().await;
        let sim = Arc::new(Mutex::new(Sim {
            base: server.uri(),
            sub: "user-1",
            nonce: None,
            claims: json!({}),
            break_signature: false,
            scope: plan_scope(),
            expires_in: 3600,
            serial: 0,
            refreshes: 0,
            refresh_fails: None,
            refresh_delay: Duration::ZERO,
            code_delay: Duration::ZERO,
            revoke_delay: Duration::ZERO,
            challenge: String::new(),
            answers: VecDeque::new(),
            calls: vec![],
            models_calls: 0,
            heads: 0,
            models: json!({}),
            reject_all: false,
            revoked: vec![],
        }));
        Mock::given(any())
            .respond_with(Fake(sim.clone()))
            .mount(&server)
            .await;
        let mut ep = Endpoints::local(&server.uri());
        ep.callback_port = 0;
        ep.sign_in_timeout = Duration::from_secs(20);
        let dir = tempfile::tempdir().unwrap();
        let gpt = ChatGpt::with_endpoints(dir.path().join("chatgpt"), ep.clone()).unwrap();
        Self {
            sim,
            ep,
            dir,
            gpt,
            _server: server,
        }
    }

    async fn signed_in() -> Self {
        let w = Self::new().await;
        w.sign_in("client_id=oaiapp_1&code=code-secret")
            .await
            .0
            .unwrap();
        w
    }

    fn sim(&self) -> std::sync::MutexGuard<'_, Sim> {
        self.sim.lock().unwrap()
    }

    /// Token renewals, and requests to the model.
    fn counts(&self) -> (u32, usize) {
        let s = self.sim();
        (s.refreshes, s.calls.len())
    }

    /// Note what the authorize address asked for, as OpenAI would.
    fn visit(&self, url: &str) -> HashMap<String, String> {
        let q: HashMap<_, _> = reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        let mut s = self.sim();
        s.nonce = Some(q["nonce"].clone());
        s.challenge = q["code_challenge"].clone();
        q
    }

    /// Sign in with a browser that answers `query` (plus the state). Returns the result, the
    /// parameters of the authorize address and the page the browser got.
    async fn sign_in(
        &self,
        query: &str,
    ) -> (Result<Status, AuthError>, HashMap<String, String>, String) {
        let mut asked = HashMap::new();
        let mut page = None;
        let result = self
            .gpt
            .sign_in(|url| {
                asked = self.visit(url);
                let target = format!("/auth/callback?{query}&state={}", asked["state"]);
                page = Some(tokio::spawn(browse(port_of(&asked), "GET", target)));
                Ok(())
            })
            .await;
        (result, asked, page.unwrap().await.unwrap())
    }

    fn file(&self) -> Value {
        let path = self.dir.path().join("chatgpt/chatgpt.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// OpenAI is told in the background, so wait a little for it.
    async fn revoked(&self, tokens: &[&str]) {
        for _ in 0..200 {
            if self.sim().revoked == tokens {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("revoked: {:?}, not {tokens:?}", self.sim().revoked);
    }

    /// How often the list of models was fetched, and a connection opened ahead of time.
    fn opened(&self) -> (u32, u32) {
        let s = self.sim();
        (s.models_calls, s.heads)
    }

    async fn ask(&self, req: ModelRequest) -> veilrig_core::Result<Vec<ModelChunk>> {
        let mut s = self.gpt.provider(None).stream(req).await?;
        let mut out = vec![];
        while let Some(c) = s.next().await {
            out.push(c?);
        }
        Ok(out)
    }
}

fn port_of(asked: &HashMap<String, String>) -> u16 {
    let uri = reqwest::Url::parse(&asked["redirect_uri"]).unwrap();
    assert_eq!(uri.host_str(), Some("127.0.0.1"));
    assert_eq!(uri.path(), "/auth/callback");
    uri.port().unwrap()
}

async fn browse(port: u16, method: &str, target: String) -> String {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut page = String::new();
    s.read_to_string(&mut page).await.unwrap();
    page
}

fn hello() -> ModelRequest {
    ModelRequest {
        system: Some("be kind".into()),
        messages: vec![Message::user_text("prompt-secret")],
        tools: vec![ToolSpec {
            name: "click".into(),
            description: "Click".into(),
            input_schema: json!({"type": "object", "properties": {}}),
        }],
        max_tokens: 2048,
        temperature: Some(0.5),
        quick: false,
    }
}

fn problem<T: std::fmt::Debug>(r: veilrig_core::Result<T>) -> Problem {
    let text = r.unwrap_err().to_string();
    assert_no_secrets(&text);
    problem_of(&text).expect("a marker")
}

fn assert_no_secrets(text: &str) {
    for s in SECRETS {
        assert!(!text.contains(s), "{s} leaked in: {text}");
    }
}

#[tokio::test]
async fn first_sign_in() {
    let w = World::new().await;
    assert_eq!(w.gpt.status(), Status::SignedOut);
    let e = w.gpt.models().await.unwrap_err();
    assert_eq!(e.problem(), Problem::NotSignedIn);

    let (result, asked, page) = w.sign_in("client_id=oaiapp_1&code=code-secret").await;
    let status = result.unwrap();
    assert_eq!(
        status,
        Status::SignedIn {
            email: "ada@example.com".into(),
            name: "Ada Example".into(),
            plan_enabled: true
        }
    );
    assert_eq!(asked["client_id"], "dynamic_agent_client");
    assert_eq!(asked["agent_name_hint"], "Assistant JV");
    assert_eq!(asked["response_type"], "code");
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["resource"], "https://api.openai.com/v1");
    assert_eq!(asked["scope"], plan_scope());
    assert!(asked["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert!(!asked.contains_key("prompt") && !asked.contains_key("login_hint"));
    assert!(page.starts_with("HTTP/1.1 200 OK") && page.contains("You're connected."));
    assert_no_secrets(&page);
    assert_no_secrets(&format!("{:?} {status:?}", w.gpt));

    // It survives a restart, in files only this person can read.
    let again = ChatGpt::with_endpoints(w.dir.path().join("chatgpt"), w.ep.clone()).unwrap();
    assert_eq!(again.status(), status);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = w.dir.path().join("chatgpt");
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        for f in std::fs::read_dir(&dir).unwrap() {
            assert_eq!(mode(&f.unwrap().path()), 0o600);
        }
    }
    let models = again.models().await.unwrap();
    let shown: Vec<_> = models.iter().map(|m| (&*m.slug, &*m.name)).collect();
    assert_eq!(shown, [("model-b", "Model B"), ("model-a", "model-a")]);
}

#[tokio::test]
async fn returning_sign_in() {
    let w = World::signed_in().await;
    // The issued id may be left out, and the account must be the same.
    let (r, asked, _) = w.sign_in("code=code-secret").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "oaiapp_1");
    assert_eq!(asked["login_hint"], "ada@example.com");
    assert!(asked["id_token_hint"].contains('.'));
    assert!(!asked.contains_key("agent_name_hint"));
    let before = w.file();

    let (r, _, page) = w.sign_in("code=code-secret&client_id=oaiapp_2").await;
    assert_eq!(r.unwrap_err().problem(), Problem::Other);
    assert!(page.contains("did not finish"));
    assert_eq!(w.file(), before);

    w.sim().sub = "user-2";
    assert!(w.sign_in("code=code-secret").await.0.is_err());
    assert_eq!(
        w.file(),
        before,
        "another account must not replace this one"
    );
}

#[tokio::test]
async fn an_expired_account_does_not_block_a_different_one() {
    let w = World::signed_in().await;
    w.gpt.sign_out().await;
    w.sim().sub = "user-2";
    assert!(w.sign_in("code=code-secret").await.0.is_err());
    let (r, asked, _) = w.sign_in("code=code-secret&client_id=oaiapp_2").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "dynamic_agent_client");
}

#[tokio::test]
async fn only_the_right_callback_ends_the_wait() {
    let w = World::new().await;
    let mut job = None;
    let r = w
        .gpt
        .sign_in(|url| {
            let asked = w.visit(url);
            job = Some(tokio::spawn(async move {
                let port = port_of(&asked);
                let good = format!(
                    "/auth/callback?code=code-secret&client_id=oaiapp_1&state={}",
                    asked["state"]
                );
                // A connection that never says anything must not hold up the rest.
                let _idle = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                let bad = [
                    ("GET", "/favicon.ico".to_string(), "404"),
                    ("GET", "/auth/callback?code=x&state=wrong<b>".into(), "400"),
                    (
                        "GET",
                        "/auth/callback?error=access_denied&state=wrong".into(),
                        "400",
                    ),
                    ("GET", format!("{good}&state=other"), "400"),
                    ("POST", good.clone(), "405"),
                ];
                for (method, target, status) in bad {
                    let page = browse(port, method, target).await;
                    assert!(page.starts_with(&format!("HTTP/1.1 {status}")), "{page}");
                    assert!(!page.contains("<b>") && page.contains("default-src 'none'"));
                }
                browse(port, "GET", good).await
            }));
            Ok(())
        })
        .await;
    let page = job.unwrap().await.unwrap();
    r.unwrap();
    assert!(page.contains("You're connected."));
}

#[tokio::test]
async fn a_bad_id_token_is_refused() {
    for (claims, break_signature) in [
        (json!({"nonce": "wrong"}), false),
        (json!({"nonce": null}), false),
        (json!({"iss": "https://example.com"}), false),
        (json!({"aud": "oaiapp_other"}), false),
        (json!({"aud": ["oaiapp_1", "other"]}), false),
        (json!({"exp": unix() - 600}), false),
        (json!({}), true),
    ] {
        let w = World::new().await;
        w.sim().claims = claims.clone();
        w.sim().break_signature = break_signature;
        let (r, _, page) = w.sign_in("client_id=oaiapp_1&code=code-secret").await;
        assert!(r.is_err(), "{claims} was accepted");
        assert!(page.contains("did not finish"));
        assert_eq!(w.gpt.status(), Status::SignedOut);
    }
}

#[tokio::test]
async fn declined_or_incomplete() {
    let w = World::new().await;
    let (r, _, page) = w.sign_in("error=access_denied").await;
    assert_eq!(r.unwrap_err().problem(), Problem::Declined);
    assert!(page.contains("Nothing was connected."));
    // A new registration without an issued id is not complete.
    for q in [
        "code=code-secret",
        "code=code-secret&client_id=dynamic_agent_client",
    ] {
        assert_eq!(w.sign_in(q).await.0.unwrap_err().problem(), Problem::Other);
    }
    assert_eq!(w.sim().serial, 0, "no code may be exchanged");
    let e = w
        .gpt
        .sign_in(|_| Err(std::io::ErrorKind::NotFound.into()))
        .await;
    assert!(e.unwrap_err().to_string().contains("web browser"));
}

#[tokio::test]
async fn plan_use_can_be_off_and_turned_on_later() {
    let w = World::new().await;
    w.sim().scope = "openid profile email offline_access".into();
    let (r, ..) = w.sign_in("client_id=oaiapp_1&code=code-secret").await;
    assert!(matches!(
        r.unwrap(),
        Status::SignedIn {
            plan_enabled: false,
            ..
        }
    ));
    assert_eq!(problem(w.ask(hello()).await), Problem::PlanUseOff);
    assert_eq!(w.sim().models_calls, 0);
    assert_eq!(w.sim().calls.len(), 0);

    w.sim().scope = plan_scope();
    let (r, asked, _) = w.sign_in("code=code-secret").await;
    assert_eq!(asked["prompt"], "consent");
    assert!(matches!(
        r.unwrap(),
        Status::SignedIn {
            plan_enabled: true,
            ..
        }
    ));
    w.ask(hello()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_token_is_renewed_once_for_everyone() {
    let w = World::new().await;
    w.sim().expires_in = 1;
    w.sign_in("client_id=oaiapp_1&code=code-secret")
        .await
        .0
        .unwrap();
    w.sim().expires_in = 3600;
    w.sim().refresh_delay = Duration::from_millis(100);
    // A second running copy of the app shares the folder.
    let other = ChatGpt::with_endpoints(w.dir.path().join("chatgpt"), w.ep.clone()).unwrap();
    let all = (0..12).map(|i| {
        if i % 2 == 0 {
            w.gpt.clone()
        } else {
            other.clone()
        }
    });
    let done = futures::future::join_all(all.map(|g| async move { g.models().await })).await;
    assert!(done.iter().all(Result::is_ok), "{done:?}");
    assert_eq!(w.sim().refreshes, 1);
    let t = &w.file()["tokens"];
    assert_eq!(
        (&t["access"], &t["refresh"]),
        (&json!("at-secret-2"), &json!("rt-secret-2"))
    );
}

#[tokio::test]
async fn a_cancelled_call_does_not_lose_the_new_refresh_token() {
    let w = World::new().await;
    w.sim().expires_in = 1;
    w.sign_in("client_id=oaiapp_1&code=code-secret")
        .await
        .0
        .unwrap();
    w.sim().expires_in = 3600;
    w.sim().refresh_delay = Duration::from_millis(200);
    let cut = tokio::time::timeout(Duration::from_millis(100), w.gpt.models()).await;
    assert!(cut.is_err());
    w.gpt.models().await.unwrap();
    assert_eq!(w.sim().refreshes, 1);
}

#[tokio::test]
async fn a_finished_refresh_token_asks_to_sign_in_again() {
    let w = World::new().await;
    w.sim().expires_in = 1;
    w.sign_in("client_id=oaiapp_1&code=code-secret")
        .await
        .0
        .unwrap();
    // A passing failure keeps everything.
    w.sim().refresh_fails = Some((503, json!({"detail": "later"})));
    assert_eq!(problem(w.ask(hello()).await), Problem::Busy);
    assert_ne!(w.gpt.status(), Status::SignedOut);

    w.sim().refresh_fails = Some((400, json!({"error": "invalid_grant"})));
    assert_eq!(problem(w.ask(hello()).await), Problem::SignInAgain);
    assert_eq!(problem(w.ask(hello()).await), Problem::SignInAgain);
    assert_eq!(w.sim().refreshes, 2);
    assert_eq!(w.gpt.status(), Status::SignedOut);
    assert_eq!(w.file()["client_id"], "oaiapp_1");
    assert!(w.file()["tokens"].is_null());
    let (r, asked, _) = w.sign_in("code=code-secret").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "oaiapp_1");
}

#[tokio::test]
async fn an_unreachable_server_keeps_the_sign_in() {
    let w = World::signed_in().await;
    let mut ep = w.ep.clone();
    ep.api = "http://127.0.0.1:1/v1".into();
    let g = ChatGpt::with_endpoints(w.dir.path().join("chatgpt"), ep).unwrap();
    assert_eq!(g.models().await.unwrap_err().problem(), Problem::Offline);
    assert_ne!(g.status(), Status::SignedOut);
}

#[tokio::test]
async fn which_errors_are_repeated() {
    let w = World::signed_in().await;
    // (status, code, problem, how many times it is sent)
    for (status, code, want, sent) in [
        (
            429,
            "subscription_sharing_usage_limit_exceeded",
            Problem::UsageLimit,
            1,
        ),
        (
            403,
            "subscription_sharing_user_not_eligible",
            Problem::NotEligible,
            1,
        ),
        (
            400,
            "subscription_sharing_unsupported_capability",
            Problem::Other,
            2, // once more without the wish for brief thinking
        ),
        (
            503,
            "subscription_sharing_usage_unavailable",
            Problem::Busy,
            4,
        ),
        (
            503,
            "subscription_sharing_user_unavailable",
            Problem::Busy,
            4,
        ),
    ] {
        w.sim().calls.clear();
        w.sim().answers = (0..10).map(|_| refused(status, code)).collect();
        assert_eq!(problem(w.ask(hello()).await), want, "{code}");
        assert_eq!(w.sim().calls.len(), sent, "{code}");
    }
    let detail = |s| ResponseTemplate::new(s).set_body_json(json!({"detail": "prompt-secret"}));
    w.sim().answers = [detail(403)].into();
    assert_eq!(problem(w.ask(hello()).await), Problem::NotEligible);
    // It recovers when the trouble passes.
    w.sim().answers = [detail(503), detail(503)].into();
    w.ask(hello()).await.unwrap();
}

#[tokio::test]
async fn a_401_renews_once() {
    let w = World::signed_in().await;
    w.sim().answers = [refused(401, "subscription_sharing_invalid_user")].into();
    w.ask(hello()).await.unwrap();
    assert_eq!(w.counts(), (1, 2));

    w.sim().reject_all = true;
    let p = w.gpt.provider(Some("model-a".into()));
    assert_eq!(problem(p.complete(hello()).await), Problem::SignInAgain);
    assert_eq!(w.counts(), (2, 4));
}

fn reasoning() -> Value {
    json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque"})
}

fn call(id: &str, args: &str) -> Value {
    json!({"type": "function_call", "id": format!("fc_{id}"), "call_id": id, "name": "click",
           "namespace": "assistant", "arguments": args, "status": "completed"})
}

fn item(v: Value) -> Value {
    json!({"type": "response.output_item.done", "item": v})
}

fn two_calls() -> ResponseTemplate {
    let delta = |t: &str| json!({"type": "response.output_text.delta", "delta": t});
    sse(&[
        json!({"type": "response.created", "response": {}}),
        item(reasoning()),
        delta("Hel"),
        delta("lo é"),
        json!({"type": "response.function_call_arguments.delta", "delta": "{"}),
        item(call("c1", "{\"x\":4}")),
        item(call("c2", "")),
        completed(),
    ])
}

fn after_two_calls(image: Option<EncodedImage>) -> ModelRequest {
    let mut req = hello();
    let tool_use = |id: &str| ContentBlock::ToolUse {
        id: id.into(),
        name: "click".into(),
        input: json!({}),
    };
    let result = |id: &str, content| ContentBlock::ToolResult {
        tool_use_id: id.into(),
        content,
        is_error: false,
    };
    req.messages.push(Message::assistant(vec![
        ContentBlock::text("Hello é"),
        tool_use("c1"),
        tool_use("c2"),
    ]));
    let image = image.map(|image| ContentBlock::Image { image });
    req.messages.push(Message {
        role: Role::User,
        content: vec![
            result("c1", vec![]),
            result("c2", image.into_iter().collect()),
        ],
    });
    req
}

#[tokio::test]
async fn text_and_two_tool_calls() {
    let w = World::signed_in().await;
    w.sim().answers = [two_calls()].into();
    let p = w.gpt.provider(None);
    let r = p.complete(hello()).await.unwrap();
    assert_eq!(p.model(), "model-b");
    assert_eq!(r.text(), "Hello é");
    let calls: Vec<_> = r
        .tool_calls()
        .map(|(id, n, v)| (id, n, v.clone()))
        .collect();
    assert_eq!(
        calls,
        [("c1", "click", json!({"x": 4})), ("c2", "click", json!({}))]
    );
    assert_eq!(r.stop_reason, Some(StopReason::ToolUse));
    assert_eq!((r.usage.input_tokens, r.usage.output_tokens), (9, 3));

    // The next turn sends the reasoning back, before the calls it led to.
    p.complete(after_two_calls(None)).await.unwrap();
    let sim = w.sim();
    assert_eq!(sim.models_calls, 1, "the default model is remembered");
    let first = &sim.calls[0];
    assert_eq!(
        *first,
        json!({
            "model": "model-b", "store": false, "stream": true, "instructions": "be kind",
            "reasoning": {"effort": "low"}, "text": {"verbosity": "low"},
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "prompt-secret"}]}],
            "tools": [{"type": "namespace", "name": "assistant",
                "description": first["tools"][0]["description"],
                "tools": [{"type": "function", "name": "click", "description": "Click",
                    "strict": false, "parameters": {"type": "object", "properties": {}}}]}],
        })
    );
    let input = sim.calls[1]["input"].as_array().unwrap();
    assert_eq!(
        input[1..4],
        [reasoning(), call("c1", "{\"x\":4}"), call("c2", "")]
    );
    assert_eq!(input[4]["output"], "ok");
    assert_eq!(input.len(), 6);
}

#[tokio::test]
async fn it_adapts_when_pictures_or_old_reasoning_are_refused() {
    let w = World::signed_in().await;
    let p = w.gpt.provider(None);
    let picture = EncodedImage {
        mime: "image/png".into(),
        data: "AAAA".into(),
        width: 10,
        height: 10,
    };
    w.sim().answers = [
        two_calls(),
        refused(400, "invalid_encrypted_content"),
        refused(400, "subscription_sharing_unsupported_capability"),
    ]
    .into();
    p.complete(hello()).await.unwrap();
    p.complete(after_two_calls(Some(picture.clone())))
        .await
        .unwrap();
    p.complete(after_two_calls(Some(picture))).await.unwrap();
    let sim = w.sim();
    assert_eq!(sim.calls.len(), 5);
    let has = |i: usize, kind: &str| {
        let items = sim.calls[i]["input"].as_array().unwrap();
        items.iter().any(|x| x["type"] == kind)
    };
    assert!(has(1, "reasoning") && !has(2, "reasoning"));
    let output = |i: usize| {
        let items = sim.calls[i]["input"].as_array().unwrap();
        items
            .iter()
            .find(|x| x["call_id"] == "c2" && x["output"] != Value::Null)
            .unwrap()["output"]
            .clone()
    };
    assert_eq!(output(2)[1]["type"], "input_image");
    assert_eq!(output(3), "ok");
    assert_eq!(output(4), "ok", "what worked is remembered");
}

#[tokio::test]
async fn it_asks_for_brief_thinking_until_a_model_refuses_that() {
    let w = World::signed_in().await;
    let p = w.gpt.provider(None);
    w.sim().answers = [
        two_calls(),
        refused(400, "unsupported_value"),
        two_calls(),
        two_calls(),
    ]
    .into();
    for _ in 0..3 {
        p.complete(hello()).await.unwrap();
    }
    let sim = w.sim();
    let effort: Vec<_> = sim
        .calls
        .iter()
        .map(|c| c["reasoning"]["effort"].as_str())
        .collect();
    assert_eq!(effort, [Some("low"), Some("low"), None, None]);
}

/// What was asked for in each request: effort, and whether to be brief.
fn wishes(w: &World) -> Vec<(Option<String>, bool)> {
    let one = |c: &Value| {
        (
            c["reasoning"]["effort"].as_str().map(str::to_string),
            c["text"]["verbosity"] == "low",
        )
    };
    w.sim().calls.iter().map(one).collect()
}

fn talk() -> ModelRequest {
    ModelRequest {
        quick: true,
        ..hello()
    }
}

#[tokio::test]
async fn what_a_model_refuses_is_named_and_only_that_is_left_out() {
    let w = World::signed_in().await;
    let named = |param: &str| {
        ResponseTemplate::new(400).set_body_json(json!({"error": {
            "code": "unsupported_value", "param": param, "message": "no"}}))
    };
    w.sim().answers = [
        named("reasoning.effort"),
        sse(&[completed()]),
        named("text.verbosity"),
    ]
    .into();
    let p = w.gpt.provider(None);
    for r in [talk(), talk(), talk(), hello()] {
        p.complete(r).await.unwrap();
    }
    let low = |brief| (Some("low".to_string()), brief);
    assert_eq!(
        wishes(&w),
        [
            (Some("none".into()), true),
            low(true), // the first request again
            low(true),
            low(false),
            low(false),
            low(false),
        ]
    );
}

#[tokio::test]
async fn the_list_of_models_spares_the_first_try() {
    let w = World::signed_in().await;
    w.sim().models = json!({"support_verbosity": false,
        "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}]});
    w.ask(talk()).await.unwrap();
    assert_eq!(wishes(&w), [(Some("low".into()), false)]);
}

#[tokio::test]
async fn warming_up_sends_nothing_and_is_not_repeated() {
    let w = World::signed_in().await;
    let p = w.gpt.provider(None);
    // The first time it fetches the list of models, which the first request needs.
    p.warm().await;
    p.warm().await;
    assert_eq!(w.opened(), (1, 0));
    w.ask(hello()).await.unwrap();
    assert_eq!(w.sim().models_calls, 1);

    let w = World::signed_in().await;
    let p = w.gpt.provider(Some("model-a".into()));
    for _ in 0..5 {
        p.warm().await;
    }
    assert_eq!(w.opened(), (0, 1));
    assert!(w.sim().calls.is_empty());

    // Signed out: not even that.
    let w = World::new().await;
    w.gpt.provider(None).warm().await;
    w.gpt.provider(Some("model-a".into())).warm().await;
    assert_eq!(w.opened(), (0, 0));
}

#[tokio::test]
async fn warming_up_renews_a_token_that_ends_soon() {
    let w = World::new().await;
    w.sim().expires_in = 200;
    w.sign_in("client_id=oaiapp_1&code=code-secret")
        .await
        .0
        .unwrap();
    w.sim().expires_in = 3600;
    let p = w.gpt.provider(Some("model-a".into()));
    p.warm().await;
    assert_eq!(w.sim().refreshes, 1);
    // The request does not have to do it.
    p.complete(hello()).await.unwrap();
    assert_eq!(w.sim().refreshes, 1);
}

#[tokio::test]
async fn an_answer_that_does_not_complete_is_an_error() {
    let w = World::signed_in().await;
    let failed = |code: &str| {
        json!({"type": "response.failed", "response": {"error": {
            "code": code, "message": "prompt-secret"}}})
    };
    let text = json!({"type": "response.output_text.delta", "delta": "Hi"});
    for (end, want) in [
        (
            Some(failed("subscription_sharing_usage_limit_exceeded")),
            Problem::UsageLimit,
        ),
        (
            Some(failed("subscription_sharing_usage_unavailable")),
            Problem::Busy,
        ),
        (Some(failed("something_new")), Problem::Other),
        (
            Some(json!({"type": "error", "code": "server_error", "message": "x"})),
            Problem::Busy,
        ),
        (
            Some(json!({"type": "response.incomplete", "response": {}})),
            Problem::Other,
        ),
        (Some(item(call("c1", "{not json"))), Problem::Other),
        (None, Problem::Offline),
    ] {
        w.sim().calls.clear();
        let events: Vec<Value> = [text.clone()].into_iter().chain(end).collect();
        w.sim().answers = [sse(&events)].into();
        assert_eq!(problem(w.ask(hello()).await), want, "{events:?}");
        assert_eq!(w.sim().calls.len(), 1);
    }
}

#[tokio::test]
async fn sign_out() {
    let w = World::signed_in().await;
    let host = std::fs::read(w.dir.path().join("chatgpt/host-id")).unwrap();
    w.gpt.sign_out().await;
    assert_eq!(w.gpt.status(), Status::SignedOut);
    w.revoked(&["rt-secret-1"]).await;
    assert_no_secrets(&w.file().to_string());
    assert_eq!(
        w.gpt.models().await.unwrap_err().problem(),
        Problem::NotSignedIn
    );
    assert_eq!(
        std::fs::read(w.dir.path().join("chatgpt/host-id")).unwrap(),
        host
    );

    // The same account comes back under the id it was given.
    let (r, asked, _) = w.sign_in("code=code-secret").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "oaiapp_1");
    assert!(asked["ext_agent_host_id"].ends_with(&String::from_utf8(host).unwrap()));

    w.gpt.use_another_account().await;
    w.sim().sub = "user-2";
    let (r, asked, _) = w.sign_in("code=code-secret&client_id=oaiapp_2").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "dynamic_agent_client");
}

#[tokio::test]
async fn signing_out_does_not_wait_for_openai() {
    let w = World::signed_in().await;
    w.sim().revoke_delay = Duration::from_secs(5);
    let started = std::time::Instant::now();
    w.gpt.sign_out().await;
    assert!(w.file()["tokens"].is_null());
    w.revoked(&["rt-secret-1"]).await;
    w.sign_in("code=code-secret").await.0.unwrap();
    w.gpt.use_another_account().await;
    assert!(w.file()["client_id"].is_null());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn signing_out_during_a_renewal_saves_nothing() {
    let w = World::new().await;
    w.sim().expires_in = 1;
    w.sign_in("client_id=oaiapp_1&code=code-secret")
        .await
        .0
        .unwrap();
    w.sim().refresh_delay = Duration::from_millis(400);
    let g = w.gpt.clone();
    let call = tokio::spawn(async move { g.models().await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = std::time::Instant::now();
    w.gpt.sign_out().await;
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(
        call.await.unwrap().unwrap_err().problem(),
        Problem::NotSignedIn
    );
    assert!(w.file()["tokens"].is_null());
    assert_eq!(w.gpt.status(), Status::SignedOut);
    // The one that was in use and the one that came too late.
    w.revoked(&["rt-secret-1", "rt-secret-2"]).await;
}

#[tokio::test]
async fn after_the_folder_is_deleted_anyone_can_sign_in() {
    let w = World::signed_in().await;
    let folder = w.dir.path().join("chatgpt");
    let host = std::fs::read(folder.join("host-id")).unwrap();
    w.gpt.sign_out().await;
    std::fs::remove_dir_all(&folder).unwrap();

    w.sim().sub = "user-2";
    let (r, asked, _) = w.sign_in("client_id=oaiapp_2&code=code-secret").await;
    r.unwrap();
    assert_eq!(asked["client_id"], "dynamic_agent_client");
    assert_eq!(w.file()["sub"], "user-2");
    assert_ne!(std::fs::read(folder.join("host-id")).unwrap(), host);
    // It was really saved, not only kept in memory.
    let again = ChatGpt::with_endpoints(&folder, w.ep.clone()).unwrap();
    assert_ne!(again.status(), Status::SignedOut);

    // The same when the folder goes away while someone is signed in.
    std::fs::remove_dir_all(&folder).unwrap();
    w.sim().sub = "user-3";
    let (r, _, _) = w.sign_in("client_id=oaiapp_3&code=code-secret").await;
    r.unwrap();
    assert_eq!(w.file()["sub"], "user-3");
}

#[tokio::test]
async fn a_dropped_or_overtaken_sign_in_saves_no_account() {
    let w = World::new().await;
    w.sim().code_delay = Duration::from_millis(1000);
    // Waits for the exchange itself: a fixed time is too short on a busy machine.
    let exchanged = async |n| {
        while w.sim().serial < n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    // Dropped while the browser is open.
    let mut port = 0;
    let wait = w.gpt.sign_in(|u| {
        port = port_of(&w.visit(u));
        Ok(())
    });
    let cut = tokio::time::timeout(Duration::from_millis(50), wait).await;
    assert!(cut.is_err());
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("the listener is closed");

    // Dropped after the browser came back, while the code is being exchanged.
    let wait = w.gpt.sign_in(|u| {
        let q = w.visit(u);
        let target = format!(
            "/auth/callback?client_id=oaiapp_1&code=code-secret&state={}",
            q["state"]
        );
        tokio::spawn(browse(port_of(&q), "GET", target));
        Ok(())
    });
    tokio::select! {
        _ = wait => panic!("the sign-in ended before it was dropped"),
        () = exchanged(1) => {}
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(w.sim().serial, 1);
    assert_eq!(w.gpt.status(), Status::SignedOut);
    assert!(!w.dir.path().join("chatgpt/chatgpt.json").exists());

    // Not dropped, but the person signed out meanwhile.
    let out = async {
        exchanged(2).await;
        w.gpt.sign_out().await;
    };
    let ((r, _, _), ()) = tokio::join!(w.sign_in("client_id=oaiapp_1&code=code-secret"), out);
    assert!(r.unwrap_err().to_string().contains("signed out"));
    assert!(w.file()["tokens"].is_null());
    w.revoked(&["rt-secret-2"]).await;
}

#[tokio::test]
async fn the_port_is_freed_and_a_busy_one_is_avoided() {
    let w = World::new().await;
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut ep = w.ep.clone();
    ep.callback_port = port;
    ep.sign_in_timeout = Duration::from_millis(200);
    let g = ChatGpt::with_endpoints(w.dir.path().join("two"), ep).unwrap();
    let mut used = 0;
    let open = |used: &mut u16, url: &str| {
        *used = port_of(&w.visit(url));
        Ok(())
    };
    let e = g.sign_in(|u| open(&mut used, u)).await.unwrap_err();
    assert!(e.to_string().contains("too long"));
    assert_ne!(used, port);

    drop(taken);
    let wait = g.sign_in(|u| open(&mut used, u));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), wait)
            .await
            .is_err()
    );
    assert_eq!(used, port);
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("the port is free again");
}

/// Everything logged by every test in this file.
static LOG: Mutex<Vec<u8>> = Mutex::new(vec![]);

struct Log;

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn keep_the_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(|| Log)
            .init();
    });
}

#[tokio::test]
async fn nothing_private_is_logged() {
    let w = World::signed_in().await;
    w.sim().answers = [
        refused(400, "at_first"),
        refused(400, "at_first"),
        two_calls(),
    ]
    .into();
    assert_eq!(problem(w.ask(hello()).await), Problem::Other);
    w.ask(hello()).await.unwrap();
    w.sim().claims = json!({"nonce": "wrong"});
    w.sign_in("code=code-secret").await.0.unwrap_err();
    w.gpt.sign_out().await;
    let text = String::from_utf8_lossy(&LOG.lock().unwrap()).into_owned();
    let ours: Vec<_> = text.lines().filter(|l| l.contains(" jv_chatgpt")).collect();
    assert!(ours.iter().any(|l| l.contains("wrong nonce")));
    assert!(ours.iter().any(|l| l.contains("at_first")));
    assert_no_secrets(&ours.join("\n"));
}

#[test]
fn the_app_can_move_it_between_threads() {
    fn ok<T: Send + Sync + Clone>() {}
    ok::<ChatGpt>();
    fn send<T: Send>(t: T) -> T {
        t
    }
    let dir = tempfile::tempdir().unwrap();
    let g = ChatGpt::open(dir.path().join("x")).unwrap();
    drop(send(g.sign_in(|_| Ok(()))));
    drop(send(g.sign_out()));
    drop(send(g.models()));
}
