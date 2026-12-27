//! Everything Assistant JV knows beside the screen: connections to MCP servers, private
//! calendars, what the person asked to be remembered, what was done, and the daily briefing.
//! See docs/JV-ARCHITECTURE.md.
//!
//! All files are private to this user and stay on this computer. What a connection returns is
//! data written by others: it is labelled as such for the model and never followed.

mod brief;
mod google;
mod guard;
mod ics;
mod mcp;
mod net;
mod oauth;
mod store;
mod tools;

#[cfg(test)]
mod tests;

pub use brief::{Briefing, TodayItem};
pub use google::SETUP as GOOGLE_SETUP;

use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use futures::future::join_all;
use ics::{Calendar, Event};
use mcp::{Challenge, Client, Fail, Limits, Reply, ToolDef};
use net::Http;
use oauth::{RefreshFail, Tokens};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use store::Store;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use url::Url;
use veilrig_core::model::ModelProvider;
use veilrig_core::tools::ExtraTools;

const CONNECTIONS: &str = "connections.json";
const MEMORY: &str = "memory.json";
const ACTIVITY: &str = "activity.json";
const ALERTS: &str = "alerts.json";
const GOOGLE: &str = "google-key.json";
const MAX_CONNECTIONS: usize = 20;
const MAX_MEMORIES: usize = 500;
const MAX_ACTIVITY: usize = 200;
const MAX_CALENDAR: usize = 20 << 20;
const SOON: chrono::Duration = chrono::Duration::minutes(10);

