//! Sign in with ChatGPT, and a [`ModelProvider`] that uses the signed-in person's own plan
//! through the public Responses API. See docs/JV-ARCHITECTURE.md.
//!
//! Nothing secret (tokens, codes, email, prompts) is ever logged or put in an error: errors are
//! always one of our own fixed sentences.

mod oauth;
mod problem;
mod provider;
mod store;

pub use problem::{AuthError, Problem, plain, problem_of};

use bytes::Bytes;
use oauth::{Ask, Attempt, PLAN_SCOPE, RESOURCE};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use store::{LockGuard, Saved, Tokens};
use veilrig_core::model::ModelProvider;

/// Renew an access token this many seconds before it ends.
const EARLY: u64 = 90;
/// When there is time, renew it this many seconds before, so that nobody has to wait for it.
const EARLY_WHEN_IDLE: u64 = 300;
/// A connection that was not used for longer than this is not trusted any more.
const KEEP_OPEN: Duration = Duration::from_secs(300);
/// The connection is not looked after more often than this.
const WARM_AGAIN: Duration = Duration::from_secs(30);
/// Tries after the first one when OpenAI is briefly unavailable.
const RETRIES: u32 = 3;
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);

/// Where OpenAI's services are. [`Endpoints::default`] is the real thing; tests use a local server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub issuer: String,
    pub discovery: String,
    pub authorize: String,
    pub token: String,
    /// Base of the public API, without a trailing slash.
    pub api: String,
    /// The preferred port for the browser to come back to.
    pub callback_port: u16,
    pub sign_in_timeout: Duration,
    /// First pause before trying again; it doubles each time.
    pub retry_delay: Duration,
}

impl Endpoints {
    fn at(auth: &str, api: String) -> Self {
        Self {
            issuer: auth.into(),
            discovery: format!("{auth}/.well-known/openid-configuration"),
            authorize: format!("{auth}/api/accounts/authorize"),
            token: format!("{auth}/api/accounts/oauth/token"),
            api,
            callback_port: 1455,
            sign_in_timeout: Duration::from_secs(300),
            retry_delay: Duration::from_millis(500),
        }
    }

