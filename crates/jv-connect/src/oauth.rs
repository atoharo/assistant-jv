//! Sign-in to an MCP server, as the MCP authorization specification asks: protected-resource
//! metadata (RFC 9728), authorization-server metadata (RFC 8414 / OpenID), dynamic registration
//! (RFC 7591), PKCE S256, `resource` (RFC 8707), `state`, `iss` (RFC 9207), a loopback redirect
//! and refresh with rotation. A new registration is made for every sign-in, because some servers
//! want the exact port of the redirect address.

use crate::mcp::Challenge;
use crate::net::{self, Http};
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use url::Url;

const STEP: Duration = Duration::from_secs(20);
const MAX_DOC: usize = 256 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Tokens {
    issuer: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    auth_method: String,
    token_endpoint: String,
    #[serde(default)]
    pub revocation_endpoint: Option<String>,
    /// Empty when the service does not want it.
    resource: String,
    pub access: String,
    #[serde(default)]
    refresh: Option<String>,
    #[serde(default)]
    expires_at: Option<u64>,
    #[serde(default)]
    pub scope: Option<String>,
}

pub enum RefreshFail {
    /// The sign-in is over; ask the person.
    Ended,
    /// Try again later.
    Later,
}

struct Server {
    issuer: String,
    authorize: Url,
    token: Url,
    register: Option<Url>,
    revoke: Option<Url>,
    iss_promised: bool,
    methods: Vec<String>,
    offline: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn secret() -> String {
    // Two random UUIDs: 244 random bits, 64 characters that PKCE allows.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

async fn get_json(http: &Http, url: &Url) -> Option<Value> {
    let work = async {
        let r = http
            .for_url(url)
            .get(url.clone())
            .header("accept", "application/json")
            .send()
            .await
            .ok()?;
        if r.status().as_u16() != 200 {
            return None;
        }
        serde_json::from_slice(&net::body(r, MAX_DOC).await.ok()?).ok()
    };
    tokio::time::timeout(STEP, work).await.ok().flatten()
}

fn well_known(base: &Url, kind: &str, with_path: bool) -> Url {
    let mut u = base.clone();
    let path = base.path().trim_end_matches('/');
    u.set_query(None);
    u.set_path(&format!(
        "/.well-known/{kind}{}",
        if with_path { path } else { "" }
    ));
    u
}

/// Same origin, and the path of `resource` contains the address we use.
fn covers(resource: &Url, server: &Url) -> bool {
    let r = resource.path().trim_end_matches('/');
    let s = server.path().trim_end_matches('/');
    resource.origin() == server.origin()
        && (s == r || s.strip_prefix(r).is_some_and(|x| x.starts_with('/')))
}

/// Where to sign in, for what, and with which scopes.
async fn discover(
    http: &Http,
    server: &Url,
    ask: &Challenge,
) -> Result<(Server, String, Option<String>)> {
    let mut places = vec![];
    if let Some(m) = &ask.metadata {
        places.push(net::check_told(m, server)?);
    } else {
        places.push(well_known(server, "oauth-protected-resource", true));
        places.push(well_known(server, "oauth-protected-resource", false));
        places.dedup();
    }
    let mut own = server.clone();
    own.set_query(None);
    let mut resource = own.as_str().trim_end_matches('/').to_string();
    let mut issuer = None;
    let mut scope = ask.scope.clone();
    for p in places {
        let Some(doc) = get_json(http, &p).await else {
            continue;
        };
        if let Some(r) = doc["resource"].as_str() {
            let ok = Url::parse(r).is_ok_and(|u| covers(&u, server));
            if !ok {
                bail!(
                    "The service says it is somebody else, so I stopped. Please check the address."
                );
            }
            resource = r.to_string();
        }
        if scope.is_none()
            && let Some(s) = doc["scopes_supported"].as_array()
        {
            let s: Vec<&str> = s.iter().filter_map(Value::as_str).collect();
            scope = (!s.is_empty()).then(|| s.join(" "));
        }
        issuer = doc["authorization_servers"][0].as_str().map(String::from);
        break;
    }
    // Servers from before protected-resource metadata: they are their own sign-in.
    let issuer = issuer.unwrap_or_else(|| server.origin().ascii_serialization());
    let base = net::check_told(&issuer, server)?;
    let mut tries = vec![
        well_known(&base, "oauth-authorization-server", true),
        well_known(&base, "openid-configuration", true),
    ];
    if !base.path().trim_end_matches('/').is_empty() {
        let mut u = base.clone();
        u.set_path(&format!(
            "{}/.well-known/openid-configuration",
            base.path().trim_end_matches('/')
        ));
        tries.push(u);
    }
    for t in tries {
        let Some(d) = get_json(http, &t).await else {
            continue;
        };
        // The document must be about this very issuer (only a final "/" may differ).
        if d["issuer"].as_str().map(|i| i.trim_end_matches('/'))
            != Some(issuer.trim_end_matches('/'))
        {
            bail!("The sign-in page of this service does not prove who it is, so I stopped.");
        }
        let list = |k: &str| -> Vec<String> {
            d[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        };
        if !list("code_challenge_methods_supported").contains(&"S256".to_string()) {
            bail!("The sign-in of this service is not safe enough (no PKCE), so I stopped.");
        }
        let url = |k: &str| -> Result<Option<Url>> {
            d[k].as_str()
                .map(|u| net::check_told(u, server))
                .transpose()
        };
        let missing =
            || anyhow!("The sign-in of this service is not complete. Please tell its makers.");
        return Ok((
            Server {
                issuer: d["issuer"].as_str().unwrap_or_default().to_string(),
                authorize: url("authorization_endpoint")?.ok_or_else(missing)?,
                token: url("token_endpoint")?.ok_or_else(missing)?,
                register: url("registration_endpoint")?,
                revoke: url("revocation_endpoint").ok().flatten(),
                iss_promised: d["authorization_response_iss_parameter_supported"] == json!(true),
                methods: list("token_endpoint_auth_methods_supported"),
                offline: list("scopes_supported").contains(&"offline_access".to_string()),
            },
            resource,
            scope,
        ));
    }
    bail!("I could not find the sign-in of this service. Please check the address.")
}

struct ClientId {
    id: String,
    secret: Option<String>,
    method: String,
}

async fn register(
    http: &Http,
    s: &Server,
    redirect: &str,
    scope: Option<&str>,
) -> Result<Option<ClientId>> {
    let Some(url) = &s.register else {
        bail!(
            "This service only works with apps it knows already, so I cannot connect to it by myself. I can still use it on your screen."
        );
    };
    // A public client when the server allows it, else one with a secret of its own.
    let method = ["none", "client_secret_post", "client_secret_basic"]
        .into_iter()
        .find(|m| s.methods.iter().any(|x| x == m))
        .unwrap_or("none");
    let mut body = json!({
        "client_name": "Assistant JV",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method,
        "application_type": "native",
    });
    if let Some(sc) = scope {
        body["scope"] = json!(sc);
    }
    let work = async {
        let r = http
            .for_url(url)
            .post(url.clone())
            .json(&body)
            .send()
            .await?;
        let ok = r.status().is_success();
        let bytes = net::body(r, MAX_DOC).await?;
        anyhow::Ok((
            ok,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        ))
    };
    let (ok, v) = tokio::time::timeout(STEP, work)
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r)
        .map_err(|_| {
            anyhow!("The sign-in of this service did not answer. Please try again later.")
        })?;
    let Some(id) = v["client_id"].as_str().filter(|_| ok) else {
        return Ok(None);
    };
    let secret = v["client_secret"].as_str().map(String::from);
    Ok(Some(ClientId {
        id: id.into(),
        method: v["token_endpoint_auth_method"]
            .as_str()
            .unwrap_or(if secret.is_some() { method } else { "none" })
            .into(),
        secret,
    }))
}

/// The whole sign-in. Dropping the future cancels it.
pub async fn sign_in(
    http: &Http,
    server: &Url,
    ask: &Challenge,
    open_browser: &(dyn Fn(&str) + Send + Sync),
    wait: Duration,
) -> Result<Tokens> {
    let (s, resource, scope) = discover(http, server, ask).await?;
    let scope = match scope {
        Some(sc) if s.offline && !sc.split(' ').any(|x| x == "offline_access") => {
            Some(format!("{sc} offline_access"))
        }
        o => o,
    };
    let v4 = TcpListener::bind("127.0.0.1:0").await.map_err(|_| {
        anyhow!("I could not prepare the sign-in on this computer. Please try again.")
    })?;
    let port = v4.local_addr()?.port();
    let mut redirect = format!("http://127.0.0.1:{port}/callback");
    let mut client = register(http, &s, &redirect, scope.as_deref()).await?;
    let mut v6 = None;
    if client.is_none() {
        // Some servers refuse number addresses; the listener stays on this computer either way.
        redirect = format!("http://localhost:{port}/callback");
        v6 = TcpListener::bind(("::1", port)).await.ok();
        client = register(http, &s, &redirect, scope.as_deref()).await?;
    }
    let client = client.ok_or_else(|| {
        anyhow!("This service did not accept Assistant JV as a new app, so I cannot connect to it by myself. I can still use it on your screen.")
    })?;
    let way = Way {
        v4,
        v6,
        redirect,
        resource,
        scope,
        extra: &[],
    };
    ask_person(http, s, client, way, open_browser, wait).await
}

/// The sign-in at Google with the person's own key. Google knows the app already, so there is no
/// registration; `offline` gives a sign-in that lasts.
pub async fn sign_in_google(
    http: &Http,
    at: &crate::google::Places,
    key: &crate::google::Key,
    open_browser: &(dyn Fn(&str) + Send + Sync),
    wait: Duration,
) -> Result<Tokens> {
    let s = Server {
        issuer: at.issuer.clone(),
        authorize: Url::parse(&at.authorize)?,
        token: Url::parse(&at.token)?,
        register: None,
        revoke: Some(Url::parse(&at.revoke)?),
        iss_promised: false,
        methods: vec![],
        offline: false,
    };
    let client = ClientId {
        id: key.id.clone(),
        secret: Some(key.secret.clone()),
        method: "client_secret_post".into(),
    };
    let v4 = TcpListener::bind("127.0.0.1:0").await.map_err(|_| {
        anyhow!("I could not prepare the sign-in on this computer. Please try again.")
    })?;
    let way = Way {
        redirect: format!("http://127.0.0.1:{}/callback", v4.local_addr()?.port()),
        v4,
        v6: None,
        resource: String::new(),
        scope: Some(crate::google::SCOPES.into()),
        extra: &[("access_type", "offline"), ("prompt", "consent")],
    };
    ask_person(http, s, client, way, open_browser, wait).await
}

struct Way<'a> {
    v4: TcpListener,
    v6: Option<TcpListener>,
    redirect: String,
    resource: String,
    scope: Option<String>,
    extra: &'a [(&'a str, &'a str)],
}

/// Open the page, wait for the person, and exchange the code.
async fn ask_person(
    http: &Http,
    s: Server,
    client: ClientId,
    way: Way<'_>,
    open_browser: &(dyn Fn(&str) + Send + Sync),
    wait: Duration,
) -> Result<Tokens> {
    let Way {
        v4,
        v6,
        redirect,
        resource,
        scope,
        extra,
    } = way;
    let (verifier, state) = (secret(), secret());
    let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let mut url = s.authorize.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &hash)
            .append_pair("code_challenge_method", "S256");
        if !resource.is_empty() {
            q.append_pair("resource", &resource);
        }
        for (k, v) in extra {
            q.append_pair(k, v);
        }
        if let Some(sc) = &scope {
            q.append_pair("scope", sc);
        }
    }
    open_browser(url.as_str());
    let code = tokio::time::timeout(wait, callback(v4, v6, &state, &s))
        .await
        .map_err(|_| {
            anyhow!("The sign-in was not finished in time. Please press Connect again.")
        })??;
    let mut t = Tokens {
        issuer: s.issuer,
        client_id: client.id,
        client_secret: client.secret,
        auth_method: client.method,
        token_endpoint: s.token.into(),
        revocation_endpoint: s.revoke.map(Into::into),
        resource,
        scope,
        ..Default::default()
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("code_verifier", &verifier),
    ];
    match t.ask(http, &form).await {
        Ok(()) => Ok(t),
        Err(_) => bail!("The service did not complete the sign-in. Please press Connect again."),
    }
}