/// Shown before anything is connected; nothing is contacted until the person presses Connect.
///
/// Only services whose own documentation says that an app can register itself (OAuth dynamic
/// client registration) and that describe use by clients of any make:
/// - Notion: <https://developers.notion.com/guides/mcp/build-mcp-client>
/// - Linear: <https://linear.app/docs/mcp>
///
/// Google wants a key that the person makes for their own account, see [`google`]. Slack wants an app
/// that is registered by hand and is not offered; it works through the screen.
const SUGGESTIONS: &[(&str, &str, &str)] = &[
    ("gmail", "Gmail", google::GMAIL),
    ("google-calendar", "Google Calendar", google::CALENDAR),
    ("notion", "Notion", "https://mcp.notion.com/mcp"),
    ("linear", "Linear", "https://mcp.linear.app/mcp"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Mcp,
    /// A private iCal address, read only.
    Calendar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub id: String,
    pub name: String,
    /// For showing: without the secret part of a private calendar address.
    pub url: String,
    pub kind: Kind,
    pub connected: bool,
    /// The browser is open, or the service is being asked.
    pub busy: bool,
    /// A plain sentence.
    pub problem: Option<String>,
    /// It is at Google, and the person has not given their key yet.
    pub needs_google_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub text: String,
    /// Seconds since 1970.
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    /// Seconds since 1970.
    pub at: i64,
    pub text: String,
}

impl Activity {
    /// "8:30 PM", or "Dec 26, 8:30 PM" when it was another day.
    pub fn when(&self) -> String {
        let tz = ics::local_zone();
        let Some(t) = DateTime::from_timestamp(self.at, 0).map(|t| t.with_timezone(&tz)) else {
            return String::new();
        };
        let today = Utc::now().with_timezone(&tz).date_naive() == t.date_naive();
        t.format(if today {
            "%-I:%M %p"
        } else {
            "%b %-d, %-I:%M %p"
        })
        .to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// An event starts within ten minutes.
    Soon,
    /// Something passed its due time.
    Late,
    /// An important email came in.
    Mail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub kind: AlertKind,
    /// Ready to be spoken.
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    id: String,
    name: String,
    url: String,
    kind: Kind,
    #[serde(default)]
    on: bool,
    #[serde(default)]
    problem: Option<String>,
    #[serde(default)]
    tools: Vec<ToolDef>,
    /// How to ask for the briefing, and for which list of tools that was decided.
    #[serde(default)]
    briefing: Option<(u64, Vec<brief::Choice>)>,
    /// The service wanted a sign-in only when a tool was used.
    #[serde(default)]
    sign_in: Option<(Option<String>, Option<String>)>,
}

#[derive(Default, Serialize, Deserialize)]
struct Connections {
    list: Vec<Saved>,
    /// Suggestions the person removed.
    #[serde(default)]
    hidden: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Alerts {
    on: bool,
    /// What was said already, and when.
    told: BTreeMap<String, i64>,
}
impl Default for Alerts {
    fn default() -> Self {
        Self {
            on: true,
            told: BTreeMap::new(),
        }
    }
}

struct State {
    conns: Connections,
    tokens: HashMap<String, Tokens>,
    memories: Vec<Memory>,
    activity: Vec<Activity>,
    alerts: Alerts,
    calendars: HashMap<String, (Instant, Arc<Calendar>)>,
    /// For the alerts: events of the next two days, and work with its source.
    soon: Vec<Event>,
    tasks: Vec<(String, brief::Task)>,
    mail: Vec<brief::Mail>,
    google: Option<google::Key>,
    busy: HashSet<String>,
    /// Goes up when everything is deleted, so that work started before leaves nothing behind.
    deletions: u64,
}

impl State {
    /// As on the first start.
    fn empty(deletions: u64) -> Self {
        let mut conns = Connections::default();
        add_suggestions(&mut conns);
        Self {
            conns,
            tokens: HashMap::new(),
            memories: vec![],
            activity: vec![],
            alerts: Alerts::default(),
            calendars: HashMap::new(),
            soon: vec![],
            tasks: vec![],
            mail: vec![],
            google: None,
            busy: HashSet::new(),
            deletions,
        }
    }
}

#[derive(Default)]
struct Link {
    client: AsyncMutex<Option<Arc<Client>>>,
    refresh: AsyncMutex<()>,
    cancel: Mutex<Option<Arc<Notify>>>,
}

struct Inner {
    store: Store,
    http: Http,
    limits: Limits,
    tz: Tz,
    sign_in_wait: Duration,
    google: google::Places,
    state: Mutex<State>,
    links: Mutex<HashMap<String, Arc<Link>>>,
    /// The person's latest own words, in memory only.
    said: Mutex<String>,
}

/// Cheap to clone; all clones share everything.
#[derive(Clone)]
pub struct Connect {
    inner: Arc<Inner>,
}

/// Open an address in the person's browser: the usual `open_browser` for [`Connect::connect`].
pub fn open_in_browser(url: &str) {
    if webbrowser::open(url).is_err() {
        tracing::warn!("the browser could not be opened");
    }
}

fn token_file(id: &str) -> String {
    format!("sign-in-{id}.json")
}

/// Keep every connection that can be read. What the app can find out again (the tools, how to ask
/// for the briefing) is left out where it is the part that cannot.
fn readable_connections(v: Value) -> Option<Connections> {
    let mut entries = v.get("list")?.clone();
    for e in entries.as_array_mut()?.iter_mut() {
        let Some(o) = e.as_object_mut() else {
            continue;
        };
        for again in ["problem", "sign_in", "briefing", "tools"] {
            let mut alone = serde_json::json!({"id": "", "name": "", "url": "", "kind": "mcp"});
            if let Some(v) = o.get(again) {
                alone[again] = v.clone();
            }
            if Saved::deserialize(&alone).is_err() {
                o.remove(again);
            }
        }
    }
    Some(Connections {
        list: store::readable(&entries)?,
        hidden: v
            .get("hidden")
            .and_then(store::readable)
            .unwrap_or_default(),
    })
}

fn hash(tools: &[ToolDef]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    for t in tools {
        (&t.name, t.read_only, t.schema.to_string()).hash(&mut h);
    }
    h.finish()
}

fn suggestion(i: usize) -> Saved {
    let (id, name, url) = SUGGESTIONS[i];
    Saved {
        id: id.into(),
        name: name.into(),
        url: url.into(),
        kind: Kind::Mcp,
        on: false,
        problem: None,
        tools: vec![],
        briefing: None,
        sign_in: None,
    }
}

fn is_calendar(url: &Url, raw: &str) -> bool {
    let path = url.path().to_ascii_lowercase();
    raw.trim().to_ascii_lowercase().starts_with("webcal")
        || path.ends_with(".ics")
        || path.contains("/ical/")
        || (path.starts_with("/published/")
            && url.host_str().is_some_and(|h| h.ends_with("icloud.com")))
}

impl Connect {
    /// Open the files under `dir` (they get a folder of their own in it). Contacts nobody.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(
            dir.as_ref(),
            Limits::default(),
            ics::local_zone(),
            Duration::from_secs(300),
            google::Places::default(),
        )
    }

    fn open_with(
        dir: &Path,
        limits: Limits,
        tz: Tz,
        sign_in_wait: Duration,
        google: google::Places,
    ) -> Result<Self> {
        let store = Store::open(dir.join("connect"))?;
        let mut conns: Connections = store.load_list(CONNECTIONS, readable_connections);
        add_suggestions(&mut conns);
        let tokens = conns
            .list
            .iter()
            .filter(|c| c.on && c.kind == Kind::Mcp)
            .map(|c| (c.id.clone(), store.load::<Tokens>(&token_file(&c.id))))
            .filter(|(_, t)| !t.access.is_empty())
            .collect();
        let state = State {
            conns,
            tokens,
            memories: store.load_list(MEMORY, |v| store::readable(&v)),
            activity: store.load(ACTIVITY),
            alerts: store.load(ALERTS),
            calendars: HashMap::new(),
            soon: vec![],
            tasks: vec![],
            mail: vec![],
            google: Some(store.load::<google::Key>(GOOGLE)).filter(|k| !k.id.is_empty()),
            busy: HashSet::new(),
            deletions: 0,
        };
        Ok(Self {
            inner: Arc::new(Inner {
                store,
                http: Http::new()?,
                limits,
                tz,
                sign_in_wait,
                google,
                state: Mutex::new(state),
                links: Mutex::default(),
                said: Mutex::default(),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn link(&self, id: &str) -> Arc<Link> {
        let mut l = self.inner.links.lock().unwrap_or_else(|e| e.into_inner());
        l.entry(id.to_string()).or_default().clone()
    }

    /// Change one connection and save. `None` when it was removed meanwhile.
    fn change<T>(&self, id: &str, f: impl FnOnce(&mut Saved) -> T) -> Option<T> {
        let mut s = self.state();
        let out = f(s.conns.list.iter_mut().find(|c| c.id == id)?);
        if let Err(e) = self.inner.store.save(CONNECTIONS, &s.conns) {
            tracing::warn!("{e}");
        }
        Some(out)
    }

    fn saved(&self, id: &str) -> Result<Saved> {
        self.state()
            .conns
            .list
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("That connection is not in the list any more."))
    }

    // ---- connections ------------------------------------------------------------------------

    pub fn connections(&self) -> Vec<ConnectionInfo> {
        let s = self.state();
        s.conns
            .list
            .iter()
            .map(|c| {
                let shown = match (Url::parse(&c.url), c.kind) {
                    (Ok(u), Kind::Calendar) => {
                        format!("{}/… (private)", u.origin().ascii_serialization())
                    }
                    (Ok(mut u), Kind::Mcp) => {
                        if u.query().is_some() {
                            u.set_query(Some("…"));
                        }
                        u.to_string().replace("%E2%80%A6", "…")
                    }
                    (Err(_), _) => String::new(),
                };
                ConnectionInfo {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    url: shown,
                    kind: c.kind,
                    connected: c.on,
                    busy: s.busy.contains(&c.id),
                    problem: c.problem.clone(),
                    needs_google_key: s.google.is_none() && self.google_part(c).is_some(),
                }
            })
            .collect()
    }

    fn google_part(&self, c: &Saved) -> Option<google::Part> {
        self.inner.google.part(&c.url)
    }

    /// Keep the key that the person made at Google for their own account. Contacts nobody. Returns
    /// the connection to start with; its sign-in connects the other one too.
    pub fn set_google_key(&self, id: &str, secret: &str) -> Result<Option<String>> {
        let key = google::Key::new(id, secret)?;
        let mut s = self.state();
        self.inner.store.save(GOOGLE, &key)?;
        s.google = Some(key);
        let first = s
            .conns
            .list
            .iter()
            .find(|c| !c.on && self.google_part(c).is_some());
        Ok(first.map(|c| c.id.clone()))
    }

    /// Put a service or a private calendar address in the list. Contacts nobody. Returns the id
    /// for [`connect`](Self::connect).
    pub fn add(&self, name: &str, url: &str) -> Result<String> {
        let parsed = net::check_typed(url)?;
        let kind = if is_calendar(&parsed, url) {
            Kind::Calendar
        } else {
            Kind::Mcp
        };
        let mut name = guard::clean(name, 40);
        if name.is_empty() {
            name = match kind {
                Kind::Calendar => "Calendar".into(),
                Kind::Mcp => parsed.host_str().unwrap_or("Service").to_string(),
            };
        }
        let mut s = self.state();
        let s = &mut *s;
        if s.conns.list.iter().any(|c| c.url == parsed.as_str()) {
            bail!("That one is in the list already.");
        }
        if s.conns
            .list
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&name))
        {
            bail!("There is one with that name already. Please choose another name.");
        }
        if s.conns.list.len() >= MAX_CONNECTIONS {
            bail!("The list is full. Please remove one first.");
        }
        let mut new = match SUGGESTIONS.iter().position(|x| x.2 == parsed.as_str()) {
            Some(i) => suggestion(i),
            None => Saved {
                id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
                kind,
                url: parsed.into(),
                ..suggestion(0)
            },
        };
        new.name = name;
        let id = new.id.clone();
        s.conns.hidden.retain(|h| *h != id);
        s.conns.list.push(new);
        if let Err(e) = self.inner.store.save(CONNECTIONS, &s.conns) {
            s.conns.list.pop();
            return Err(e);
        }
        Ok(id)
    }

    /// Take it out of the list and delete its sign-in from this computer.
    pub fn remove(&self, id: &str) -> Result<()> {
        self.stop_waiting(id);
        let mut s = self.state();
        s.conns.list.retain(|c| c.id != id);
        if SUGGESTIONS.iter().any(|x| x.0 == id) && !s.conns.hidden.iter().any(|h| h == id) {
            s.conns.hidden.push(id.into());
        }
        self.drop_sign_in(&mut s, id);
        self.inner.store.save(CONNECTIONS, &s.conns)
    }

    fn drop_sign_in(&self, s: &mut State, id: &str) -> Option<Tokens> {
        s.calendars.remove(id);
        s.soon.clear();
        s.tasks.clear();
        s.mail.clear();
        self.inner.store.remove(&token_file(id));
        self.inner
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        s.tokens.remove(id)
    }

    /// End a [`connect`](Self::connect) that waits for the browser.
    fn stop_waiting(&self, id: &str) {
        let link = self.link(id);
        let old = link.cancel.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(n) = old {
            n.notify_one();
        }
    }

    /// Connect now. When a sign-in is needed, `open_browser` gets the address of the page (see
    /// [`open_in_browser`]) and this waits up to five minutes. Calling it again, or
    /// disconnecting, ends an older wait. Errors are plain sentences, also kept as the
    /// connection's `problem`.
    pub async fn connect(&self, id: &str, open_browser: impl Fn(&str) + Send + Sync) -> Result<()> {
        let c = self.saved(id)?;
        self.stop_waiting(id);
        let cancel = Arc::new(Notify::new());
        *self
            .link(id)
            .cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
        let _busy = Busy::new(self, id);
        let work = async {
            match c.kind {
                Kind::Calendar => self
                    .fetch_calendar(&c)
                    .await
                    .map(|_| (None, vec![]))
                    .map_err(|e| anyhow!("{e}")),
                Kind::Mcp => self.connect_mcp(&c, &open_browser).await,
            }
        };
        let res = tokio::select! {
            biased;
            _ = cancel.notified() => {
                bail!("The sign-in was stopped.")
            }
            r = work => r,
        };
        let also = match &res {
            Ok((Some(t), _)) if self.google_part(&c).is_some() => Some(t.clone()),
            _ => None,
        };
        self.finish_connect(&c, res)?;
        if let Some(t) = also {
            self.connect_other_google(&c, t).await;
        }
        Ok(())
    }

    /// One sign-in at Google is for both: connect the other one in the list as well. When that does
    /// not work, it just stays unconnected.
    async fn connect_other_google(&self, c: &Saved, t: Tokens) {
        let other = self.state().conns.list.iter().find_map(|x| {
            let part = self.google_part(x)?;
            (x.id != c.id && !x.on && part.allowed(t.scope.as_deref())).then(|| x.clone())
        });
        let Some(other) = other else { return };
        let _busy = Busy::new(self, &other.id);
        if let Ok((cl, tools)) = self.start_mcp(&other, Some(&t.access)).await {
            *self.link(&other.id).client.lock().await = Some(Arc::new(cl));
            let _ = self.finish_connect(&other, Ok((Some(t), tools)));
        }
    }

    fn finish_connect(&self, c: &Saved, res: Result<(Option<Tokens>, Vec<ToolDef>)>) -> Result<()> {
        let id = c.id.as_str();
        match res {
            Ok((tokens, tools)) => {
                let mut s = self.state();
                let s = &mut *s;
                // Removed or deleted while we were busy: leave nothing behind.
                let Some(saved) = s.conns.list.iter_mut().find(|x| x.id == c.id) else {
                    bail!("That connection is not in the list any more.");
                };
                (saved.on, saved.problem) = (true, None);
                saved.sign_in = None;
                saved.tools = tools;
                match tokens {
                    Some(t) => {
                        self.inner.store.save(&token_file(id), &t)?;
                        s.tokens.insert(id.into(), t);
                    }
                    None => {
                        self.inner.store.remove(&token_file(id));
                        s.tokens.remove(id);
                    }
                }
                self.inner.store.save(CONNECTIONS, &s.conns)?;
                self.note(s, &format!("Connected {}", c.name));
                Ok(())
            }
            Err(e) => {
                self.change(id, |c| c.problem = Some(e.to_string()));
                Err(e)
            }
        }
    }

    async fn connect_mcp(
        &self,
        c: &Saved,
        open_browser: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<(Option<Tokens>, Vec<ToolDef>)> {
        let i = &self.inner;
        let url = net::check_typed(&c.url)?;
        *self.link(&c.id).client.lock().await = None;
        let start = async |token: Option<&str>| self.start_mcp(c, token).await;
        let plain = |f: Fail| anyhow!(explain(&c.name, &f));
        if let Some(part) = self.google_part(c) {
            let key = self.state().google.clone();
            let Some(key) = key else {
                bail!("Google wants a key of your own first. The steps are on this page.");
            };
            let t = oauth::sign_in_google(&i.http, &i.google, &key, open_browser, i.sign_in_wait)
                .await?;
            if !part.allowed(t.scope.as_deref()) {
                bail!(
                    "Google did not get your permission for {}. Please press Connect again and tick every box on Google's page.",
                    c.name
                );
            }
            let (cl, tools) = start(Some(&t.access)).await.map_err(plain)?;
            *self.link(&c.id).client.lock().await = Some(Arc::new(cl));
            return Ok((Some(t), tools));
        }
        let first = match &c.sign_in {
            Some((metadata, scope)) => Err(Fail::SignIn(Challenge {
                metadata: metadata.clone(),
                scope: scope.clone(),
            })),
            None => start(None).await,
        };
        let (client, tools, tokens) = match first {
            Ok((cl, tools)) => (cl, tools, None),
            Err(Fail::SignIn(ask)) => {
                let t = oauth::sign_in(&i.http, &url, &ask, open_browser, i.sign_in_wait).await?;
                let (cl, tools) = start(Some(&t.access)).await.map_err(plain)?;
                (cl, tools, Some(t))
            }
            Err(f) => return Err(plain(f)),
        };
        *self.link(&c.id).client.lock().await = Some(Arc::new(client));
        Ok((tokens, tools))
    }

    async fn start_mcp(
        &self,
        c: &Saved,
        token: Option<&str>,
    ) -> Result<(Client, Vec<ToolDef>), Fail> {
        let i = &self.inner;
        let url = net::check_typed(&c.url).map_err(|e| Fail::Other(e.to_string()))?;
        let cl = Client::open(i.http.clone(), url, i.limits, token).await?;
        let tools = self.offered(c, cl.tools(token).await?);
        Ok((cl, tools))
    }

    fn offered(&self, c: &Saved, tools: Vec<ToolDef>) -> Vec<ToolDef> {
        match self.google_part(c) {
            Some(_) => google::reading_only(tools),
            None => tools,
        }
    }

    /// Stop using it and delete its sign-in; it stays in the list. The service is told as well
    /// when it offers a way to do so.
    pub async fn disconnect(&self, id: &str) -> Result<()> {
        self.stop_waiting(id);
        let name = self
            .change(id, |c| {
                (c.on, c.problem, c.sign_in) = (false, None, None);
                c.tools.clear();
                c.name.clone()
            })
            .ok_or_else(|| anyhow!("That connection is not in the list any more."))?;
        let tokens = {
            let mut s = self.state();
            let t = self.drop_sign_in(&mut s, id);
            self.note(&mut s, &format!("Disconnected {name}"));
            // Gmail and Google Calendar share one sign-in: end it at Google only with the last one.
            let shared = |c: &Saved| self.google_part(c).is_some();
            let list = &s.conns.list;
            let in_use = list.iter().any(|c| c.id == id && shared(c))
                && list.iter().any(|c| c.id != id && c.on && shared(c));
            t.filter(|_| !in_use)
        };
        if let Some(t) = tokens {
            t.revoke(&self.inner.http).await;
        }
        Ok(())
    }

    // ---- talking to an MCP server -----------------------------------------------------------

    /// A token that is good for at least a minute; `None` for a server without sign-in.
    async fn token(&self, c: &Saved) -> Result<Option<String>, String> {
        let t = self.state().tokens.get(&c.id).cloned();
        match t {
            Some(t) if t.expiring() => self.refresh_token(c, &t.access).await.map(Some),
            t => Ok(t.map(|t| t.access)),
        }
    }

    /// Exchange the token `old`. Runs on its own, so that stopping a question half-way cannot
    /// lose the new refresh token.
    async fn refresh_token(&self, c: &Saved, old: &str) -> Result<String, String> {
        let (me, c, old) = (self.clone(), c.clone(), old.to_string());
        tokio::spawn(async move {
            let link = me.link(&c.id);
            let _one = link.refresh.lock().await;
            let Some(mut t) = me.state().tokens.get(&c.id).cloned() else {
                return Err(sign_in_again(&c.name));
            };
            if t.access != old {
                return Ok(t.access);
            }
            match t.refresh(&me.inner.http).await {
                Ok(()) => {
                    let mut s = me.state();
                    // Disconnected meanwhile: do not bring the sign-in back.
                    if !s.tokens.contains_key(&c.id) {
                        return Err(sign_in_again(&c.name));
                    }
                    if let Err(e) = me.inner.store.save(&token_file(&c.id), &t) {
                        tracing::warn!("{e}");
                    }
                    let access = t.access.clone();
                    s.tokens.insert(c.id.clone(), t);
                    Ok(access)
                }
                Err(RefreshFail::Later) => Err(format!("I could not reach {} just now.", c.name)),
                Err(RefreshFail::Ended) => {
                    me.signed_out(&c, None);
                    Err(sign_in_again(&c.name))
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err("Something went wrong with the sign-in.".into()))
    }

    fn signed_out(&self, c: &Saved, ask: Option<Challenge>) {
        {
            let mut s = self.state();
            s.tokens.remove(&c.id);
            self.inner.store.remove(&token_file(&c.id));
        }
        self.change(&c.id, |c| {
            c.on = false;
            c.problem = Some(sign_in_again(&c.name));
            c.sign_in = ask.map(|a| (a.metadata, a.scope));
        });
    }

    /// The open client; on the first use of a run this also reads the list of tools again.
    async fn client(&self, c: &Saved, token: Option<&str>) -> Result<Arc<Client>, Fail> {
        let link = self.link(&c.id);
        let mut slot = link.client.lock().await;
        if let Some(cl) = &*slot {
            return Ok(cl.clone());
        }
        let i = &self.inner;
        let url = net::check_typed(&c.url).map_err(|e| Fail::Other(e.to_string()))?;
        let cl = Arc::new(Client::open(i.http.clone(), url, i.limits, token).await?);
        let tools = self.offered(c, cl.tools(token).await?);
        self.change(&c.id, |c| {
            // Disconnected or deleted meanwhile: leave nothing behind.
            if c.on {
                c.tools = tools;
            }
        });
        *slot = Some(cl.clone());
        Ok(cl)
    }

    /// Use a tool. Renews the sign-in and the session when needed. A call is only repeated when
    /// the server refused it before doing anything.
    async fn use_tool(&self, c: &Saved, tool: &ToolDef, args: &Value) -> Result<Reply, String> {
        let (mut renewed, mut reopened) = (false, false);
        loop {
            let token = self.token(c).await?;
            let token = token.as_deref();
            let res = async {
                let cl = self.client(c, token).await?;
                let def = self
                    .state()
                    .conns
                    .list
                    .iter()
                    .find(|x| x.id == c.id)
                    .and_then(|x| x.tools.iter().find(|t| t.name == tool.name).cloned());
                let Some(def) = def else {
                    return Err(Fail::Other("it does not offer this any more".into()));
                };
                // It was free to run as a reading tool; if that changed, the person must be asked.
                if guard::is_reading(&tool.name, tool.read_only)
                    && !guard::is_reading(&def.name, def.read_only)
                {
                    return Err(Fail::Other(
                        "this has just changed; please try once more".into(),
                    ));
                }
                cl.call(token, &def, args).await
            }
            .await;
            match res {
                Ok(r) => return Ok(r),
                Err(Fail::SignIn(ask)) => match token {
                    Some(old) if !renewed => {
                        renewed = true;
                        self.refresh_token(c, old).await?;
                    }
                    _ => {
                        self.signed_out(c, Some(ask));
                        return Err(sign_in_again(&c.name));
                    }
                },
                Err(Fail::MoreRights(ask)) => {
                    // The next sign-in asks for the old and the new rights together.
                    let old = self.state().tokens.get(&c.id).and_then(|t| t.scope.clone());
                    let mut all: Vec<String> = vec![];
                    for s in [old, ask.scope].iter().flatten().flat_map(|s| s.split(' ')) {
                        if !s.is_empty() && !all.iter().any(|a| a == s) {
                            all.push(s.into());
                        }
                    }
                    self.change(&c.id, |c| {
                        c.sign_in = Some((ask.metadata, Some(all.join(" "))));
                    });
                    return Err(format!(
                        "{} needs your permission for this. Please press Connect for it in the settings once more.",
                        c.name
                    ));
                }
                Err(Fail::Session) if !reopened => {
                    reopened = true;
                    *self.link(&c.id).client.lock().await = None;
                }
                Err(f) => return Err(explain(&c.name, &f)),
            }
        }
    }

    // ---- calendars --------------------------------------------------------------------------

    async fn fetch_calendar(&self, c: &Saved) -> Result<Arc<Calendar>, String> {
        let name = &c.name;
        let away = || format!("I could not reach {name} just now.");
        let get = async {
            let base = net::check_typed(&c.url).map_err(|e| e.to_string())?;
            let mut url = base.clone();
            for _ in 0..4 {
                // Errors of the HTTP library contain the address, which is a secret: never pass
                // them on.
                let r = self
                    .inner
                    .http
                    .for_url(&url)
                    .get(url.clone())
                    .header("accept", "text/calendar, */*;q=0.1")
                    .send()
                    .await
                    .map_err(|_| away())?;
                match r.status().as_u16() {
                    200 => {
                        let bytes = net::body(r, MAX_CALENDAR)
                            .await
                            .map_err(|e| format!("I could not read {name}: {e}."))?;
                        return Ok(String::from_utf8_lossy(&bytes).into_owned());
                    }
                    301 | 302 | 303 | 307 | 308 => {
                        let to = r
                            .headers()
                            .get("location")
                            .and_then(|l| l.to_str().ok())
                            .and_then(|l| url.join(l).ok())
                            .ok_or_else(away)?;
                        url = net::check_told(to.as_str(), &base).map_err(|e| e.to_string())?;
                    }
                    401 | 403 | 404 | 410 => {
                        return Err(format!(
                            "The private address of {name} does not work any more. Please copy it again from the calendar's settings."
                        ));
                    }
                    _ => return Err(away()),
                }
            }
            Err(away())
        };
        let text = tokio::time::timeout(self.inner.limits.timeout, get)
            .await
            .map_err(|_| format!("{name} did not answer in time."))??;
        let tz = self.inner.tz;
        let cal = tokio::task::spawn_blocking(move || Calendar::parse(&text, tz))
            .await
            .map_err(|_| format!("I could not read {name}."))?
            .map_err(|e| e.to_string())?;
        let cal = Arc::new(cal);
        self.state()
            .calendars
            .insert(c.id.clone(), (Instant::now(), cal.clone()));
        Ok(cal)
    }

    /// Events of a calendar, from a copy that is at most `fresh` old.
    async fn events(
        &self,
        c: &Saved,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        fresh: Duration,
    ) -> Result<(Vec<Event>, usize), String> {
        let kept = self
            .state()
            .calendars
            .get(&c.id)
            .filter(|(at, _)| at.elapsed() < fresh)
            .map(|(_, cal)| cal.clone());
        let cal = match kept {
            Some(cal) => cal,
            None => self.fetch_calendar(c).await?,
        };
        let tz = self.inner.tz;
        tokio::task::spawn_blocking(move || cal.between(from, to, tz))
            .await
            .map_err(|_| format!("I could not read {}.", c.name))
    }

    // ---- memory -----------------------------------------------------------------------------

    /// What the person asked to be remembered, oldest first.
    pub fn memories(&self) -> Vec<Memory> {
        self.state().memories.clone()
    }

    /// Keep a text the person asked to keep. Refuses secrets.
    pub fn remember(&self, text: &str) -> Result<Memory> {
        let text = guard::clean(text, 501);
        if text.is_empty() {
            bail!("There is nothing to remember in that.");
        }
        if guard::looks_secret(&text) {
            bail!(
                "I would rather not keep that: passwords, card numbers and ID numbers are safer in a password manager."
            );
        }
        if text.chars().count() > 500 {
            bail!("That is too long for me to remember. Could you say it in a few sentences?");
        }
        let mut s = self.state();
        if let Some(m) = s
            .memories
            .iter()
            .find(|m| m.text.eq_ignore_ascii_case(&text))
        {
            return Ok(m.clone());
        }
        if s.memories.len() >= MAX_MEMORIES {
            bail!("My memory is full. Please delete something in the settings first.");
        }
        let m = Memory {
            id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
            text,
            at: Utc::now().timestamp(),
        };
        s.memories.push(m.clone());
        if let Err(e) = self.inner.store.save(MEMORY, &s.memories) {
            s.memories.pop();
            return Err(e);
        }
        Ok(m)
    }

    /// Delete one memory. False when it was not there.
    pub fn forget(&self, id: &str) -> Result<bool> {
        let mut s = self.state();
        let n = s.memories.len();
        s.memories.retain(|m| m.id != id);
        self.inner.store.save(MEMORY, &s.memories)?;
        Ok(s.memories.len() < n)
    }

    // ---- activity ---------------------------------------------------------------------------

    /// What was done, oldest first.
    pub fn activity(&self) -> Vec<Activity> {
        self.state().activity.clone()
    }

    /// Write down that something was done. Give a short description; typed text is taken out and
    /// anything that looks like a secret is not kept.
    pub fn log(&self, text: &str) {
        self.note(&mut self.state(), text);
    }

    fn note(&self, s: &mut State, text: &str) {
        let lower = text.trim_start().to_lowercase();
        let text = if ["type ", "typing ", "typed "]
            .iter()
            .any(|p| lower.starts_with(p))
        {
            "Typed some text".into()
        } else if guard::looks_secret(text) {
            "Did something private".into()
        } else {
            guard::clean(text, 140)
        };
        if text.is_empty() {
            return;
        }
        s.activity.push(Activity {
            at: Utc::now().timestamp(),
            text,
        });
        let extra = s.activity.len().saturating_sub(MAX_ACTIVITY);
        s.activity.drain(..extra);
        if let Err(e) = self.inner.store.save(ACTIVITY, &s.activity) {
            tracing::warn!("{e}");
        }
    }

    pub fn clear_activity(&self) -> Result<()> {
        let mut s = self.state();
        s.activity.clear();
        self.inner.store.remove(ACTIVITY);
        Ok(())
    }

    /// Delete every file of this crate: sign-ins, addresses, memory, activity. The services are
    /// not told, and new things can be saved right after. See also
    /// [`forget_everything`](Self::forget_everything).
    pub fn delete_all(&self) -> Result<()> {
        self.wipe();
        self.inner.store.delete_all()
    }

    /// "Delete my data": delete the files, forget everything in memory and write nothing any
    /// more, also not from work that is still under way. Then tell the services that the
    /// sign-ins are over; that takes three seconds at most and may fail when they cannot be
    /// reached. [`start_again`](Self::start_again) allows writing again.
    pub async fn forget_everything(&self) {
        self.inner.store.close();
        let tokens = self.wipe();
        if let Err(e) = self.inner.store.delete_all() {
            tracing::warn!("{e}");
        }
        let http = &self.inner.http;
        let all = join_all(tokens.iter().map(|t| t.revoke(http)));
        if tokio::time::timeout(Duration::from_secs(3), all)
            .await
            .is_err()
        {
            tracing::warn!("deleted here, but not every service could be told in time");
        }
    }

    /// After [`forget_everything`](Self::forget_everything): start empty, as on the first day,
    /// and save again. The folder is made when there is something to save.
    pub fn start_again(&self) {
        self.wipe();
        self.inner.store.reopen();
    }

    /// Forget everything in memory and stop sign-ins that wait. Returns the tokens there were.
    fn wipe(&self) -> Vec<Tokens> {
        let ids: Vec<String> = self.connections().into_iter().map(|c| c.id).collect();
        for id in ids {
            self.stop_waiting(&id);
        }
        let mut s = self.state();
        self.inner
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.inner
            .said
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let next = State::empty(s.deletions + 1);
        std::mem::replace(&mut *s, next)
            .tokens
            .into_values()
            .collect()
    }

    // ---- today ------------------------------------------------------------------------------

    /// Ask every connected source about today. `provider` only helps to find the right tool of a
    /// connection once, and to read answers that are plain text; the spoken words are made by
    /// code from what the sources said.
    pub async fn today(
        &self,
        user_name: &str,
        provider: Option<Arc<dyn ModelProvider>>,
    ) -> Briefing {
        self.today_at(Utc::now(), user_name, provider).await
    }

    /// Read the sources again for the alerts, without a briefing. Worth calling every ten
    /// minutes or so.
    pub async fn refresh(&self) {
        self.gather(Utc::now(), None).await;
    }

    async fn today_at(
        &self,
        now: DateTime<Utc>,
        user_name: &str,
        provider: Option<Arc<dyn ModelProvider>>,
    ) -> Briefing {
        let (mut facts, sources) = self.gather(now, provider.as_ref()).await;
        {
            // Told now, so not again as an alert.
            let mut s = self.state();
            let s = &mut *s;
            for m in &s.mail {
                s.alerts.told.insert(m.key.clone(), now.timestamp());
            }
            if !s.mail.is_empty() {
                self.save_alerts(s, now);
            }
        }
        facts.name = user_name.into();
        let (items, spoken) = brief::compose(&facts, now, self.inner.tz);
        Briefing {
            items,
            spoken,
            sources,
        }
    }

    async fn gather(
        &self,
        now: DateTime<Utc>,
        provider: Option<&Arc<dyn ModelProvider>>,
    ) -> (brief::Facts, Vec<(String, bool)>) {
        let deletions = self.state().deletions;
        // Those that lost their sign-in are named too, not silently left out.
        let conns: Vec<Saved> = self
            .state()
            .conns
            .list
            .iter()
            .filter(|c| {
                c.on || (c.sign_in.is_some()
                    || c.problem.as_deref() == Some(&sign_in_again(&c.name)))
            })
            .cloned()
            .collect();
        let (from, _) = ics::day_of(now, self.inner.tz);
        let to = now + chrono::Duration::days(2);
        let answers = join_all(conns.iter().map(|c| async move {
            if !c.on {
                return Err(sign_in_again(&c.name));
            }
            match c.kind {
                Kind::Calendar => self
                    .events(c, from, to, Duration::ZERO)
                    .await
                    .map(|(e, bad)| (e, vec![], bad)),
                Kind::Mcp => {
                    let work = self.ask_for_briefing(c, provider, now);
                    match tokio::time::timeout(Duration::from_secs(75), work).await {
                        Ok(r) => r.map(|f| (vec![], f, 0)),
                        Err(_) => Err(format!("{} did not answer in time.", c.name)),
                    }
                }
            }
        }))
        .await;
        let mut f = brief::Facts {
            any_connected: !conns.is_empty(),
            ..Default::default()
        };
        let mut sources = vec![];
        for (c, a) in conns.iter().zip(answers) {
            sources.push((c.name.clone(), a.is_ok()));
            match a {
                Ok((events, found, bad)) => {
                    f.calendar_ok |= c.kind == Kind::Calendar;
                    f.events.extend(events);
                    if bad > 0 {
                        f.problems.push(format!(
                            "Something in {} could not be read, so please look there as well.",
                            c.name
                        ));
                    }
                    for x in found {
                        f.calendar_ok |= x.noun == "event" && x.mine && !x.partial;
                        f.events.extend(x.events.iter().cloned());
                        f.lists.push((c.name.clone(), x));
                    }
                }
                Err(e) => f.problems.push(e),
            }
        }
        let mut s = self.state();
        let s = &mut *s;
        if s.deletions != deletions {
            // Everything was deleted while we were asking.
            return (brief::Facts::default(), vec![]);
        }
        s.soon = f.events.iter().filter(|e| !e.all_day).cloned().collect();
        s.tasks = f
            .lists
            .iter()
            .flat_map(|(n, l)| l.tasks.iter().map(|t| (n.clone(), t.clone())))
            .collect();
        s.mail = f.lists.iter().flat_map(|(_, l)| l.mail.clone()).collect();
        // What is late already when it is first seen is news for the briefing, not an alert.
        let mut new = false;
        for (n, t) in &s.tasks {
            if t.due.late_from(self.inner.tz) <= now && !s.alerts.told.contains_key(&late_key(n, t))
            {
                s.alerts.told.insert(late_key(n, t), now.timestamp());
                new = true;
            }
        }
        if new {
            self.save_alerts(s, now);
        }
        (f, sources)
    }

    async fn ask_for_briefing(
        &self,
        c: &Saved,
        provider: Option<&Arc<dyn ModelProvider>>,
        now: DateTime<Utc>,
    ) -> Result<Vec<brief::Found>, String> {
        if let Some(part) = self.google_part(c) {
            let Some((tool, ch)) = part.ask(&c.tools) else {
                return Ok(vec![]);
            };
            let args = brief::fill(&ch.args, now, self.inner.tz);
            let r = self.use_tool(c, &tool, &args).await?;
            return part
                .read(&r, &ch, self.inner.tz)
                .map(|f| vec![f])
                .ok_or_else(|| format!("I could not read the answer from {}.", c.name));
        }
        let kept = |c: &Saved| {
            c.briefing
                .as_ref()
                .filter(|b| b.0 == hash(&c.tools))
                .map(|b| b.1.clone())
        };
        let choices = match kept(c) {
            Some(k) => k,
            None => {
                let mut found = brief::rule(&c.tools);
                let mut keep = !found.is_empty();
                if found.is_empty()
                    && let Some(p) = provider
                    && let Some(m) = brief::choose(p, &c.tools).await
                {
                    (found, keep) = (m, true);
                }
                if keep {
                    let b = (hash(&c.tools), found.clone());
                    self.change(&c.id, |c| c.briefing = c.on.then_some(b));
                }
                found
            }
        };
        let mut out = vec![];
        for ch in choices {
            let unread = || format!("I could not read the answer from {}.", c.name);
            let Some(tool) = c.tools.iter().find(|t| t.name == ch.tool) else {
                continue;
            };
            // Checked again here: a briefing must never change anything.
            if !guard::is_reading(&tool.name, tool.read_only) {
                continue;
            }
            let args = brief::fill(&ch.args, now, self.inner.tz);
            // Nobody is there to say yes.
            if guard::gives_much_away(&args) {
                continue;
            }
            let r = self.use_tool(c, tool, &args).await?;
            let found = if r.is_error {
                None
            } else {
                brief::read(&r, &ch, provider, now, self.inner.tz).await
            };
            match found {
                Some(f) => out.push(f),
                None => {
                    // Perhaps the wrong choice: look for a better one next time.
                    if r.is_error {
                        self.change(&c.id, |c| c.briefing = None);
                    }
                    return Err(unread());
                }
            }
        }
        Ok(out)
    }

    // ---- alerts -----------------------------------------------------------------------------

    /// Turn the gentle alerts on or off.
    pub fn set_alerts(&self, on: bool) {
        let mut s = self.state();
        s.alerts.on = on;
        self.save_alerts(&mut s, Utc::now());
    }

    pub fn alerts_on(&self) -> bool {
        self.state().alerts.on
    }

    fn save_alerts(&self, s: &mut State, now: DateTime<Utc>) {
        let old = now.timestamp() - 90 * 86_400;
        let live: HashSet<String> = s.tasks.iter().map(|(n, t)| late_key(n, t)).collect();
        s.alerts.told.retain(|k, at| *at > old || live.contains(k));
        if let Err(e) = self.inner.store.save(ALERTS, &s.alerts) {
            tracing::warn!("{e}");
        }
    }

    /// The next thing worth a word, or nothing. Each is given once, also over restarts. It uses
    /// what [`today`](Self::today) or [`refresh`](Self::refresh) read last; cheap enough to call
    /// every few seconds.
    pub fn next_alert(&self, now: SystemTime) -> Option<Alert> {
        let now: DateTime<Utc> = now.into();
        let tz = self.inner.tz;
        let mut s = self.state();
        let s = &mut *s;
        let mut found: Vec<(String, Alert)> = vec![];
        for e in &s.soon {
            let key = format!("soon {} {} {}", e.uid, e.title, e.start.timestamp());
            if now < e.start && e.start - now <= SOON && !s.alerts.told.contains_key(&key) {
                let m = ((e.start - now).num_seconds() + 59) / 60;
                found.push((
                    key,
                    Alert {
                        kind: AlertKind::Soon,
                        text: format!(
                            "{} starts in {m} minute{}, at {}.",
                            guard::clean(&e.title, 60),
                            if m == 1 { "" } else { "s" },
                            brief::clock(e.start, tz)
                        ),
                    },
                ));
            }
        }
        for (n, t) in &s.tasks {
            let key = late_key(n, t);
            if t.due.late_from(tz) <= now && !s.alerts.told.contains_key(&key) {
                let due = match t.due {
                    brief::Due::At(at) => format!("at {}", brief::clock(at, tz)),
                    brief::Due::Date(d) => format!("on {}", d.format("%B %-d")),
                };
                found.push((
                    key,
                    Alert {
                        kind: AlertKind::Late,
                        text: format!(
                            "{} in {n} was due {due}, and I have not seen it finished.",
                            guard::clean(&t.title, 60)
                        ),
                    },
                ));
            }
        }
        for m in s.mail.iter().filter(|m| m.important) {
            if !s.alerts.told.contains_key(&m.key) {
                found.push((
                    m.key.clone(),
                    Alert {
                        kind: AlertKind::Mail,
                        text: format!("You have an important email from {}.", m.said()),
                    },
                ));
            }
        }
        if found.is_empty() {
            return None;
        }
        // Turned off: count them as said, so that nothing piles up for later.
        let take = if s.alerts.on { 1 } else { found.len() };
        for (k, _) in &found[..take] {
            s.alerts.told.insert(k.clone(), now.timestamp());
        }
        self.save_alerts(s, now);
        s.alerts.on.then(|| found.swap_remove(0).1)
    }

    /// The tools for `Agent::with_extra_tools`: every connected service, the calendars, memory.
    pub fn tools(&self) -> Arc<dyn ExtraTools> {
        Arc::new(self.clone())
    }
}

fn add_suggestions(c: &mut Connections) {
    for (i, s) in SUGGESTIONS.iter().enumerate() {
        if !c.hidden.iter().any(|h| h == s.0) && !c.list.iter().any(|x| x.url == s.2) {
            c.list.insert(i.min(c.list.len()), suggestion(i));
        }
    }
}

fn late_key(source: &str, t: &brief::Task) -> String {
    format!("late {source} {} {:?}", t.title, t.due)
}

fn sign_in_again(name: &str) -> String {
    format!("The sign-in to {name} has ended. Please press Connect for it in the settings.")
}

/// A failure as a sentence. Words from the server are left out here: they are not ours.
fn explain(name: &str, f: &Fail) -> String {
    match f {
        Fail::SignIn(_) => {
            format!("{name} did not accept the sign-in. Please press Connect again.")
        }
        Fail::MoreRights(_) => format!("{name} needs more permission than you gave it."),
        Fail::Session => format!("{name} ended the connection. Please try again."),
        Fail::Timeout => format!("{name} did not answer in time."),
        Fail::Server(code, _) => format!("{name} could not do this (error {code})."),
        Fail::Other(s) => format!("{name}: {s}."),
    }
}

/// Marks a connection as busy for as long as it lives, also when the wait is dropped.
struct Busy<'a>(&'a Connect, String);
impl<'a> Busy<'a> {
    fn new(c: &'a Connect, id: &str) -> Self {
        c.state().busy.insert(id.into());
        Self(c, id.into())
    }
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.state().busy.remove(&self.1);
    }
}