    /// Everything on one local mock server, with short pauses.
    pub fn local(base: &str) -> Self {
        Self {
            retry_delay: Duration::from_millis(5),
            ..Self::at(base, format!("{base}/v1"))
        }
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::at(
            "https://auth.openai.com",
            "https://api.openai.com/v1".into(),
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Status {
    SignedOut,
    SignedIn {
        email: String,
        name: String,
        /// False when the person did not allow this app to use their plan.
        plan_enabled: bool,
    },
}

impl fmt::Debug for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Status::SignedOut => f.write_str("SignedOut"),
            Status::SignedIn { plan_enabled, .. } => f
                .debug_struct("SignedIn")
                .field("plan_enabled", plan_enabled)
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What to pass to [`ChatGpt::provider`].
    pub slug: String,
    /// What to show.
    pub name: String,
}

/// The person's ChatGPT connection. Cheap to clone; all clones share one sign-in.
#[derive(Clone)]
pub struct ChatGpt(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    ep: Endpoints,
    line: Mutex<Line>,
    /// Held while tokens are being renewed or replaced, so that happens one at a time.
    gate: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    /// First listed model, with the client id it was listed for.
    first_model: Mutex<Option<(String, String)>>,
    /// What each model takes, by client id and model: see [`provider::Wishes`].
    wishes: Mutex<HashMap<String, provider::Wishes>>,
}

/// The connections to OpenAI, kept open between requests.
struct Line {
    http: reqwest::Client,
    /// The last sign of life. By the clock on the wall: other clocks stand still while the computer
    /// sleeps, and after that the old connection is dead.
    used: Option<SystemTime>,
    /// When somebody last looked after it.
    warmed: Option<SystemTime>,
}

/// Longer ago than `age`, or the clock was changed.
fn older(at: Option<SystemTime>, age: Duration) -> bool {
    at.is_none_or(|t| t.elapsed().is_ok_and(|d| d > age) || t > SystemTime::now())
}

struct State {
    saved: Saved,
    /// The last write failed, so what is on disk is older than `saved`.
    unsaved: bool,
    /// Goes up with every sign-out. A sign-in or renewal that began before one saves nothing.
    departures: u64,
}

impl fmt::Debug for ChatGpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatGpt")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<u64>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
    revocation_endpoint: Option<String>,
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

/// A failed call: what to tell the person, plus the server's status and code for our own logic.
struct Failure {
    error: AuthError,
    status: u16,
    code: String,
    /// The part of the request that was not wanted, if the server named one we know.
    unwanted: Option<Wish>,
}

/// Parts of a request that only make it faster. A model or plan may refuse them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wish {
    Effort,
    Verbosity,
}

impl Wish {
    /// From the field that an error is about, or else from its message. Neither is kept.
    fn named(v: &Value) -> Option<Self> {
        let e = &v["error"];
        if let Some(field) = e["param"].as_str() {
            return match field.split('.').next() {
                Some("reasoning") => Some(Self::Effort),
                Some("text") => Some(Self::Verbosity),
                _ => None,
            };
        }
        let told = e["message"].as_str().or(v["detail"].as_str())?;
        if told.contains("reasoning.effort") {
            Some(Self::Effort)
        } else if told.contains("verbosity") {
            Some(Self::Verbosity)
        } else {
            None
        }
    }
}

impl From<AuthError> for Failure {
    fn from(error: AuthError) -> Self {
        Self {
            error,
            status: 0,
            code: String::new(),
            unwanted: None,
        }
    }
}

impl From<Problem> for Failure {
    fn from(p: Problem) -> Self {
        AuthError::from(p).into()
    }
}

/// The machine-readable code in an error body, reduced to characters that are safe to log.
fn error_code(v: &Value) -> String {
    let e = &v["error"];
    [&e["code"], &e["type"], e, &v["code"]]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect()
}

/// What an error code (from a response or from inside a stream) means for the person.
fn classify(status: u16, code: &str) -> AuthError {
    match code {
        "subscription_sharing_user_not_eligible"
        | "chatpass_v2_scope_not_authorized"
        | "chatpass_v2_invalid_authorization_context" => Problem::NotEligible.into(),
        "subscription_sharing_usage_limit_exceeded" => Problem::UsageLimit.into(),
        "subscription_sharing_invalid_user" => Problem::SignInAgain.into(),
        "subscription_sharing_usage_unavailable"
        | "subscription_sharing_user_unavailable"
        | "rate_limit_exceeded"
        | "server_error" => Problem::Busy.into(),
        "subscription_sharing_unsupported_capability" => AuthError::other(
            "This ChatGPT model cannot do what Assistant JV needs. Choose another model in Settings.",
        ),
        "model_not_found" => AuthError::other(
            "That ChatGPT model is not available to you. Choose another model in Settings.",
        ),
        "context_length_exceeded" => {
            AuthError::other("This task got too long for ChatGPT. Please start a new one.")
        }
        _ => match status {
            401 => Problem::SignInAgain.into(),
            403 if code.is_empty() => Problem::NotEligible.into(),
            408 | 429 | 500..=599 => Problem::Busy.into(),
            _ => Problem::Other.into(),
        },
    }
}

/// These mean the refresh token is finished for good.
fn sign_in_is_over(code: &str) -> bool {
    matches!(
        code,
        "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused"
    )
}

impl ChatGpt {
    /// Open (or create) the private folder that holds the sign-in. No network.
    pub fn open(dir: impl Into<PathBuf>) -> anyhow::Result<Self> {
        Self::with_endpoints(dir, Endpoints::default())
    }