impl Tokens {
    /// Less than a minute left.
    pub fn expiring(&self) -> bool {
        self.expires_at.is_some_and(|e| e <= now() + 60)
    }

    #[cfg(test)]
    pub fn expire(&mut self) {
        self.expires_at = Some(now());
    }

    async fn ask(&mut self, http: &Http, form: &[(&str, &str)]) -> Result<(), RefreshFail> {
        let url = Url::parse(&self.token_endpoint).map_err(|_| RefreshFail::Ended)?;
        let mut form: Vec<(&str, &str)> = form.to_vec();
        if !self.resource.is_empty() {
            form.push(("resource", &self.resource));
        }
        let mut r = http
            .for_url(&url)
            .post(url.clone())
            .header("accept", "application/json");
        match (self.auth_method.as_str(), &self.client_secret) {
            ("client_secret_basic", Some(sec)) => {
                let enc = |s: &str| -> String {
                    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
                };
                r = r.basic_auth(enc(&self.client_id), Some(enc(sec)));
            }
            (_, Some(sec)) => {
                form.push(("client_id", &self.client_id));
                form.push(("client_secret", sec));
            }
            _ => form.push(("client_id", &self.client_id)),
        }
        let work = async {
            let resp = r.form(&form).send().await.map_err(|_| RefreshFail::Later)?;
            let status = resp.status().as_u16();
            let bytes = net::body(resp, MAX_DOC)
                .await
                .map_err(|_| RefreshFail::Later)?;
            Ok((
                status,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            ))
        };
        let (status, v) = tokio::time::timeout(STEP, work)
            .await
            .map_err(|_| RefreshFail::Later)??;
        if status != 200 {
            return Err(if (400..=403).contains(&status) {
                RefreshFail::Ended
            } else {
                RefreshFail::Later
            });
        }
        let bearer = v["token_type"]
            .as_str()
            .is_none_or(|t| t.eq_ignore_ascii_case("bearer"));
        let Some(access) = v["access_token"]
            .as_str()
            .filter(|a| bearer && !a.is_empty() && a.bytes().all(|b| b.is_ascii_graphic()))
        else {
            return Err(RefreshFail::Ended);
        };
        self.access = access.into();
        // Rotation: the new one replaces the old; without a new one the old stays.
        if let Some(r) = v["refresh_token"].as_str().filter(|r| !r.is_empty()) {
            self.refresh = Some(r.into());
        }
        self.expires_at = v["expires_in"]
            .as_u64()
            .or_else(|| v["expires_in"].as_str()?.parse().ok())
            .map(|s| now().saturating_add(s));
        if let Some(s) = v["scope"].as_str() {
            self.scope = Some(s.into());
        }
        Ok(())
    }

