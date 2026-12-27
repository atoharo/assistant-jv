//! Gmail and Google Calendar, through Google's own MCP servers.
//!
//! Google does not let an app introduce itself. The person makes a free key for their own account
//! ("personal use", see [`SETUP`]) and gives it to this app, which keeps it on this computer. Only
//! reading is asked for: nothing can be sent, changed or deleted with this sign-in.
//! <https://developers.google.com/workspace/guides/configure-mcp-servers>

use crate::brief::{self, Choice, Found, Mail};
use crate::guard;
use crate::mcp::{Reply, ToolDef};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const GMAIL: &str = "https://gmailmcp.googleapis.com/mcp/v1";
pub const CALENDAR: &str = "https://calendarmcp.googleapis.com/mcp/v1";
/// Google's page that makes the key, set to a desktop app.
pub const SETUP: &str = "https://console.cloud.google.com/auth/overview/personal?apis=ws,wsmcp&clientType=desktop&isAgent=true";
/// One sign-in for both, and only for reading.
pub const SCOPES: &str = "https://www.googleapis.com/auth/gmail.readonly \
https://www.googleapis.com/auth/calendar.calendarlist.readonly \
https://www.googleapis.com/auth/calendar.events.readonly";

/// Where everything is; the tests put their own server here.
#[derive(Clone)]
pub struct Places {
    pub gmail: String,
    pub calendar: String,
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub revoke: String,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            gmail: GMAIL.into(),
            calendar: CALENDAR.into(),
            issuer: "https://accounts.google.com".into(),
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Gmail,
    Calendar,
}

impl Places {
    pub fn part(&self, url: &str) -> Option<Part> {
        if url == self.gmail {
            Some(Part::Gmail)
        } else if url == self.calendar {
            Some(Part::Calendar)
        } else {
            None
        }
    }
}

impl Part {
    /// On Google's page each permission has its own box, so one can be missing.
    pub fn allowed(self, scope: Option<&str>) -> bool {
        let want = match self {
            Part::Gmail => "/auth/gmail.",
            Part::Calendar => "/auth/calendar.events",
        };
        scope.is_none_or(|s| s.contains(want))
    }

    /// How it is asked for the briefing.
    fn choice(self) -> Choice {
        match self {
            // No advertising. A day more than today, so that a Monday morning is not empty-handed.
            Part::Gmail => Choice {
                tool: "search_threads".into(),
                args: json!({
                    "query": "in:inbox is:unread newer_than:2d -category:promotions -category:social -category:forums",
                    "pageSize": 20,
                    "view": "THREAD_VIEW_SUMMARY"
                }),
                noun: "email".into(),
                mine: true,
            },
            Part::Calendar => Choice {
                tool: "list_events".into(),
                args: json!({
                    "startTime": "{local_start_of_today}",
                    "endTime": "{local_end_of_tomorrow}",
                    "timeZone": "{time_zone}",
                    "orderBy": "startTime",
                    "pageSize": 100
                }),
                noun: "event".into(),
                mine: true,
            },
        }
    }

    pub fn ask(self, tools: &[ToolDef]) -> Option<(ToolDef, Choice)> {
        let c = self.choice();
        tools
            .iter()
            .find(|t| t.name == c.tool)
            .map(|t| (t.clone(), c))
    }

    /// Read the answer. An empty answer means that there is nothing.
    pub fn read(self, r: &Reply, c: &Choice, tz: Tz) -> Option<Found> {
        if r.is_error {
            return None;
        }
        let parsed;
        let v = match &r.data {
            Some(d) => d,
            None => {
                parsed = serde_json::from_str::<Value>(r.text.trim()).ok()?;
                &parsed
            }
        };
        if !v.is_object() {
            return None;
        }
        let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        let more = v["nextPageToken"].as_str().is_some_and(|t| !t.is_empty());
        match self {
            Part::Gmail => {
                let threads = list("threads");
                Some(Found {
                    noun: c.noun.clone(),
                    mine: true,
                    partial: more,
                    mail: threads.iter().filter_map(mail).collect(),
                    ..Default::default()
                })
            }
            Part::Calendar => {
                let events: Vec<Value> = list("events")
                    .into_iter()
                    .filter(|e| !declined(e))
                    .collect();
                let mut f = brief::read_json(&Value::Array(events), c, tz)?;
                f.partial = more;
                Some(f)
            }
        }
    }
}

fn declined(e: &Value) -> bool {
    e["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|a| a["self"] == json!(true) && a["responseStatus"] == "declined")
}

fn mail(thread: &Value) -> Option<Mail> {
    let m = thread["messages"].as_array()?.last()?;
    let sender = m["sender"].as_str().unwrap_or("");
    let shown = m["addressDisplayNames"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| {
            a["emailAddress"]
                .as_str()
                .is_some_and(|e| e.eq_ignore_ascii_case(sender))
        })
        .and_then(|a| a["displayName"].as_str())
        .unwrap_or(sender);
    // "Ana Cruz <ana@example.com>" is "Ana Cruz".
    let shown = shown
        .split('<')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"');
    let from = guard::clean(if shown.is_empty() { sender } else { shown }, 40);
    let subject = guard::clean(m["subject"].as_str().unwrap_or(""), 80);
    let id = thread["id"].as_str().or(m["id"].as_str()).unwrap_or("");
    Some(Mail {
        key: format!("mail {id} {}", m["id"].as_str().unwrap_or("")),
        from: if from.is_empty() {
            "somebody".into()
        } else {
            from
        },
        subject,
        important: m["labelIds"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|l| l == "IMPORTANT"),
    })
}

/// The key that Google gave the person for their own account.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

impl Key {
    pub fn new(id: &str, secret: &str) -> Result<Self> {
        let plain =
            |s: &str| !s.is_empty() && s.len() < 300 && s.bytes().all(|b| b.is_ascii_graphic());
        let (id, secret) = (id.trim(), secret.trim());
        if !plain(id) || !id.ends_with(".apps.googleusercontent.com") {
            bail!("That is not a Google client ID. It ends with .apps.googleusercontent.com");
        }
        if !plain(secret) || secret == id {
            bail!("The client secret is missing. Copy it from the same page as the client ID.");
        }
        Ok(Self {
            id: id.into(),
            secret: secret.into(),
        })
    }
}

/// With a sign-in for reading, only the reading tools are of use.
pub fn reading_only(tools: Vec<ToolDef>) -> Vec<ToolDef> {
    tools
        .into_iter()
        .filter(|t| guard::is_reading(&t.name, t.read_only))
        .collect()
}

/// `2026-12-27T00:00:00`: the person's own time, as Google's calendar wants it.
pub fn local(t: DateTime<Utc>, tz: Tz) -> String {
    t.with_timezone(&tz).format("%Y-%m-%dT%H:%M:%S").to_string()
}