    /// The same, against another server. For tests.
    pub fn with_endpoints(dir: impl Into<PathBuf>, ep: Endpoints) -> anyhow::Result<Self> {
        let dir = dir.into();
        store::prepare(&dir)?;
        store::host_id(&dir)?;
        let saved = store::load(&dir)?.unwrap_or_else(|| {
            tracing::warn!("the saved ChatGPT sign-in is damaged; signing in again will fix it");
            Saved::default()
        });
        Ok(Self(Arc::new(Inner {
            dir,
            line: Mutex::new(Line {
                http: new_client(&ep)?,
                used: None,
                warmed: None,
            }),
            ep,
            gate: Default::default(),
            state: Mutex::new(State {
                saved,
                unsaved: false,
                departures: 0,
            }),
            first_model: Mutex::new(None),
            wishes: Default::default(),
        })))
    }

    /// Who is signed in. No network.
    pub fn status(&self) -> Status {
        let state = guard(&self.0.state);
        match &state.saved.tokens {
            None => Status::SignedOut,
            Some(t) => Status::SignedIn {
                email: state.saved.email.clone(),
                name: state.saved.name.clone(),
                plan_enabled: has_plan(t),
            },
        }
    }

    /// Sign in with the system browser. `open_browser` gets the address to open. Gives up after
    /// five minutes. Dropping the future cancels it: the port is freed at once and no account is
    /// saved. Signing out while it waits has the same result, but the page stays open.
    ///
    /// Someone who signed in here before signs in to the same account again; to use a different
    /// one, call [`ChatGpt::use_another_account`] first.
    pub async fn sign_in(
        &self,
        open_browser: impl FnOnce(&str) -> std::io::Result<()> + Send,
    ) -> Result<Status, AuthError> {
        self.sync();
        let (prior, departures) = {
            let state = guard(&self.0.state);
            (state.saved.clone(), state.departures)
        };
        // Read now, not at the start of the app: after "Delete my data" it is a new one.
        let host_id = store::prepare(&self.0.dir)
            .and_then(|()| store::host_id(&self.0.dir))
            .map_err(|_| {
                AuthError::other(
                    "I could not save anything on this computer. Check the free space, then try again.",
                )
            })?;
        let attempt = Attempt::new()?;
        // Listen before the browser opens, so the answer cannot arrive too early.
        let (listener, port) = oauth::listen(self.0.ep.callback_port).await?;
        let redirect = oauth::redirect_uri(port);
        let url = attempt.url(&Ask {
            endpoint: &self.0.ep.authorize,
            host_id: &host_id,
            redirect: &redirect,
            client_id: prior.client_id.as_deref(),
            email: &prior.email,
            id_token: prior.tokens.as_ref().map(|t| t.id.as_str()),
            ask_consent: prior.tokens.as_ref().is_some_and(|t| !has_plan(t)),
        })?;
        open_browser(&url).map_err(|_| {
            AuthError::other("I could not open your web browser. Open it yourself, then try again.")
        })?;
        let callback = tokio::time::timeout(
            self.0.ep.sign_in_timeout,
            oauth::wait_for_callback(listener, port, &attempt.state),
        )
        .await
        .map_err(|_| AuthError::other("The sign-in took too long. Please try again."))?;
        let result = self
            .finish_sign_in(&attempt, &prior, departures, &redirect, &callback.params)
            .await;
        callback.answer(&result).await;
        result
    }