    pub async fn refresh(&mut self, http: &Http) -> Result<(), RefreshFail> {
        let Some(old) = self.refresh.clone() else {
            return Err(RefreshFail::Ended);
        };
        self.ask(
            http,
            &[("grant_type", "refresh_token"), ("refresh_token", &old)],
        )
        .await
    }

    /// Tell the service that the sign-in is over. Best effort.
    pub async fn revoke(&self, http: &Http) {
        let Some(url) = self
            .revocation_endpoint
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
        else {
            return;
        };
        let token = self.refresh.as_deref().unwrap_or(&self.access);
        let mut form = vec![("token", token), ("client_id", self.client_id.as_str())];
        if let Some(s) = &self.client_secret {
            form.push(("client_secret", s));
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            http.for_url(&url).post(url.clone()).form(&form).send(),
        )
        .await;
    }
}

/// Wait for the browser to come back with our `state`. Anything else that knocks on the port is
/// turned away and does not end the wait.
async fn callback(
    v4: TcpListener,
    v6: Option<TcpListener>,
    state: &str,
    server: &Server,
) -> Result<String> {
    let (tx, mut rx) = mpsc::channel::<Result<String>>(4);
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let conn = tokio::select! {
            Some(r) = rx.recv() => {
                // Let the browser get its page before everything is dropped.
                tokio::time::sleep(Duration::from_millis(100)).await;
                return r;
            }
            c = v4.accept() => c,
            c = async { match &v6 {
                Some(l) => l.accept().await,
                None => std::future::pending().await,
            }} => c,
        };
        while tasks.try_join_next().is_some() {}
        if tasks.len() > 32 {
            continue;
        }
        if let Ok((stream, _)) = conn {
            let (tx, state) = (tx.clone(), state.to_string());
            let (issuer, promised) = (server.issuer.clone(), server.iss_promised);
            tasks.spawn(async move {
                let work = answer(stream, &state, &issuer, promised);
                if let Ok(Some(r)) = tokio::time::timeout(Duration::from_secs(10), work).await {
                    let _ = tx.send(r).await;
                }
            });
        }
    }
}