    async fn finish_sign_in(
        &self,
        attempt: &Attempt,
        prior: &Saved,
        departures: u64,
        redirect: &str,
        params: &HashMap<String, String>,
    ) -> Result<Status, AuthError> {
        let unfinished = || AuthError::other("The sign-in did not finish. Please try again.");
        match params.get("error").map(String::as_str) {
            Some("access_denied") => return Err(Problem::Declined.into()),
            Some(_) => return Err(unfinished()),
            None => {}
        }
        let returned = params.get("client_id").filter(|c| !c.is_empty());
        let client_id = match (&prior.client_id, returned) {
            (Some(known), None) => known,
            (Some(known), Some(c)) if known == c => known,
            (None, Some(c)) if c != oauth::NEW_CLIENT => c,
            _ => {
                tracing::warn!("sign-in came back without the expected client id");
                return Err(unfinished());
            }
        };
        let code = params.get("code").ok_or_else(unfinished)?;
        let answer = self
            .token_call(&[
                ("grant_type", "authorization_code"),
                ("client_id", client_id),
                ("code", code),
                ("code_verifier", &attempt.verifier),
                ("redirect_uri", redirect),
                ("resource", RESOURCE),
            ])
            .await
            .map_err(|f| match f.error.problem() {
                Problem::Busy | Problem::Offline => f.error,
                _ => unfinished(),
            })?;
        let id_token = answer.id_token.clone().ok_or_else(unfinished)?;
        let found = self.discover().await?;
        let keys: Value = self.get_public(&found.jwks_uri).await?;
        let who = oauth::check_id_token(
            &id_token,
            &keys,
            &found.issuer,
            client_id,
            &attempt.nonce,
            now(),
        )
        .map_err(|why| {
            tracing::warn!("the ChatGPT sign-in was refused: {why}");
            if why == "expired" {
                AuthError::other(
                    "The sign-in could not be checked. Set your computer's clock to the right time and try again.",
                )
            } else {
                unfinished()
            }
        })?;

        let _gate = self.0.gate.lock().await;
        let _lock = self.lock().await?;
        self.sync();
        let mut state = guard(&self.0.state);
        if state.departures != departures {
            drop(state);
            self.revoke_later(client_id.clone(), answer.refresh_token);
            return Err(AuthError::other(
                "You signed out before the sign-in was finished. Please try again.",
            ));
        }
        if prior.sub.as_ref().is_some_and(|s| *s != who.sub) {
            // Never put one account's tokens under another's client id. With no tokens left to
            // protect, forget the old account so the next try starts fresh with the new one.
            if state.saved.tokens.is_none() {
                self.replace(&mut state, Saved::default());
                return Err(AuthError::other(
                    "That is a different ChatGPT account from last time. Try once more to connect it.",
                ));
            }
            return Err(AuthError::other(
                "That is a different ChatGPT account, so nothing was changed. Sign out first to switch accounts.",
            ));
        }
        let scopes = answer.scope.as_ref().or_else(|| params.get("scope"));
        let saved = Saved {
            client_id: Some(client_id.clone()),
            sub: Some(who.sub),
            email: who.email,
            name: who.name,
            ended: false,
            tokens: Some(Tokens {
                scopes: scopes.map(|s| words(s)).unwrap_or_default(),
                expires_at: now() + answer.expires_in.unwrap_or(3600),
                access: answer.access_token,
                refresh: answer.refresh_token,
                id: id_token,
            }),
        };
        self.replace(&mut state, saved);
        drop(state);
        *guard(&self.0.first_model) = None;
        Ok(self.status())
    }

    /// Sign out: the tokens are deleted here and this returns; they are cancelled at OpenAI in the
    /// background, if it can be reached. The next sign-in goes to the same account, without asking
    /// for a new registration.
    pub async fn sign_out(&self) {
        self.leave(false)
    }

    /// Sign out and forget the account, so the next sign-in can be with a different one. Does not
    /// wait for OpenAI either.
    pub async fn use_another_account(&self) {
        self.leave(true)
    }

    /// Waits for nothing, also not for a renewal that is under way: that one sees `departures`
    /// and saves nothing.
    fn leave(&self, forget: bool) {
        self.sync();
        let old = {
            let mut state = guard(&self.0.state);
            state.departures += 1;
            let mut next = if forget {
                Saved::default()
            } else {
                state.saved.clone()
            };
            next.tokens = None;
            next.ended = false;
            next.email.clear();
            next.name.clear();
            let old = std::mem::replace(&mut state.saved, next.clone());
            state.unsaved =
                store::save(&self.0.dir, &next).is_err() && store::delete(&self.0.dir).is_err();
            if state.unsaved {
                tracing::warn!("could not delete the saved ChatGPT sign-in");
            }
            old
        };
        *guard(&self.0.first_model) = None;
        if let Some(client) = old.client_id {
            self.revoke_later(client, old.tokens.and_then(|t| t.refresh));
        }
    }

    /// Cancel a refresh token at OpenAI, in a task of its own and for 15 seconds at most.
    fn revoke_later(&self, client_id: String, token: Option<String>) {
        let Some(token) = token else { return };
        let me = self.clone();
        tokio::spawn(async move {
            let revoke = me.revoke(&client_id, &token);
            if !matches!(
                tokio::time::timeout(Duration::from_secs(15), revoke).await,
                Ok(true)
            ) {
                tracing::warn!("signed out here, but OpenAI could not be told");
            }
        });
    }

    async fn revoke(&self, client_id: &str, token: &str) -> bool {
        let mut pause = self.0.ep.retry_delay;
        for _ in 0..RETRIES {
            if let Ok(Discovery {
                revocation_endpoint: Some(url),
                ..
            }) = self.discover().await
            {
                let sent = self
                    .http()
                    .post(url)
                    .timeout(AUTH_TIMEOUT)
                    .form(&[
                        ("token", token),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", client_id),
                    ])
                    .send()
                    .await;
                match sent {
                    Ok(r) if r.status().is_success() => return true,
                    Ok(r) if !r.status().is_server_error() => return false,
                    _ => {}
                }
            }
            tokio::time::sleep(pause).await;
            pause *= 2;
        }
        false
    }

    /// The models this account may use, in OpenAI's order.
    pub async fn models(&self) -> Result<Vec<ModelInfo>, AuthError> {
        let client = self.client_id();
        let resp = self.call("/models", None).await.map_err(|f| f.error)?;
        let v: Value = resp
            .json()
            .await
            .map_err(|_| AuthError::from(Problem::Offline))?;
        let listed = v["models"].as_array().ok_or(Problem::Other)?;
        let models: Vec<ModelInfo> = listed
            .iter()
            .filter(|m| m["visibility"] == "list")
            .filter_map(|m| {
                let slug = m["slug"].as_str()?.to_string();
                let name = m["display_name"].as_str().unwrap_or(&slug).to_string();
                guard(&self.0.wishes)
                    .entry(format!("{client} {slug}"))
                    .or_insert_with(|| provider::Wishes::listed(m));
                Some(ModelInfo { slug, name })
            })
            .collect();
        // The first request does not have to ask again.
        if let Some(first) = models.first() {
            *guard(&self.0.first_model) = Some((client, first.slug.clone()));
        }
        Ok(models)
    }

    /// A model provider on the person's plan. `None` uses the first listed model.
    pub fn provider(&self, model: Option<String>) -> Arc<dyn ModelProvider> {
        Arc::new(provider::Provider::new(self.clone(), model))
    }

    fn client_id(&self) -> String {
        let state = guard(&self.0.state);
        state.saved.client_id.clone().unwrap_or_default()
    }

    fn first_model_known(&self) -> Option<String> {
        let client = self.client_id();
        let known = guard(&self.0.first_model);
        known
            .as_ref()
            .filter(|(c, _)| *c == client)
            .map(|(_, slug)| slug.clone())
    }

    async fn first_model(&self) -> Result<String, AuthError> {
        if let Some(slug) = self.first_model_known() {
            return Ok(slug);
        }
        let first = self.models().await?.into_iter().next().ok_or_else(|| {
            AuthError::other("Your ChatGPT account has no model that Assistant JV can use.")
        })?;
        Ok(first.slug)
    }

    // ---- the connection ----

    /// The client to send with. After a long pause, or a night in which the computer slept, it is a
    /// new one: a request on a dead connection would hang.
    fn http(&self) -> reqwest::Client {
        let mut line = guard(&self.0.line);
        if line.used.is_some() && older(line.used, KEEP_OPEN) {
            self.new_line(&mut line);
        }
        line.http.clone()
    }