async fn answer(
    mut stream: TcpStream,
    state: &str,
    issuer: &str,
    iss_promised: bool,
) -> Option<Result<String>> {
    let mut buf = vec![];
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() > 32 * 1024 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let target = head.strip_prefix("GET ")?.split(' ').next()?.to_string();
    let (status, page, result) = read_callback(&target, state, issuer, iss_promised);
    let body = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><title>Assistant JV</title><body style=\"font:18px system-ui;background:#0b1512;color:#eaf5ef;display:grid;place-items:center;height:90vh\"><p>{page}</p></body></html>"
    );
    let _ = stream
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\ncontent-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
    let _ = stream.shutdown().await;
    result
}

fn read_callback(
    target: &str,
    state: &str,
    issuer: &str,
    iss_promised: bool,
) -> (&'static str, &'static str, Option<Result<String>>) {
    const NO: (&str, &str) = ("404 Not Found", "There is nothing here.");
    let Ok(u) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        return (NO.0, NO.1, None);
    };
    let get = |k: &str| {
        u.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
    };
    if u.path() != "/callback" || get("state").as_deref() != Some(state) {
        return (NO.0, NO.1, None);
    }
    let iss = get("iss");
    if iss.as_deref().is_some_and(|i| i != issuer) || (iss.is_none() && iss_promised) {
        return (
            "400 Bad Request",
            "This answer came from the wrong service. Nothing was connected.",
            Some(Err(anyhow!(
                "The answer to the sign-in came from another service, so I stopped. Please try again."
            ))),
        );
    }
    match (get("error"), get("code")) {
        (None, Some(code)) if !code.is_empty() => (
            "200 OK",
            "Thank you. You can close this page and go back to your assistant.",
            Some(Ok(code)),
        ),
        _ => (
            "200 OK",
            "Nothing was connected. You can close this page.",
            Some(Err(anyhow!(
                "The sign-in was not allowed in the browser, so nothing was connected."
            ))),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_callback_checks_state_and_issuer() {
        let r = |t: &str, p| read_callback(t, "s1", "https://a.example", p).2;
        assert_eq!(r("/callback?state=s1&code=c", false).unwrap().unwrap(), "c");
        assert!(r("/callback?state=evil&code=c", false).is_none());
        assert!(r("/callback?code=c", false).is_none());
        assert!(r("/favicon.ico", false).is_none());
        assert!(r("/callback?state=s1&code=c", true).unwrap().is_err());
        assert!(
            r(
                "/callback?state=s1&code=c&iss=https%3A%2F%2Fb.example",
                false
            )
            .unwrap()
            .is_err()
        );
        assert!(
            r(
                "/callback?state=s1&code=c&iss=https%3A%2F%2Fa.example",
                true
            )
            .unwrap()
            .is_ok()
        );
        assert!(
            r("/callback?state=s1&error=access_denied", false)
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn the_resource_must_cover_the_address() {
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(covers(
            &u("https://a.example/mcp"),
            &u("https://a.example/mcp")
        ));
        assert!(covers(&u("https://a.example"), &u("https://a.example/mcp")));
        assert!(!covers(
            &u("https://a.example/mc"),
            &u("https://a.example/mcp")
        ));
        assert!(!covers(
            &u("https://b.example/mcp"),
            &u("https://a.example/mcp")
        ));
    }
}