    fn new_line(&self, line: &mut Line) {
        if let Ok(c) = new_client(&self.0.ep) {
            line.http = c;
        }
        line.used = None;
    }

    /// Somebody may be about to ask something: open the connection, and renew an access token that
    /// ends soon. Nothing about the person is sent for that, except to renew the token. Without a
    /// sign-in nothing happens at all.
    pub(crate) async fn warm(&self, wants_model: bool) {
        let Ok(token) = self.usable(None, EARLY_WHEN_IDLE) else {
            return;
        };
        {
            let mut line = guard(&self.0.line);
            if !older(line.warmed, WARM_AGAIN) || !older(line.used, WARM_AGAIN) {
                return;
            }
            line.warmed = Some(SystemTime::now());
        }
        let connect = async {
            // The list of models is needed before the first request: that opens the connection too.
            if wants_model && self.first_model_known().is_none() {
                let _ = self.first_model().await;
                return;
            }
            // No token and no body. The answer does not matter, only that there is one.
            let sent = self
                .http()
                .head(format!("{}/models", self.0.ep.api))
                .timeout(Duration::from_secs(4))
                .send()
                .await;
            let mut line = guard(&self.0.line);
            match sent {
                Ok(_) => line.used = Some(SystemTime::now()),
                Err(_) => self.new_line(&mut line),
            }
        };
        let renew = async {
            if token.is_none() {
                let _ = self.renewed(None, EARLY_WHEN_IDLE).await;
            }
        };
        futures::join!(connect, renew);
    }

    // ---- tokens ----

    /// Take over what another running copy has saved. Called with the locks held, or just before
    /// reading. If our own last write failed, ours is the newer one.
    fn sync(&self) {
        let mut state = guard(&self.0.state);
        if state.unsaved && !self.0.dir.exists() {
            // Everything was deleted: do not bring the old account back.
            state.saved = Saved::default();
            state.unsaved = false;
        } else if state.unsaved {
            state.unsaved = store::save(&self.0.dir, &state.saved).is_err();
        } else if let Ok(Some(saved)) = store::load(&self.0.dir) {
            state.saved = saved;
        }
    }

    fn replace(&self, state: &mut State, saved: Saved) {
        state.saved = saved;
        state.unsaved = store::save(&self.0.dir, &state.saved).is_err();
        if state.unsaved {
            // Keep going on the copy in memory: throwing it away would lose the sign-in.
            tracing::warn!("could not save the ChatGPT sign-in; it will be tried again");
        }
    }

    async fn lock(&self) -> Result<LockGuard, AuthError> {
        store::lock(&self.0.dir, Duration::from_secs(45))
            .await
            .ok_or(Problem::Busy.into())
    }

    /// The access token, unless it ends within `early` seconds or is the one that was just
    /// `rejected`.
    fn usable(&self, rejected: Option<&str>, early: u64) -> Result<Option<String>, AuthError> {
        let state = guard(&self.0.state);
        let Some(t) = &state.saved.tokens else {
            return Err(if state.saved.ended {
                Problem::SignInAgain
            } else {
                Problem::NotSignedIn
            }
            .into());
        };
        if !has_plan(t) {
            return Err(Problem::PlanUseOff.into());
        }
        let fresh = t.expires_at > now() + early && rejected != Some(t.access.as_str());
        Ok(fresh.then(|| t.access.clone()))
    }

    async fn access_token(&self, rejected: Option<&str>) -> Result<String, AuthError> {
        if let Some(t) = self.usable(rejected, EARLY)? {
            return Ok(t);
        }
        self.renewed(rejected, EARLY).await
    }

    async fn renewed(&self, rejected: Option<&str>, early: u64) -> Result<String, AuthError> {
        let me = self.clone();
        let rejected = rejected.map(str::to_string);
        // In its own task: if the caller is cancelled half-way, the new refresh token (the old
        // one is already used up) must still be saved.
        tokio::spawn(async move { me.renew(rejected.as_deref(), early).await })
            .await
            .map_err(|_| AuthError::from(Problem::Other))?
    }

    async fn renew(&self, rejected: Option<&str>, early: u64) -> Result<String, AuthError> {
        let _gate = self.0.gate.lock().await;
        let _lock = self.lock().await?;
        self.sync();
        // Someone else may have renewed it while we waited.
        if let Some(t) = self.usable(rejected, early)? {
            return Ok(t);
        }
        let (saved, departures) = {
            let state = guard(&self.0.state);
            (state.saved.clone(), state.departures)
        };
        let (Some(client_id), Some(old)) = (&saved.client_id, &saved.tokens) else {
            return Err(Problem::SignInAgain.into());
        };
        let answer = match &old.refresh {
            None => Err(Failure {
                code: "refresh_token_expired".into(),
                ..Problem::SignInAgain.into()
            }),
            Some(refresh) => {
                self.token_call(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", client_id),
                    ("refresh_token", refresh),
                    ("resource", RESOURCE),
                ])
                .await
            }
        };
        let mut state = guard(&self.0.state);
        if state.departures != departures {
            // Signed out meanwhile. The token we just got is one that nobody will use.
            drop(state);
            if let Ok(a) = answer {
                self.revoke_later(client_id.clone(), a.refresh_token);
            }
            return Err(Problem::NotSignedIn.into());
        }
        match answer {
            Ok(a) => {
                let tokens = Tokens {
                    access: a.access_token.clone(),
                    refresh: a.refresh_token.or_else(|| old.refresh.clone()),
                    id: old.id.clone(),
                    expires_at: now() + a.expires_in.unwrap_or(3600),
                    scopes: a.scope.map_or_else(|| old.scopes.clone(), |s| words(&s)),
                };
                let plan = has_plan(&tokens);
                let next = Saved {
                    tokens: Some(tokens),
                    ..saved.clone()
                };
                self.replace(&mut state, next);
                if plan {
                    Ok(a.access_token)
                } else {
                    Err(Problem::PlanUseOff.into())
                }
            }
            Err(f) if sign_in_is_over(&f.code) => {
                let next = Saved {
                    tokens: None,
                    ended: true,
                    ..saved.clone()
                };
                self.replace(&mut state, next);
                Err(Problem::SignInAgain.into())
            }
            // A passing failure: the old token may have a little life left.
            Err(_) if old.expires_at > now() + 5 && rejected != Some(old.access.as_str()) => {
                Ok(old.access.clone())
            }
            Err(f) => Err(f.error),
        }
    }

    /// One call to the token endpoint. Never repeated here: codes and refresh tokens work once.
    async fn token_call(&self, form: &[(&str, &str)]) -> Result<TokenAnswer, Failure> {
        let resp = self
            .http()
            .post(&self.0.ep.token)
            .timeout(AUTH_TIMEOUT)
            .form(form)
            .send()
            .await
            .map_err(|_| Problem::Offline)?;
        if resp.status().is_success() {
            let body = resp.bytes().await.map_err(|_| Problem::Offline)?;
            return serde_json::from_slice(&body).map_err(|_| Problem::Other.into());
        }
        Err(read_failure(resp).await)
    }

    async fn get_public<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, AuthError> {
        let resp = self
            .http()
            .get(url)
            .timeout(AUTH_TIMEOUT)
            .send()
            .await
            .map_err(|_| Problem::Offline)?;
        if !resp.status().is_success() {
            return Err(Problem::Busy.into());
        }
        let body = resp.bytes().await.map_err(|_| Problem::Offline)?;
        serde_json::from_slice(&body).map_err(|_| Problem::Busy.into())
    }

    async fn discover(&self) -> Result<Discovery, AuthError> {
        let d: Discovery = self.get_public(&self.0.ep.discovery).await?;
        let plain_http = self.0.ep.issuer.starts_with("http://127.0.0.1");
        let safe = |u: &str| plain_http || u.starts_with("https://");
        if d.issuer.trim_end_matches('/') != self.0.ep.issuer
            || !safe(&d.jwks_uri)
            || !d.revocation_endpoint.as_deref().is_none_or(safe)
        {
            tracing::warn!("OpenAI's sign-in description is not what was expected");
            return Err(Problem::Other.into());
        }
        Ok(d)
    }

    // ---- calls to the API ----

    /// GET (no body) or POST `path` with the person's token. Renews the token once on a 401 and
    /// tries again a few times when OpenAI is briefly unavailable; nothing else is repeated.
    async fn call(&self, path: &str, body: Option<Bytes>) -> Result<reqwest::Response, Failure> {
        let url = format!("{}{path}", self.0.ep.api);
        let mut token = self.access_token(None).await?;
        let mut renewed = false;
        let mut tries = 0;
        let mut pause = self.0.ep.retry_delay;
        loop {
            let http = self.http();
            let req = match &body {
                Some(b) => http
                    .post(&url)
                    .header("content-type", "application/json")
                    .header("accept", "text/event-stream")
                    .body(b.clone()),
                None => http.get(&url).timeout(AUTH_TIMEOUT),
            };
            let sent = req.bearer_auth(&token).send().await;
            {
                let mut line = guard(&self.0.line);
                match &sent {
                    Ok(_) => line.used = Some(SystemTime::now()),
                    // Whatever is wrong with this connection, the next request gets another one.
                    Err(_) => self.new_line(&mut line),
                }
            }
            let failure = match sent {
                Ok(r) if r.status().is_success() => return Ok(r),
                Ok(r) if r.status() == StatusCode::UNAUTHORIZED && !renewed => {
                    renewed = true;
                    token = self.access_token(Some(&token)).await?;
                    continue;
                }
                Ok(r) => {
                    let asked = r
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse().ok())
                        .map(Duration::from_secs);
                    let f = read_failure(r).await;
                    if f.error.problem() != Problem::Busy
                        || asked.is_some_and(|d| d > Duration::from_secs(20))
                    {
                        return Err(f);
                    }
                    pause = pause.max(asked.unwrap_or_default());
                    f
                }
                Err(e) if e.is_connect() => Problem::Offline.into(),
                // It may have arrived, so sending it again could use the plan twice.
                Err(_) => return Err(Problem::Offline.into()),
            };
            if tries == RETRIES {
                return Err(failure);
            }
            tries += 1;
            tokio::time::sleep(pause).await;
            pause *= 2;
        }
    }
}

fn has_plan(t: &Tokens) -> bool {
    t.scopes.iter().any(|s| s == PLAN_SCOPE)
}

async fn read_failure(resp: reqwest::Response) -> Failure {
    let status = resp.status().as_u16();
    let body = tokio::time::timeout(Duration::from_secs(10), resp.bytes()).await;
    let body = body
        .ok()
        .and_then(Result::ok)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or_default();
    let code = error_code(&body);
    // The message in the body can repeat what was sent, so only the code is kept.
    tracing::warn!(status, code, "ChatGPT refused a request");
    Failure {
        error: classify(status, &code),
        status,
        code,
        unwanted: Wish::named(&body),
    }
}

fn new_client(ep: &Endpoints) -> reqwest::Result<reqwest::Client> {
    let mut http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // The longest silence allowed while an answer is streaming.
        .read_timeout(Duration::from_secs(300))
        // A new connection takes several trips to OpenAI and back, so it is kept for the next
        // request. The small checks notice when it has died.
        .pool_idle_timeout(KEEP_OPEN)
        .http2_keep_alive_interval(Duration::from_secs(20))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("assistant-jv/", env!("CARGO_PKG_VERSION")));
    if ep.api.starts_with("http://127.0.0.1") {
        http = http.no_proxy();
    }
    http.build()
}
