//! Instant commands: a tiny grammar for requests that need no model ("scroll down", "next tab",
//! "press ctrl+t", "type hello", "open firefox", "again").
//!
//! [`parse_instant`] returns the actions to run, or `None` when the request should go to the
//! model. It is conservative on purpose: anything that reads like a task ("type a summary of this
//! page and send it") is left to the model. The actions it returns go through the normal
//! [`crate::executor::Executor`], so the safety policy, rate cap and pacing apply unchanged.

use crate::action::{Action, MouseButton, WindowOp};
use crate::geometry::Point;
use std::time::{Duration, Instant};

/// How long "again" / "a little more" remember the last repeatable command.
pub const REPEAT_WINDOW: Duration = Duration::from_secs(15);

/// Wheel notches for a plain "scroll down".
const SCROLL_DEFAULT: i32 = 5;
const SCROLL_LITTLE: i32 = 2;
const SCROLL_LOT: i32 = 15;
const SCROLL_MAX: i32 = 50;
/// Longest unquoted text accepted after `type`, in words.
const TYPE_MAX_WORDS: usize = 6;

/// What "again" can repeat: the last instant scroll or key press.
#[derive(Debug, Default)]
pub struct InstantMemory {
    last: Option<(Action, Instant)>,
}

impl InstantMemory {
    pub fn new() -> Self {
        Self::default()
    }

    fn remember(&mut self, a: &Action, now: Instant) {
        if matches!(a, Action::Scroll { .. } | Action::Key { .. }) {
            self.last = Some((a.clone(), now));
        }
    }

    fn recall(&self, now: Instant) -> Option<&Action> {
        self.last
            .as_ref()
            .filter(|(_, t)| now.saturating_duration_since(*t) <= REPEAT_WINDOW)
            .map(|(a, _)| a)
    }
}

/// One word of the request: the original spelling and a lower-case form without punctuation.
struct Word {
    orig: String,
    low: String,
}

fn words(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|w| Word {
            orig: w.to_string(),
            low: w
                .to_lowercase()
                .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':'))
                .replace('-', " "),
        })
        .filter(|w| !w.low.is_empty())
        .collect()
}

fn number(w: &str) -> Option<i32> {
    if let Ok(n) = w.parse::<i32>() {
        return Some(n);
    }
    [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ]
    .iter()
    .position(|n| *n == w)
    .map(|i| i as i32)
}

fn key(keys: &str) -> Vec<Action> {
    vec![Action::Key { keys: keys.into() }]
}

fn is_modifier(w: &str) -> bool {
    matches!(
        w,
        "ctrl"
            | "control"
            | "alt"
            | "option"
            | "shift"
            | "super"
            | "cmd"
            | "command"
            | "win"
            | "windows"
    )
}

/// Spoken key names and chords → the names the executor understands.
fn key_word(w: &str) -> String {
    match w {
        "enter" | "return" => "Return".into(),
        "escape" | "esc" => "Escape".into(),
        "space" | "spacebar" => "space".into(),
        "page up" | "pageup" => "Page_Up".into(),
        "page down" | "pagedown" => "Page_Down".into(),
        "delete" | "del" => "Delete".into(),
        "backspace" => "BackSpace".into(),
        "tab" => "Tab".into(),
        "plus" => "plus".into(),
        "control" | "ctl" => "ctrl".into(),
        "option" => "alt".into(),
        "cmd" | "command" | "win" | "windows" => "super".into(),
        other => other.replace(' ', "_"),
    }
}

/// `press ctrl+t`, `press control t`, `press enter`, `press page down`.
fn parse_press(rest: &[Word]) -> Option<Vec<Action>> {
    let toks: Vec<&str> = rest
        .iter()
        .map(|w| w.low.as_str())
        .filter(|w| *w != "plus" || rest.len() == 1)
        .collect();
    if toks.is_empty() || toks.len() > 5 {
        return None;
    }
    // One token may already be a chord ("ctrl+t").
    if toks.len() == 1 {
        let chord = toks[0];
        if chord.chars().any(|c| c.is_whitespace()) {
            return None;
        }
        let parts: Vec<String> = chord.split('+').map(key_word).collect();
        return Some(key(&parts.join("+")));
    }
    // "page down" / "page up" are two words but one key.
    if toks.len() == 2 && toks[0] == "page" && matches!(toks[1], "up" | "down") {
        return Some(key(&key_word(&format!("page {}", toks[1]))));
    }
    let (mods, last) = toks.split_at(toks.len() - 1);
    if !mods.iter().all(|m| is_modifier(m)) {
        return None;
    }
    let mut parts: Vec<String> = mods.iter().map(|m| key_word(m)).collect();
    parts.push(key_word(last[0]));
    Some(key(&parts.join("+")))
}

fn looks_like_domain(s: &str) -> bool {
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let ok_label = |l: &&str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let tld = labels[labels.len() - 1];
    labels.iter().all(ok_label) && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
}

/// `open example.com`, `open https://…`, `open firefox`, `open the calculator app`.
fn parse_open(rest: &[Word], os: Os) -> Option<Vec<Action>> {
    if rest.is_empty() {
        return None;
    }
    // Spoken addresses: "example dot com".
    if rest.len() == 3 && rest[1].low == "dot" {
        let host = format!("{}.{}", rest[0].low, rest[2].low);
        return looks_like_domain(&host).then(|| {
            vec![Action::OpenUrl {
                url: format!("https://{host}"),
            }]
        });
    }
    if rest.len() == 1 {
        let w = rest[0].orig.trim_end_matches(['.', ',', '!', '?']);
        let lower = w.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(vec![Action::OpenUrl { url: w.to_string() }]);
        }
        if looks_like_domain(w) {
            return Some(vec![Action::OpenUrl {
                url: format!("https://{w}"),
            }]);
        }
    }
    let mut name: Vec<&str> = rest.iter().map(|w| w.low.as_str()).collect();
    if name.first() == Some(&"the") {
        name.remove(0);
    }
    if matches!(name.last(), Some(&"app" | &"application" | &"program")) {
        name.pop();
    }
    if name.is_empty()
        || name.len() > 3
        || name
            .iter()
            .any(|w| NOT_AN_APP.contains(w) || JOINERS.contains(w))
    {
        return None;
    }
    let name = name.join(" ");
    if let Some(url) = website(&name) {
        return Some(vec![Action::OpenUrl { url: url.into() }]);
    }
    let name = if os == Os::Mac {
        mac_app(&name).to_string()
    } else {
        name
    };
    let valid = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '+' | '-'));
    valid.then_some(vec![Action::Launch { name }])
}

/// `type hello`, `type "see you at 5, ok"`.
fn parse_type(rest: &[Word]) -> Option<Vec<Action>> {
    if rest.is_empty() {
        return None;
    }
    let joined = rest
        .iter()
        .map(|w| w.orig.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let quotes = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')];
    for (open, close) in quotes {
        if let Some(inner) = joined
            .strip_prefix(open)
            .and_then(|s| s.trim_end_matches(['.', ',', '!', '?']).strip_suffix(close))
        {
            return (!inner.is_empty()).then(|| {
                vec![Action::Type {
                    text: inner.to_string(),
                }]
            });
        }
    }
    // Unquoted: only short, plain text. Anything that reads like a task goes to the model.
    if rest.len() > TYPE_MAX_WORDS {
        return None;
    }
    let low = format!(
        " {} ",
        rest.iter()
            .map(|w| w.low.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    const TASKY: &[&str] = &[
        " and ",
        " then ",
        " into ",
        " in the ",
        " on the ",
        " to the ",
        " about ",
        " summary ",
        " for me ",
        " that says ",
        " a ",
        " an ",
        " my ",
        " ang ",
        " yung ",
        " ko ",
        " natin ",
        " niya ",
        " siya ",
        " sa ",
        " tapos ",
    ];
    if TASKY.iter().any(|t| low.contains(t)) {
        return None;
    }
    let text = joined.trim_end_matches(['.', '!', '?', ',']);
    (!text.is_empty()).then(|| {
        vec![Action::Type {
            text: text.to_string(),
        }]
    })
}

fn parse_scroll(rest: &[Word], pointer: Point) -> Option<Action> {
    let dir = rest.first()?.low.as_str();
    let tail: Vec<&str> = rest[1..].iter().map(|w| w.low.as_str()).collect();
    let amount = match tail.as_slice() {
        [] => SCROLL_DEFAULT,
        ["a", "bit"]
        | ["a", "little"]
        | ["bit"]
        | ["little"]
        | ["slightly"]
        | ["a", "little", "bit"] => SCROLL_LITTLE,
        ["a", "lot"] | ["a", "lot", "more"] | ["way"] | ["much"] => SCROLL_LOT,
        [n] | [n, "times" | "notches" | "clicks" | "lines"] => number(n)?.clamp(1, SCROLL_MAX),
        _ => return None,
    };
    let (dx, dy) = match dir {
        "down" => (0, amount),
        "up" => (0, -amount),
        "right" => (amount, 0),
        "left" => (-amount, 0),
        _ => return None,
    };
    Some(Action::Scroll {
        x: pointer.x,
        y: pointer.y,
        dx,
        dy,
    })
}

/// Fixed phrases (the whole request) that map to one key chord.
fn phrase_key(p: &str) -> Option<&'static str> {
    Some(match p {
        "next tab" | "switch tab" | "next tab over" => "ctrl+Tab",
        "previous tab" | "last tab" | "previous tab over" | "prior tab" => "ctrl+shift+Tab",
        "new tab" | "open a new tab" | "open new tab" => "ctrl+t",
        "close tab" | "close the tab" | "close this tab" => "ctrl+w",
        "go back" | "back" | "navigate back" => "alt+Left",
        "go forward" | "forward" | "navigate forward" => "alt+Right",
        "refresh" | "reload" | "refresh the page" | "reload the page" | "refresh page"
        | "reload page" => "F5",
        "zoom in" => "ctrl+=",
        "zoom out" => "ctrl+minus",
        "reset zoom" | "actual size" => "ctrl+0",
        "select all" => "ctrl+a",
        "copy" | "copy that" => "ctrl+c",
        "paste" | "paste that" => "ctrl+v",
        "cut" | "cut that" => "ctrl+x",
        "undo" | "undo that" => "ctrl+z",
        "redo" | "redo that" => "ctrl+shift+z",
        "scroll to the top" | "scroll to top" | "go to the top" | "top of the page" => "Home",
        "scroll to the bottom" | "scroll to bottom" | "go to the bottom" | "bottom of the page" => {
            "End"
        }
        "page down" => "Page_Down",
        "page up" => "Page_Up",
        _ => return None,
    })
}

/// A count after "volume up": nothing = `plain`, "a bit" = 1, "a lot" = 5, "3" / "three times".
fn amount(rest: &[&str], plain: usize) -> Option<usize> {
    match rest {
        [] => Some(plain),
        ["a", "bit" | "little"] | ["bit" | "little"] | ["slightly"] => Some(1),
        ["a", "lot"] | ["a", "lot", "more"] | ["lot"] | ["much"] | ["way"] => Some(5),
        [n] | [n, "times" | "time"] => number(n).map(|n| n.clamp(1, 20) as usize),
        _ => None,
    }
}

/// One press of a media key, `n` times.
fn media(keysym: &str, n: usize) -> Vec<Action> {
    (0..n)
        .map(|_| Action::Key {
            keys: keysym.into(),
        })
        .collect()
}

fn ordinal(w: &str) -> Option<i32> {
    ["first", "second", "third", "fourth", "fifth", "sixth"]
        .iter()
        .position(|o| *o == w)
        .map(|i| i as i32 + 1)
}

/// Words that mean this is not "switch to a window by name" even though it starts that way.
const NOT_A_WINDOW: &[&str] = &[
    "next",
    "previous",
    "prior",
    "last",
    "tab",
    "tabs",
    "page",
    "top",
    "bottom",
    "workspace",
    "workspaces",
    "desktop",
    "monitor",
    "screen",
    "left",
    "right",
    "back",
    "forward",
    "it",
    "that",
    "this",
    "there",
    "here",
    "the",
    "a",
    "an",
    "my",
    "up",
    "down",
    "sleep",
    "off",
];

/// Desktop, window and media commands that need no model: workspaces, windows, volume, tracks.
/// Everything here is reversible; closing a window is the one that asks first (in the executor).
fn parse_desktop(ws: &[Word], phrase: &str) -> Option<Vec<Action>> {
    let workspace = |to: &str| Some(vec![Action::Workspace { to: to.into() }]);
    let window = |op: WindowOp| Some(vec![Action::Window { op, title: None }]);
    // Whole-phrase commands.
    match phrase {
        "next workspace"
        | "switch workspace"
        | "switch workspaces"
        | "change workspace"
        | "next desktop"
        | "switch desktop"
        | "change desktop"
        | "workspace right"
        | "desktop right"
        | "next virtual desktop"
        | "go to the next workspace"
        | "go to next workspace"
        | "move to the next workspace"
        | "switch to the next workspace"
        | "switch to next workspace"
        | "go to the next desktop" => return workspace("next"),
        "previous workspace"
        | "prior workspace"
        | "previous desktop"
        | "workspace left"
        | "desktop left"
        | "previous virtual desktop"
        | "go to the previous workspace"
        | "go to previous workspace"
        | "move to the previous workspace"
        | "switch to the previous workspace"
        | "switch to previous workspace"
        | "go to the previous desktop" => return workspace("previous"),
        "show desktop"
        | "show the desktop"
        | "show my desktop"
        | "minimize all"
        | "minimize all windows"
        | "minimize everything"
        | "minimise all"
        | "minimise everything" => return window(WindowOp::ShowDesktop),
        "minimize"
        | "minimize window"
        | "minimize this window"
        | "minimize the window"
        | "minimize the current window"
        | "minimise"
        | "minimise window"
        | "minimise this window"
        | "minimise the window" => return window(WindowOp::Minimize),
        "maximize"
        | "maximize window"
        | "maximize this window"
        | "maximize the window"
        | "maximize the current window"
        | "maximise"
        | "maximise window"
        | "maximise this window"
        | "maximise the window" => return window(WindowOp::Maximize),
        "restore window"
        | "restore the window"
        | "restore this window"
        | "unmaximize"
        | "unmaximize window"
        | "unmaximize the window"
        | "unmaximise"
        | "unmaximise window" => return window(WindowOp::Restore),
        "fullscreen"
        | "full screen"
        | "go fullscreen"
        | "go full screen"
        | "make it fullscreen"
        | "make it full screen"
        | "enter fullscreen"
        | "enter full screen"
        | "make this fullscreen"
        | "make this window fullscreen" => return window(WindowOp::Fullscreen),
        "exit fullscreen" | "exit full screen" | "leave fullscreen" | "leave full screen"
        | "stop fullscreen" | "stop full screen" | "un fullscreen" | "unfullscreen" => {
            return window(WindowOp::ExitFullscreen);
        }
        "close window"
        | "close the window"
        | "close this window"
        | "close the current window"
        | "close current window" => return window(WindowOp::Close),
        "next window" | "switch window" | "switch windows" | "change window" | "alt tab" => {
            return Some(key("alt+Tab"));
        }
        "previous window" | "prior window" => return Some(key("alt+shift+Tab")),
        "reopen tab"
        | "reopen the tab"
        | "reopen closed tab"
        | "reopen the closed tab"
        | "restore tab"
        | "restore the tab"
        | "undo close tab" => return Some(key("ctrl+shift+t")),
        // Media
        "mute" | "unmute" | "mute sound" | "mute the sound" | "mute volume" | "mute the volume"
        | "toggle mute" | "sound off" | "sound on" => return Some(key("XF86AudioMute")),
        "play music" | "pause music" | "play the music" | "pause the music" | "resume music"
        | "resume the music" | "play pause" | "play or pause" | "play song" | "pause song"
        | "pause the song" | "play the song" | "pause the video" | "play the video"
        | "resume the video" | "pause video" | "play video" => return Some(key("XF86AudioPlay")),
        "next song" | "next track" | "skip song" | "skip track" | "skip this song"
        | "skip this track" | "play next song" | "play the next song" | "next music" => {
            return Some(key("XF86AudioNext"));
        }
        "previous song"
        | "previous track"
        | "last song"
        | "last track"
        | "play previous song"
        | "play the previous song"
        | "prior song"
        | "prior track" => return Some(key("XF86AudioPrev")),
        _ => {}
    }
    let toks: Vec<&str> = ws.iter().map(|w| w.low.as_str()).collect();
    // Volume: "volume up", "turn it down a bit", "louder 3 times".
    for (head, sym) in [
        (&["volume", "up"][..], "XF86AudioRaiseVolume"),
        (&["volume", "higher"][..], "XF86AudioRaiseVolume"),
        (&["increase", "volume"][..], "XF86AudioRaiseVolume"),
        (&["increase", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["raise", "volume"][..], "XF86AudioRaiseVolume"),
        (&["raise", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["turn", "it", "up"][..], "XF86AudioRaiseVolume"),
        (&["turn", "the", "volume", "up"][..], "XF86AudioRaiseVolume"),
        (&["turn", "up", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["louder"][..], "XF86AudioRaiseVolume"),
        (&["volume", "down"][..], "XF86AudioLowerVolume"),
        (&["volume", "lower"][..], "XF86AudioLowerVolume"),
        (&["decrease", "volume"][..], "XF86AudioLowerVolume"),
        (&["decrease", "the", "volume"][..], "XF86AudioLowerVolume"),
        (&["lower", "volume"][..], "XF86AudioLowerVolume"),
        (&["lower", "the", "volume"][..], "XF86AudioLowerVolume"),
        (&["turn", "it", "down"][..], "XF86AudioLowerVolume"),
        (
            &["turn", "the", "volume", "down"][..],
            "XF86AudioLowerVolume",
        ),
        (
            &["turn", "down", "the", "volume"][..],
            "XF86AudioLowerVolume",
        ),
        (&["quieter"][..], "XF86AudioLowerVolume"),
        (&["softer"][..], "XF86AudioLowerVolume"),
    ] {
        if toks.starts_with(head) {
            return amount(&toks[head.len()..], 2).map(|n| media(sym, n));
        }
    }
    // "workspace 2", "go to desktop three", "switch to the second workspace".
    let mut t = &toks[..];
    while matches!(
        t.first(),
        Some(&("go" | "switch" | "move" | "change" | "to" | "the" | "show"))
    ) {
        t = &t[1..];
    }
    match t {
        [kind @ ("workspace" | "desktop"), n] => {
            let _ = kind;
            if let Some(n) = number(n).filter(|n| (1..=9).contains(n)) {
                return workspace(&n.to_string());
            }
        }
        [o, "workspace" | "desktop"] => {
            if let Some(n) = ordinal(o) {
                return workspace(&n.to_string());
            }
        }
        _ => {}
    }
    // "switch to firefox", "focus the terminal", "bring up files".
    let two_word_lead = [
        ["switch", "to"],
        ["go", "to"],
        ["focus", "on"],
        ["bring", "up"],
    ]
    .iter()
    .any(|lead| toks.starts_with(lead));
    let rest: Option<&[&str]> = if two_word_lead {
        Some(&toks[2..])
    } else if toks.first() == Some(&"focus") {
        Some(&toks[1..])
    } else {
        None
    };
    if let Some(rest) = rest {
        let mut name: Vec<&str> = rest.to_vec();
        if name.first() == Some(&"the") {
            name.remove(0);
        }
        if matches!(
            name.last(),
            Some(&("window" | "app" | "application" | "program"))
        ) {
            name.pop();
        }
        let plain = !name.is_empty()
            && name.len() <= 3
            && name.iter().all(|w| {
                w.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
            })
            && !name
                .iter()
                .any(|w| NOT_A_WINDOW.contains(w) || number(w).is_some());
        if plain {
            return Some(vec![Action::Window {
                op: WindowOp::Focus,
                title: Some(name.join(" ")),
            }]);
        }
    }
    None
}

fn click(button: MouseButton, count: u32, p: Point) -> Vec<Action> {
    vec![Action::Click {
        x: p.x,
        y: p.y,
        button,
        count,
    }]
}

/// Half of a scroll, but never zero in a direction that was non-zero.
fn half(n: i32) -> i32 {
    if n == 0 {
        0
    } else {
        n.signum() * (n.abs() / 2).max(1)
    }
}

// ---- Tagalog and Taglish -----------------------------------------------------------------------
//
// "I-scroll mo nga pababa", "buksan mo yung Canva", "pakisara ang tab" are the same few commands
// with Tagalog glue around them. They are rewritten to the plain English form ("scroll down",
// "open canva", "close the tab") and go through the one grammar below. A sentence with anything
// left over does not match there and goes to the model.

/// Particles that follow a verb and carry no meaning here.
const GLUE: &[&str] = &[
    "mo", "ka", "niyo", "nyo", "ninyo", "nga", "po", "ho", "naman", "na", "muna", "please", "pls",
    "lang", "pa", "ako", "akong", "tayo", "natin",
];
/// "the".
const ARTICLES: &[&str] = &[
    "ang", "yung", "iyong", "ung", "yong", "ng", "nung", "si", "the",
];
/// Politeness and "now" at the end.
const TAIL: &[&str] = &[
    "po", "ho", "nga", "naman", "please", "pls", "na", "muna", "ha", "ngayon", "agad", "now", "pa",
    "lang", "dito", "diyan", "mo",
];
/// Two requests in one sentence, or a condition: never instant.
const JOINERS: &[&str] = &[
    "tapos",
    "saka",
    "at",
    "pagkatapos",
    "then",
    "and",
    "bago",
    "kung",
    "kapag",
    "pag",
    "kasi",
    "para",
    "habang",
    "pero",
    "but",
    "if",
    "when",
    "until",
    "hanggang",
    "before",
    "after",
    "because",
    "unless",
    "except",
];

/// Tagalog and Taglish verbs, in the plain form their prefixes are stripped to.
fn verb(w: &str) -> Option<&'static str> {
    Some(match w {
        "open" | "buksan" | "bukas" | "bukasan" | "bukasin" | "bukan" => "open",
        "close" | "isara" | "sara" | "sarhan" | "saran" => "close",
        "scroll" | "iscroll" => "scroll",
        "type" | "itype" => "type",
        "press" | "pindutin" | "pindot" | "ipress" | "pindutan" => "press",
        "search" | "isearch" | "hanapin" | "hanap" | "maghanap" => "search",
        "google" | "igoogle" => "google",
        "minimize" | "minimise" | "iminimize" => "minimize",
        "maximize" | "maximise" | "imaximize" => "maximize",
        "copy" | "icopy" | "kopyahin" | "kopya" => "copy",
        "paste" | "ipaste" | "idikit" => "paste",
        "undo" | "iundo" => "undo",
        "redo" | "iredo" => "redo",
        "cut" | "icut" => "cut",
        "refresh" | "irefresh" => "refresh",
        "reload" | "ireload" => "reload",
        "mute" | "imute" => "mute",
        "unmute" | "iunmute" => "unmute",
        "zoom" | "izoom" => "zoom",
        "switch" | "lipat" | "lumipat" | "iswitch" => "switch",
        "balik" | "bumalik" | "back" => "back",
        "screenshot" | "iscreenshot" => "screenshot",
        "enter" | "ienter" => "enter",
        "lakasan" | "lakas" | "taasan" => "louder",
        "hinaan" | "hina" | "babaan" => "quieter",
        "next" => "next",
        "select" | "iselect" | "piliin" => "select",
        _ => return None,
    })
}

fn word(s: &str) -> Word {
    Word {
        orig: s.into(),
        low: s.to_lowercase(),
    }
}

/// Rewrite a Tagalog or Taglish command into the plain English words the grammar reads. English
/// comes back unchanged. `None` when the sentence is Tagalog but not one of the simple commands.
fn to_plain(ws: Vec<Word>) -> Option<Vec<Word>> {
    let lows: Vec<&str> = ws.iter().map(|w| w.low.as_str()).collect();
    let phrase = lows.join(" ");
    // Whole phrases that are not "verb + object".
    let fixed = match phrase
        .trim_end_matches(" po")
        .trim_end_matches(" nga")
        .trim_end_matches(" please")
    {
        "bagong tab"
        | "mag open ka ng bagong tab"
        | "magbukas ka ng bagong tab"
        | "buksan mo ang bagong tab"
        | "open mo bagong tab"
        | "open ka ng bagong tab"
        | "open ka ng new tab"
        | "mag open ka ng new tab"
        | "mag new tab ka"
        | "new tab mo"
        | "new tab ka"
        | "magbukas ng bagong tab"
        | "mag open ng bagong tab"
        | "mag open ng new tab"
        | "open mo new tab" => "new tab",
        "susunod na tab"
        | "sunod na tab"
        | "kasunod na tab"
        | "lipat sa susunod na tab"
        | "lipat ka sa susunod na tab"
        | "lumipat ka sa susunod na tab"
        | "sa susunod na tab"
        | "next tab mo"
        | "i next tab mo"
        | "lipat sa next tab"
        | "lipat ka sa next tab"
        | "switch mo sa next tab"
        | "punta ka sa next tab" => "next tab",
        "nakaraang tab"
        | "naunang tab"
        | "dating tab"
        | "lipat sa nakaraang tab"
        | "lipat ka sa nakaraang tab"
        | "bumalik ka sa nakaraang tab"
        | "balik sa nakaraang tab"
        | "balik ka sa previous tab"
        | "lipat ka sa previous tab"
        | "lipat sa previous tab"
        | "previous tab mo" => "previous tab",
        "balik" | "bumalik" | "bumalik ka" | "balik ka" | "back mo" | "back ka" | "i back mo"
        | "mag back ka" | "go back ka" | "bumalik ka na" | "balik tayo" => "go back",
        "pababa" | "scroll pababa" | "baba pa" | "ibaba mo pa" => "scroll down",
        "pataas" | "scroll pataas" | "taas pa" | "itaas mo pa" => "scroll up",
        "ulitin mo" | "ulit" | "isa pa" | "ulitin mo pa" => "again",
        "dagdagan mo pa" | "konti pa" | "kaunti pa" => "a little more",
        "enter mo" | "i enter mo" | "mag enter ka" | "pindutin mo ang enter" => "press enter",
        "mag screenshot ka"
        | "mag screenshot"
        | "kumuha ka ng screenshot"
        | "kuha ka ng screenshot"
        | "kumuha ng screenshot"
        | "screenshot mo"
        | "i screenshot mo"
        | "take ka ng screenshot"
        | "screenshot mo yan"
        | "i screenshot mo yan" => "take a screenshot",
        "patayin mo ang sound" | "patayin mo ang tunog" | "i off mo ang sound" => "mute",
        "ipakita mo ang desktop" | "pakita mo ang desktop" | "show mo ang desktop" => {
            "show desktop"
        }
        "i pause mo ang music"
        | "pause mo ang music"
        | "i pause mo yung music"
        | "pause mo yung music"
        | "i pause mo ang kanta"
        | "ihinto mo ang kanta"
        | "itigil mo ang kanta"
        | "itigil mo ang music"
        | "ihinto mo ang music" => "pause the music",
        "i play mo ang music"
        | "play mo ang music"
        | "i play mo yung music"
        | "play mo yung music" => "play the music",
        "next song mo" | "susunod na kanta" | "next song nga" => "next song",
        "nakaraang kanta" => "previous song",
        "sa pinakababa"
        | "scroll mo hanggang dulo"
        | "i scroll mo hanggang dulo"
        | "i scroll mo sa pinakababa"
        | "scroll mo sa pinakababa"
        | "punta ka sa pinakababa" => "scroll to the bottom",
        "sa pinakataas"
        | "i scroll mo sa pinakataas"
        | "scroll mo sa pinakataas"
        | "punta ka sa pinakataas" => "scroll to the top",
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed.split(' ').map(word).collect());
    }

    // The verb, with its prefix: "i-type", "i type", "paki-open", "pakibukas", "mag-search".
    let first = lows.first()?.to_string();
    let mut parts: Vec<&str> = first.split(' ').collect(); // words() turned "i-type" into "i type"
    let mut used = 1;
    let mut marked = false; // a Tagalog form was used, so glue may follow
    if parts.len() == 1 && matches!(parts[0], "paki" | "i" | "e" | "mag" | "pa") && lows.len() > 1 {
        parts.push(lows[1]);
        used = 2;
    }
    let mut stem = *parts.last()?;
    if parts.len() > 1 {
        if !parts[..parts.len() - 1]
            .iter()
            .all(|p| matches!(*p, "paki" | "i" | "e" | "ii" | "mag" | "pa" | "pakii"))
        {
            return Some(ws);
        }
        marked = true;
    } else if let Some(s) = stem.strip_prefix("paki").filter(|s| {
        verb(s).is_some()
            || s.strip_prefix('i').is_some_and(|s| verb(s).is_some())
            || s.strip_suffix("an").is_some_and(|s| verb(s).is_some())
    }) {
        stem = s;
        marked = true;
    }
    let stem_verb = verb(stem)
        .or_else(|| stem.strip_prefix('i').and_then(verb))
        .or_else(|| stem.strip_suffix("an").and_then(verb));
    let Some(v) = stem_verb else {
        return (!marked).then_some(ws);
    };
    let english = stem == v || matches!(stem, "minimise" | "maximise");
    let mut i = used;
    let glue_from = i;
    while i < lows.len() && GLUE.contains(&lows[i]) {
        i += 1;
    }
    if i > glue_from {
        marked = true;
    }
    if english
        && !marked
        && !lows[i..].iter().any(|w| {
            ARTICLES[..8].contains(w)
                || matches!(
                    *w,
                    "pababa" | "pataas" | "paibaba" | "paitaas" | "sa" | "nga" | "po" | "naman"
                )
        })
    {
        return Some(ws); // plain English
    }
    // Text to type is taken as it was said.
    if v == "type" {
        let mut out = vec![word("type")];
        out.extend(ws.into_iter().skip(i));
        return Some(out);
    }
    let mut end = lows.len();
    while end > i && TAIL.contains(&lows[end - 1]) {
        end -= 1;
    }
    let mut rest: Vec<Word> = ws.into_iter().take(end).skip(i).collect();
    if rest
        .first()
        .is_some_and(|w| ARTICLES.contains(&w.low.as_str()))
    {
        rest.remove(0);
    }
    let r: Vec<&str> = rest.iter().map(|w| w.low.as_str()).collect();
    let this = matches!(
        r.as_slice(),
        [] | ["to" | "ito" | "yan" | "iyan" | "itong" | "yun" | "iyon"]
            | ["window"]
            | ["window", "na", "to" | "ito"]
            | ["itong", "window"]
            | ["this"]
            | ["this" | "current", "window"]
    );
    let say = |s: &str| Some(s.split(' ').map(word).collect::<Vec<_>>());
    match v {
        "open" | "press" => {
            let mut out = vec![word(v)];
            out.extend(rest);
            Some(out)
        }
        "close" => match r.as_slice() {
            ["tab"] | ["tab", "na", "to" | "ito"] | ["itong", "tab"] | ["this", "tab"] => {
                say("close tab")
            }
            ["window"]
            | ["window", "na", "to" | "ito"]
            | ["itong", "window"]
            | ["this", "window"] => say("close window"),
            _ => None, // "close Chrome", "close it": the model finds out what is meant
        },
        "scroll" => {
            let (dir, tail) = match r.split_first() {
                Some((&("pababa" | "paibaba" | "down" | "baba" | "ibaba"), t)) => ("down", t),
                Some((&("pataas" | "paitaas" | "up" | "taas" | "itaas"), t)) => ("up", t),
                Some((&("pakanan" | "right" | "kanan"), t)) => ("right", t),
                Some((&("pakaliwa" | "left" | "kaliwa"), t)) => ("left", t),
                _ => return None,
            };
            let amount = match tail {
                [] => "",
                ["ng" | "nang", "konti" | "kaunti"]
                | ["konti" | "kaunti"]
                | ["ng", "very", "slight"]
                | ["a", "bit"]
                | ["a", "little"]
                | ["slightly"] => "a bit",
                ["ng" | "nang", "marami" | "malaki"] | ["a", "lot"] | ["ng", "todo"] => "a lot",
                [n] => n,
                _ => return None,
            };
            say(format!("scroll {dir} {amount}").trim())
        }
        "search" | "google" => {
            // Only a search of the web; "hanapin mo ang file" is a task.
            let web = |w: &str| {
                matches!(
                    w,
                    "google" | "web" | "internet" | "online" | "chrome" | "browser"
                )
            };
            let mut q = rest;
            let lead = {
                let l: Vec<&str> = q.iter().map(|w| w.low.as_str()).collect();
                match l.as_slice() {
                    ["sa", w, ..] if web(w) => 2,
                    ["sa", "the", w, ..] if web(w) => 3,
                    _ => 0,
                }
            };
            let mut ok = v == "google" || lead > 0;
            q.drain(..lead);
            if q.first()
                .is_some_and(|w| ARTICLES.contains(&w.low.as_str()))
            {
                q.remove(0);
            }
            let n = q.len();
            if n >= 3 && q[n - 2].low == "sa" && web(&q[n - 1].low) {
                q.truncate(n - 2);
                ok = true;
            }
            if !ok || q.is_empty() {
                return None;
            }
            let mut out: Vec<Word> = "search the web for".split(' ').map(word).collect();
            out.extend(q);
            Some(out)
        }
        "minimize" | "maximize" if this => say(v),
        "copy" | "paste" | "cut" | "undo" | "redo" if this => say(v),
        "select" if matches!(r.as_slice(), ["lahat"] | ["all"]) => say("select all"),
        "refresh" | "reload"
            if this
                || matches!(
                    r.as_slice(),
                    ["page"] | ["page", "na", "to" | "ito"] | ["itong", "page"] | ["this", "page"]
                ) =>
        {
            say("refresh")
        }
        "mute" | "unmute"
            if matches!(
                r.as_slice(),
                [] | ["sound" | "volume" | "tunog" | "computer"]
            ) =>
        {
            say(v)
        }
        "zoom" => match r.as_slice() {
            ["in"] => say("zoom in"),
            ["out"] => say("zoom out"),
            _ => None,
        },
        "switch" => match r.as_slice() {
            ["sa", x @ ..] | ["to", x @ ..] if !x.is_empty() => {
                let x: Vec<&str> = x
                    .iter()
                    .copied()
                    .skip(usize::from(ARTICLES.contains(&x[0])))
                    .collect();
                say(&format!("switch to {}", x.join(" ")))
            }
            _ => None,
        },
        "louder" | "quieter" => {
            let mut t = r.as_slice();
            let named = matches!(
                t.first(),
                Some(&("volume" | "sound" | "tunog" | "music" | "kanta" | "boses"))
            );
            if named {
                t = &t[1..];
            } else if !t.is_empty() && !matches!(t[0], "ng" | "nang" | "konti" | "kaunti") {
                return None; // "lakasan mo ang loob mo" is encouragement, not a volume key
            }
            match t {
                [] => say(v),
                ["ng" | "nang", "konti" | "kaunti"] | ["konti" | "kaunti"] => {
                    say(&format!("{v} a bit"))
                }
                _ => None,
            }
        }
        "screenshot" if r.is_empty() => say("take a screenshot"),
        "enter" if r.is_empty() => say("press enter"),
        "back" if r.is_empty() => say("go back"),
        _ => None,
    }
}

// ---- searching the web ---------------------------------------------------------------------------

fn percent(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// "search the web for cheap flights", "google cheap flights", "search cheap flights on Google".
/// Only when the web is named: "search for the invoice" may mean this computer.
fn parse_search(ws: &[Word]) -> Option<Vec<Action>> {
    let low: Vec<&str> = ws.iter().map(|w| w.low.as_str()).collect();
    let after = |lead: &[&str]| low.starts_with(lead).then_some(lead.len());
    let lead = [
        &["search", "the", "web", "for"][..],
        &["search", "the", "internet", "for"],
        &["search", "the", "net", "for"],
        &["search", "google", "for"],
        &["search", "on", "google", "for"],
        &["search", "online", "for"],
        &["search", "the", "web", "about"],
        &["look", "up", "online"],
        &["do", "a", "web", "search", "for"],
        &["do", "a", "google", "search", "for"],
    ]
    .iter()
    .find_map(|l| after(l));
    let mut end = ws.len();
    let start = if let Some(n) = lead {
        n
    } else if low.first() == Some(&"google") && low.len() >= 2 {
        // "google chrome" and "Google is down" are not searches.
        const NOT_QUERY: &[&str] = &[
            "chrome",
            "docs",
            "doc",
            "drive",
            "sheets",
            "sheet",
            "slides",
            "maps",
            "map",
            "calendar",
            "meet",
            "photos",
            "translate",
            "home",
            "play",
            "it",
            "is",
            "has",
            "was",
            "said",
            "says",
            "ads",
            "account",
            "forms",
            "keep",
            "voice",
            "assistant",
            "that",
            "this",
            "sa",
            "ang",
            "mo",
            "yan",
            "ito",
        ];
        if NOT_QUERY.contains(&low[1]) {
            return None;
        }
        1
    } else if matches!(low.first(), Some(&"search")) && low.len() >= 4 {
        let n = low.len();
        end = match &low[n - 3..] {
            ["on" | "in", "the", "web" | "internet"] => n - 3,
            [_, "on" | "in", "google"] => n - 2,
            _ => return None,
        };
        1 + usize::from(low[1] == "for")
    } else {
        return None;
    };
    if start >= end || end - start > 12 {
        return None;
    }
    let q = &low[start..end];
    // "this", "him", "... for me", "... and send it": needs someone who understands.
    const NEEDS_MODEL: &[&str] = &[
        "this",
        "that",
        "it",
        "these",
        "those",
        "him",
        "her",
        "them",
        "here",
        "my",
        "me",
        "ito",
        "yan",
        "iyan",
        "ko",
        "akin",
        "natin",
        "compare",
        "summarize",
        "summarise",
        "send",
        "email",
        "book",
        "buy",
        "tell",
    ];
    if q.iter().any(|w| {
        JOINERS.contains(w) && !matches!(*w, "at" | "after" | "before" | "para")
            || NEEDS_MODEL.contains(w)
    }) {
        return None;
    }
    let text = ws[start..end]
        .iter()
        .map(|w| w.orig.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let text = text.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | '"' | '“' | '”')
    });
    (!text.is_empty()).then(|| {
        vec![Action::OpenUrl {
            url: format!("https://www.google.com/search?q={}", percent(text)),
        }]
    })
}

/// Well-known places on the web that are not installed programs, by the name people say.
fn website(name: &str) -> Option<&'static str> {
    Some(match name {
        "youtube" | "you tube" => "https://www.youtube.com",
        "gmail" | "g mail" => "https://mail.google.com",
        "facebook" | "fb" => "https://www.facebook.com",
        "instagram" | "ig" => "https://www.instagram.com",
        "tiktok" | "tik tok" => "https://www.tiktok.com",
        "linkedin" | "linked in" => "https://www.linkedin.com",
        "google" => "https://www.google.com",
        "google docs" => "https://docs.google.com/document",
        "google sheets" => "https://docs.google.com/spreadsheets",
        "google slides" => "https://docs.google.com/presentation",
        "google drive" => "https://drive.google.com",
        "google calendar" => "https://calendar.google.com",
        "google maps" => "https://www.google.com/maps",
        "google meet" => "https://meet.google.com",
        "github" => "https://github.com",
        "wikipedia" => "https://www.wikipedia.org",
        _ => return None,
    })
}

/// Words that make "open ..." something other than an application name.
const NOT_AN_APP: &[&str] = &[
    "my",
    "it",
    "this",
    "that",
    "these",
    "those",
    "them",
    "him",
    "her",
    "file",
    "files",
    "folder",
    "link",
    "email",
    "message",
    "first",
    "second",
    "third",
    "last",
    "latest",
    "next",
    "previous",
    "new",
    "page",
    "tab",
    "document",
    "attachment",
    "door",
    "window",
    "one",
    "for",
    "in",
    "on",
    "with",
    "from",
    "to",
    "about",
    "ko",
    "natin",
    "namin",
    "niya",
    "ito",
    "itong",
    "yan",
    "iyan",
    "yun",
    "sa",
    "ng",
    "na",
    "may",
    "mga",
    "unang",
    "huling",
    "pinto",
    "ilaw",
    "bintana",
    "up",
    "ba",
    "ang",
    "yung",
];

// ---- macOS -----------------------------------------------------------------------------------------

/// The same shortcut on a Mac, where the Command key does what Ctrl does elsewhere. Only for
/// phrases ("copy", "new tab"): someone who says "press control C" gets exactly that.
fn mac_chord(keys: &str) -> &str {
    match keys {
        "ctrl+t" => "super+t",
        "ctrl+w" => "super+w",
        "ctrl+shift+t" => "super+shift+t",
        "ctrl+=" => "super+=",
        "ctrl+minus" => "super+minus",
        "ctrl+0" => "super+0",
        "ctrl+a" => "super+a",
        "ctrl+c" => "super+c",
        "ctrl+v" => "super+v",
        "ctrl+x" => "super+x",
        "ctrl+z" => "super+z",
        "ctrl+shift+z" => "super+shift+z",
        "alt+Left" => "super+[",
        "alt+Right" => "super+]",
        "F5" => "super+r",
        "alt+Tab" => "super+Tab",
        "alt+shift+Tab" => "super+shift+Tab",
        "Home" => "super+Up",
        "End" => "super+Down",
        "super+shift+s" | "Print" | "super+Print" => "super+shift+3",
        k => k,
    }
}

/// `open -a` on a Mac wants the application's real name.
fn mac_app(name: &str) -> &str {
    match name {
        "chrome" | "google chrome" => "Google Chrome",
        "edge" => "Microsoft Edge",
        "word" => "Microsoft Word",
        "excel" => "Microsoft Excel",
        "powerpoint" => "Microsoft PowerPoint",
        "outlook" => "Microsoft Outlook",
        "teams" => "Microsoft Teams",
        "vs code" | "vscode" | "visual studio code" => "Visual Studio Code",
        "settings" | "system settings" => "System Settings",
        "zoom" => "zoom.us",
        "photoshop" => "Adobe Photoshop",
        n => n,
    }
}

/// Which system the actions are for. Shortcuts and application names differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Mac,
    Windows,
    Other,
}

impl Os {
    fn here() -> Self {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(target_os = "windows") {
            Os::Windows
        } else {
            Os::Other
        }
    }
}

/// Parse a request into model-free actions, or `None` if it needs the model.
///
/// English, Tagalog and Taglish. `pointer` is where the mouse is now (scrolls and clicks happen
/// there). `now` is passed in so the 15-second "again" window is testable.
pub fn parse_instant(
    text: &str,
    pointer: Point,
    mem: &mut InstantMemory,
    now: Instant,
) -> Option<Vec<Action>> {
    parse_for(Os::here(), text, pointer, mem, now)
}

fn parse_for(
    os: Os,
    text: &str,
    pointer: Point,
    mem: &mut InstantMemory,
    now: Instant,
) -> Option<Vec<Action>> {
    let mut ws = words(text);
    // Politeness and the assistant's name.
    while matches!(
        ws.first().map(|w| w.low.as_str()),
        Some("please" | "veilrig" | "hey" | "ok" | "okay")
    ) {
        ws.remove(0);
    }
    while matches!(
        ws.last().map(|w| w.low.as_str()),
        Some("please" | "veilrig" | "po" | "nga")
    ) {
        ws.pop();
    }
    let ws = to_plain(ws)?;
    let first = ws.first()?.low.clone();
    let phrase = ws
        .iter()
        .map(|w| w.low.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    // "press ctrl c" is typed as said; everything else uses this system's own shortcut.
    let mut as_said = false;
    let mut literal = |a: Option<Vec<Action>>| {
        as_said = a.is_some();
        a
    };
    let out = match first.as_str() {
        "press" | "hit" => literal(parse_press(&ws[1..])),
        "type" => parse_type(&ws[1..]),
        "open" => phrase_key(&phrase)
            .map(key)
            .or_else(|| parse_open(&ws[1..], os)),
        "scroll" if phrase_key(&phrase).is_none() => {
            parse_scroll(&ws[1..], pointer).map(|a| vec![a])
        }
        _ => None,
    }
    .or_else(|| phrase_key(&phrase).map(key))
    .or_else(|| parse_desktop(&ws, &phrase))
    .or_else(|| parse_search(&ws))
    .or_else(|| match phrase.as_str() {
        "take a screenshot" | "take screenshot" | "screenshot" | "save a screenshot" => {
            Some(key(if os == Os::Windows {
                "super+Print"
            } else {
                "Print"
            }))
        }
        "click" | "left click" => Some(click(MouseButton::Left, 1, pointer)),
        "double click" | "double click here" => Some(click(MouseButton::Left, 2, pointer)),
        "triple click" => Some(click(MouseButton::Left, 3, pointer)),
        "right click" => Some(click(MouseButton::Right, 1, pointer)),
        "middle click" => Some(click(MouseButton::Middle, 1, pointer)),
        "again" | "do it again" | "once more" | "repeat" | "repeat that" => {
            mem.recall(now).cloned().map(|a| vec![a])
        }
        "a little more" | "a bit more" | "little more" | "bit more" | "more"
        | "a little further" => match mem.recall(now)? {
            Action::Scroll { x, y, dx, dy } => Some(vec![Action::Scroll {
                x: *x,
                y: *y,
                dx: half(*dx),
                dy: half(*dy),
            }]),
            _ => None,
        },
        _ => None,
    })?;
    let repeated = matches!(
        phrase.as_str(),
        "again" | "do it again" | "once more" | "repeat" | "repeat that"
    );
    let out: Vec<Action> = if os == Os::Mac && !as_said && !repeated {
        out.into_iter()
            .map(|a| match a {
                Action::Key { keys } => Action::Key {
                    keys: mac_chord(&keys).into(),
                },
                a => a,
            })
            .collect()
    } else {
        out
    };
    for a in &out {
        mem.remember(a, now);
    }
    Some(out)
}

/// Is this the question "what is my plan / schedule / to-do for today?" and nothing else (English,
/// Tagalog, Taglish)? The app answers it itself with the daily briefing. Strict: a task that only
/// mentions the plan ("email the plan for today to Sam") is not the question.
pub fn asks_for_today(text: &str) -> bool {
    let t = crate::audio::normalize(text);
    // Apostrophes are gone: "what's" is "what s", "today's" is "today s".
    let mut w: Vec<&str> = t.split(' ').filter(|w| !w.is_empty()).collect();
    if w.is_empty() || w.len() > 14 {
        return false;
    }
    const FILLER: &[&str] = &[
        "pong",
        "daily",
        "po",
        "ho",
        "nga",
        "ba",
        "naman",
        "please",
        "hey",
        "okay",
        "ok",
        "so",
        "s",
        "the",
        "a",
        "ang",
        "yung",
        "mga",
        "na",
        "again",
        "good",
        "morning",
        "magandang",
        "umaga",
        "uy",
        "oy",
        "hi",
        "hello",
        "muna",
        "daw",
        "lang",
    ];
    w.retain(|x| !FILLER.contains(x));
    const ASK: &[&str] = &[
        "what", "whats", "ano", "anong", "anu", "tell", "me", "give", "show", "read", "is", "are",
        "do", "have", "i", "we", "can", "you", "could", "sabihin", "mo", "sa", "akin", "pwede",
        "puwede", "may", "meron", "mayroon", "tayo", "tayong", "ako", "akong", "how", "does",
        "look", "like", "kumusta", "basahin", "ibigay", "pakisabi", "pakibasa",
    ];
    const PLAN: &[&str] = &[
        "plan",
        "plans",
        "plano",
        "planong",
        "agenda",
        "schedule",
        "sched",
        "iskedyul",
        "briefing",
        "brief",
        "tasks",
        "task",
        "todo",
        "todos",
        "to",
        "gagawin",
        "gawain",
        "trabaho",
        "calendar",
        "lined",
        "up",
        "priorities",
        "day",
        "dapat",
        "gawin",
        "kailangan",
        "kailangang",
    ];
    const WHEN: &[&str] = &["today", "ngayon", "ngayong", "araw", "day", "todays"];
    const GLUE: &[&str] = &[
        "for", "on", "my", "our", "ko", "kong", "natin", "nating", "namin", "naming", "of", "this",
        "ito", "list", "in", "at", "sa", "ng", "nang", "about",
    ];
    let any = |l: &[&str]| w.iter().any(|x| l.contains(x));
    // "Any updates?", "what's new", "catch me up".
    const NEWS: &[&str] = &[
        "any", "updates", "new", "latest", "there", "all", "need", "ano", "bago",
    ];
    if w.iter()
        .all(|x| ASK.contains(x) || WHEN.contains(x) || GLUE.contains(x) || NEWS.contains(x))
        && (w.contains(&"updates")
            || ["what new", "whats new", "ano bago", "anong bago"].contains(&w.join(" ").as_str()))
        || ["catch me up", "fill me in"].contains(&w.join(" ").as_str())
    {
        return true;
    }
    let known = w
        .iter()
        .all(|x| ASK.contains(x) || PLAN.contains(x) || WHEN.contains(x) || GLUE.contains(x));
    if !known {
        return false;
    }
    // "to" and "up" are only part of the plan words when they stand in "to do" / "lined up".
    let pair = |a: &str, b: &str| w.windows(2).any(|p| p == [a, b]);
    if (w.contains(&"to") && !pair("to", "do")) || (w.contains(&"up") && !pair("lined", "up")) {
        return false;
    }
    let strong = any(&[
        "plan",
        "plans",
        "plano",
        "planong",
        "agenda",
        "schedule",
        "sched",
        "iskedyul",
        "briefing",
        "brief",
        "tasks",
        "task",
        "todo",
        "todos",
        "gagawin",
        "gawain",
        "calendar",
        "priorities",
    ]) || pair("to", "do")
        || pair("lined", "up")
        || (any(&["dapat", "kailangan", "kailangang"]) && any(&["gawin"]));
    let day = any(&["today", "ngayon", "ngayong", "todays"]);
    let asks = any(&[
        "what", "whats", "ano", "anong", "anu", "tell", "give", "show", "read", "sabihin",
        "basahin", "ibigay", "pakisabi", "pakibasa", "may", "meron", "mayroon", "how", "kumusta",
    ]);
    let briefing = any(&["briefing", "brief", "agenda"]);
    let short = w.len() <= 5 && w.first() != Some(&"do");
    // "How does my day look", "what does my day look like".
    let my_day = asks
        && any(&["day", "araw"])
        && any(&["my", "our", "ko", "natin"])
        && any(&["look", "how", "kumusta"])
        && !any(&["have", "show"]);
    (strong && day && (asks || short))
        || (briefing && (asks || short) && !any(&["do"]))
        || (day && asks && any(&["have"]) && any(&["i", "we"]) && any(&["what", "whats"]))
        || my_day
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Option<Vec<Action>> {
        parse_for(
            Os::Other,
            text,
            Point::new(100, 200),
            &mut InstantMemory::new(),
            Instant::now(),
        )
    }

    fn one(text: &str) -> Action {
        let v = p(text).unwrap_or_else(|| panic!("'{text}' should be instant"));
        assert_eq!(v.len(), 1, "{text}");
        v.into_iter().next().unwrap()
    }

    fn scroll(dx: i32, dy: i32) -> Action {
        Action::Scroll {
            x: 100,
            y: 200,
            dx,
            dy,
        }
    }

    fn keys(k: &str) -> Action {
        Action::Key { keys: k.into() }
    }

    fn ws(to: &str) -> Action {
        Action::Workspace { to: to.into() }
    }

    fn win(op: WindowOp) -> Action {
        Action::Window { op, title: None }
    }

    fn focus(t: &str) -> Action {
        Action::Window {
            op: WindowOp::Focus,
            title: Some(t.into()),
        }
    }

    #[test]
    fn workspaces() {
        // The phrase that used to go to the model and get stuck.
        assert_eq!(one("switch workspace"), ws("next"));
        assert_eq!(one("Switch workspace."), ws("next"));
        assert_eq!(one("please switch workspace please"), ws("next"));
        assert_eq!(one("next workspace"), ws("next"));
        assert_eq!(one("change desktop"), ws("next"));
        assert_eq!(one("go to the next workspace"), ws("next"));
        assert_eq!(one("previous workspace"), ws("previous"));
        assert_eq!(one("workspace left"), ws("previous"));
        assert_eq!(one("workspace 2"), ws("2"));
        assert_eq!(one("go to desktop three"), ws("3"));
        assert_eq!(one("switch to workspace 4"), ws("4"));
        assert_eq!(one("switch to the second workspace"), ws("2"));
        assert_eq!(one("first desktop"), ws("1"));
        // Not ours.
        assert!(p("workspace 0").is_none());
        assert!(p("workspace 12").is_none());
        assert!(p("switch workspace and open firefox").is_none());
        assert!(p("move this window to workspace 2").is_none());
    }

    #[test]
    fn windows() {
        assert_eq!(one("show desktop"), win(WindowOp::ShowDesktop));
        assert_eq!(one("show the desktop"), win(WindowOp::ShowDesktop));
        assert_eq!(one("minimize"), win(WindowOp::Minimize));
        assert_eq!(one("minimise this window"), win(WindowOp::Minimize));
        assert_eq!(one("maximize the window"), win(WindowOp::Maximize));
        assert_eq!(one("restore window"), win(WindowOp::Restore));
        assert_eq!(one("fullscreen"), win(WindowOp::Fullscreen));
        assert_eq!(one("make it full screen"), win(WindowOp::Fullscreen));
        assert_eq!(one("exit fullscreen"), win(WindowOp::ExitFullscreen));
        assert_eq!(one("close this window"), win(WindowOp::Close));
        assert_eq!(one("next window"), keys("alt+Tab"));
        assert_eq!(one("previous window"), keys("alt+shift+Tab"));
        assert_eq!(one("reopen closed tab"), keys("ctrl+shift+t"));
        // Closing a *tab* is still the old shortcut, not the window.
        assert_eq!(one("close tab"), keys("ctrl+w"));
        assert!(p("close all my windows and open a new one").is_none());
        assert!(p("minimize the browser and open the calculator").is_none());
    }

    #[test]
    fn switching_to_a_window_by_name() {
        assert_eq!(one("switch to firefox"), focus("firefox"));
        assert_eq!(one("Go to the terminal"), focus("terminal"));
        assert_eq!(one("focus files window"), focus("files"));
        assert_eq!(one("bring up the file manager"), focus("file manager"));
        assert_eq!(
            one("focus on visual studio code"),
            focus("visual studio code")
        );
        // These are other commands or tasks, not a window name.
        assert!(p("switch to the next tab").is_none());
        assert!(p("go to the top").is_some()); // the existing Home shortcut, not a window
        assert_eq!(one("go to the top"), keys("Home"));
        assert!(p("go to the next page").is_none());
        assert!(p("switch to").is_none());
        assert!(p("focus").is_none());
        assert!(p("go to 3").is_none());
        assert!(p("go to the settings page of my account and change the password").is_none());
    }

    #[test]
    fn volume_and_media() {
        let up = || Action::Key {
            keys: "XF86AudioRaiseVolume".into(),
        };
        let down = || Action::Key {
            keys: "XF86AudioLowerVolume".into(),
        };
        assert_eq!(p("volume up").unwrap(), vec![up(), up()]);
        assert_eq!(p("louder").unwrap(), vec![up(), up()]);
        assert_eq!(p("turn the volume down").unwrap(), vec![down(), down()]);
        assert_eq!(p("volume up a bit").unwrap(), vec![up()]);
        assert_eq!(p("volume up a lot").unwrap(), vec![up(); 5]);
        assert_eq!(p("quieter 3 times").unwrap(), vec![down(); 3]);
        assert_eq!(p("volume down 99").unwrap().len(), 20, "capped");
        assert_eq!(one("mute"), keys("XF86AudioMute"));
        assert_eq!(one("unmute"), keys("XF86AudioMute"));
        assert_eq!(one("play music"), keys("XF86AudioPlay"));
        assert_eq!(one("pause the music"), keys("XF86AudioPlay"));
        assert_eq!(one("next song"), keys("XF86AudioNext"));
        assert_eq!(one("skip this track"), keys("XF86AudioNext"));
        assert_eq!(one("previous song"), keys("XF86AudioPrev"));
        // Not ours.
        assert!(p("volume up until it is loud enough for the neighbours").is_none());
        assert!(p("play the new album by the band I told you about").is_none());
    }

    #[test]
    fn scrolling() {
        assert_eq!(one("scroll down"), scroll(0, 5));
        assert_eq!(one("Scroll up."), scroll(0, -5));
        assert_eq!(one("scroll down a bit"), scroll(0, 2));
        assert_eq!(one("scroll down a little"), scroll(0, 2));
        assert_eq!(one("scroll down a lot"), scroll(0, 15));
        assert_eq!(one("scroll down 3"), scroll(0, 3));
        assert_eq!(one("scroll up three"), scroll(0, -3));
        assert_eq!(one("scroll left 2 times"), scroll(-2, 0));
        assert_eq!(one("scroll right"), scroll(5, 0));
        assert_eq!(one("scroll down 9999"), scroll(0, 50));
        assert_eq!(one("please scroll down"), scroll(0, 5));
        assert_eq!(one("hey veilrig, scroll down please"), scroll(0, 5));
        assert_eq!(one("scroll to the top"), keys("Home"));
        assert_eq!(one("scroll to the bottom"), keys("End"));
        // Not ours: let the model handle it.
        assert!(p("scroll down until you see the pricing table").is_none());
        assert!(p("scroll sideways").is_none());
    }

    #[test]
    fn phrases_and_chords() {
        assert_eq!(one("next tab"), keys("ctrl+Tab"));
        assert_eq!(one("previous tab"), keys("ctrl+shift+Tab"));
        assert_eq!(one("zoom in"), keys("ctrl+="));
        assert_eq!(one("zoom out"), keys("ctrl+minus"));
        assert_eq!(one("go back"), keys("alt+Left"));
        assert_eq!(one("reload"), keys("F5"));
        assert_eq!(one("press ctrl+t"), keys("ctrl+t"));
        assert_eq!(one("press Ctrl+Shift+T"), keys("ctrl+shift+t"));
        assert_eq!(one("press control t"), keys("ctrl+t"));
        assert_eq!(one("press enter"), keys("Return"));
        assert_eq!(one("press escape"), keys("Escape"));
        assert_eq!(one("press page down"), keys("Page_Down"));
        assert_eq!(one("hit return"), keys("Return"));
        assert!(p("press the big green button").is_none());
        assert!(p("press").is_none());
    }

    #[test]
    fn clicks_happen_at_the_pointer() {
        let c = |button, count| Action::Click {
            x: 100,
            y: 200,
            button,
            count,
        };
        assert_eq!(one("click"), c(MouseButton::Left, 1));
        assert_eq!(one("double click"), c(MouseButton::Left, 2));
        assert_eq!(one("double-click"), c(MouseButton::Left, 2));
        assert_eq!(one("right click"), c(MouseButton::Right, 1));
        // "click the save button" is a task.
        assert!(p("click the save button").is_none());
    }

    #[test]
    fn typing() {
        assert_eq!(
            one("type hello"),
            Action::Type {
                text: "hello".into()
            }
        );
        assert_eq!(
            one("type Hello World"),
            Action::Type {
                text: "Hello World".into()
            }
        );
        assert_eq!(
            one("type \"see you at 5, ok\""),
            Action::Type {
                text: "see you at 5, ok".into()
            }
        );
        assert_eq!(
            one("type “a summary of this and send it”"),
            Action::Type {
                text: "a summary of this and send it".into()
            }
        );
        // Task-shaped or long unquoted text is the model's job.
        assert!(p("type a summary of this page and send it").is_none());
        assert!(p("type my address into the form").is_none());
        assert!(p("type one two three four five six seven").is_none());
        assert!(p("type").is_none());
    }

    #[test]
    fn opening_things() {
        assert_eq!(
            one("open example.com"),
            Action::OpenUrl {
                url: "https://example.com".into()
            }
        );
        assert_eq!(
            one("open github.com/trending"),
            Action::OpenUrl {
                url: "https://github.com/trending".into()
            }
        );
        assert_eq!(
            one("open http://localhost:8080"),
            Action::OpenUrl {
                url: "http://localhost:8080".into()
            }
        );
        assert_eq!(
            one("open example dot com"),
            Action::OpenUrl {
                url: "https://example.com".into()
            }
        );
        assert_eq!(
            one("open firefox"),
            Action::Launch {
                name: "firefox".into()
            }
        );
        assert_eq!(
            one("Open the calculator app."),
            Action::Launch {
                name: "calculator".into()
            }
        );
        assert_eq!(
            one("open visual studio code"),
            Action::Launch {
                name: "visual studio code".into()
            }
        );
        // Too long / odd names go to the model; so do file names that are not domains.
        assert!(p("open the file called report from last quarter").is_none());
        assert!(p("open; rm -rf /").is_none());
        assert!(p("open").is_none());
    }

    #[test]
    fn again_and_a_little_more_repeat_a_recent_scroll() {
        let t0 = Instant::now();
        let mut mem = InstantMemory::new();
        let ptr = Point::new(10, 20);
        assert!(
            parse_instant("again", ptr, &mut mem, t0).is_none(),
            "nothing to repeat yet"
        );
        let first = parse_instant("scroll down 6", ptr, &mut mem, t0).unwrap();
        assert_eq!(
            first,
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 6
            }]
        );
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(
            parse_instant("again", ptr, &mut mem, t1).unwrap(),
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 6
            }]
        );
        assert_eq!(
            parse_instant("a little more", ptr, &mut mem, t1).unwrap(),
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 3
            }]
        );
        // Repeating refreshes the window; staying silent for 15 s+ does not.
        let t2 = t1 + Duration::from_secs(20);
        assert!(parse_instant("again", ptr, &mut mem, t2).is_none());
        assert!(parse_instant("a bit more", ptr, &mut mem, t2).is_none());
    }

    #[test]
    fn again_repeats_a_key_but_never_a_click_or_text() {
        let t = Instant::now();
        let mut mem = InstantMemory::new();
        let ptr = Point::new(0, 0);
        parse_instant("press down", ptr, &mut mem, t).unwrap();
        assert_eq!(
            parse_instant("again", ptr, &mut mem, t).unwrap(),
            vec![keys("down")]
        );
        assert!(parse_instant("a little more", ptr, &mut mem, t).is_none());
        let mut mem = InstantMemory::new();
        parse_instant("click", ptr, &mut mem, t).unwrap();
        assert!(parse_instant("again", ptr, &mut mem, t).is_none());
        parse_instant("type hi", ptr, &mut mem, t).unwrap();
        assert!(parse_instant("again", ptr, &mut mem, t).is_none());
    }

    #[test]
    fn half_never_rounds_a_move_to_nothing() {
        assert_eq!(half(5), 2);
        assert_eq!(half(-5), -2);
        assert_eq!(half(1), 1);
        assert_eq!(half(-1), -1);
        assert_eq!(half(0), 0);
    }

    #[test]
    fn ordinary_tasks_are_left_alone() {
        for t in [
            "open the calculator and compute 17 * 23",
            "search for flights to Lisbon",
            "what is on my screen",
            "",
            "   ",
            "stop",
            "again please do the whole report",
        ] {
            assert!(p(t).is_none(), "'{t}' must go to the model");
        }
    }

    #[test]
    fn parsing_is_fast() {
        let mut mem = InstantMemory::new();
        let t = Instant::now();
        let start = Instant::now();
        for i in 0..1000 {
            let _ = parse_instant(
                if i % 2 == 0 {
                    "scroll down a bit"
                } else {
                    "search for flights to Lisbon"
                },
                Point::new(1, 1),
                &mut mem,
                t,
            );
        }
        assert!(
            start.elapsed() < Duration::from_millis(50),
            "{:?}",
            start.elapsed()
        );
    }

    fn on(os: Os, text: &str) -> Option<Vec<Action>> {
        parse_for(
            os,
            text,
            Point::new(1, 1),
            &mut InstantMemory::new(),
            Instant::now(),
        )
    }

    /// `(said, the plain English command it must equal)`.
    fn same(cases: &[(&str, &str)]) {
        let mut bad = vec![];
        for (said, plain) in cases {
            let want = p(plain);
            assert!(want.is_some(), "{plain:?} is not a command");
            let got = p(said);
            if got != want {
                bad.push(format!("{said:?} gave {got:?}, wanted {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn tagalog_and_taglish_commands() {
        same(&[
            ("Buksan mo ang Chrome.", "open chrome"),
            ("buksan mo yung Canva", "open canva"),
            ("Open mo yung Canva.", "open canva"),
            ("open mo ang Spotify nga", "open spotify"),
            ("i-open mo ang Notes", "open notes"),
            ("I-open mo nga yung Chrome po.", "open chrome"),
            ("iopen mo ang Chrome", "open chrome"),
            ("Pakibukas ang Chrome", "open chrome"),
            ("Pakibukas nga po ng Chrome.", "open chrome"),
            ("pakibuksan ang Chrome", "open chrome"),
            ("paki-open ang Chrome", "open chrome"),
            ("paki open yung Chrome", "open chrome"),
            ("buksan mo na ang calculator", "open calculator"),
            ("Buksan mo ang YouTube", "open youtube"),
            ("open mo yung gmail", "open gmail"),
            ("I-scroll mo pababa.", "scroll down"),
            ("i scroll mo pababa", "scroll down"),
            ("scroll mo pababa", "scroll down"),
            ("Scroll mo pa pababa", "scroll down"),
            ("scroll pababa", "scroll down"),
            ("iscroll mo pataas", "scroll up"),
            ("I-scroll down mo", "scroll down"),
            ("i-scroll mo pababa ng konti", "scroll down a bit"),
            ("scroll mo pataas konti", "scroll up a bit"),
            ("paki-scroll pababa po", "scroll down"),
            ("i-scroll mo sa pinakataas", "scroll to the top"),
            ("i-scroll mo hanggang dulo", "scroll to the bottom"),
            ("i-type mo hello world", "type hello world"),
            ("I-type mo kumusta ka", "type kumusta ka"),
            ("type mo hello", "type hello"),
            (
                "i-type mo \"salamat sa tulong at ingat\"",
                "type \"salamat sa tulong at ingat\"",
            ),
            ("pindutin mo ang enter", "press enter"),
            ("i-press mo ang escape", "press escape"),
            ("i-enter mo", "press enter"),
            ("bagong tab", "new tab"),
            ("Open mo bagong tab", "new tab"),
            ("mag-open ka ng bagong tab", "new tab"),
            ("isara mo ang tab", "close tab"),
            ("i-close mo yung tab", "close tab"),
            ("pakisara ang tab", "close tab"),
            ("isara mo ang window", "close window"),
            ("susunod na tab", "next tab"),
            ("lipat ka sa susunod na tab", "next tab"),
            ("nakaraang tab", "previous tab"),
            ("bumalik ka", "go back"),
            ("i-back mo", "go back"),
            ("i-copy mo", "copy"),
            ("Kopyahin mo yan", "copy"),
            ("i-paste mo dito", "paste"),
            ("i-undo mo", "undo"),
            ("i-minimize mo", "minimize"),
            ("minimize mo ito", "minimize"),
            ("i-minimize mo ang window", "minimize"),
            ("i-maximize mo", "maximize"),
            ("lipat sa Chrome", "switch to chrome"),
            ("lumipat ka sa Notes", "switch to notes"),
            ("i-switch mo sa Spotify", "switch to spotify"),
            ("i-refresh mo ang page", "refresh"),
            ("lakasan mo", "louder"),
            ("lakasan mo ang volume", "louder"),
            ("Hinaan mo naman yung sound", "quieter"),
            ("hinaan mo ng konti", "quieter a bit"),
            ("i-mute mo", "mute"),
            ("i-zoom in mo", "zoom in"),
            ("mag-screenshot ka", "take a screenshot"),
            ("i-screenshot mo", "take a screenshot"),
            ("Kumuha ka ng screenshot", "take a screenshot"),
            ("i-google mo ang weather sa Cebu", "google weather sa Cebu"),
            (
                "i-search mo sa google ang cheap flights",
                "search the web for cheap flights",
            ),
            (
                "hanapin mo sa internet ang murang hotel",
                "search the web for murang hotel",
            ),
            (
                "mag-search ka ng cheap flights sa Google",
                "search the web for cheap flights",
            ),
            ("i-pause mo yung music", "pause the music"),
        ]);
    }

    #[test]
    fn what_is_not_a_simple_command_goes_to_the_model() {
        let mut bad = vec![];
        for t in [
            // two things in one
            "buksan mo ang Chrome tapos i-search mo ang weather",
            "open mo yung Canva at gumawa ka ng poster",
            "open Chrome and go to my email",
            "buksan mo ang Notes saka mo i-type ang listahan",
            "i-scroll mo pababa hanggang makita mo ang presyo",
            "copy that and paste it in Notes",
            // needs to know what is meant
            "buksan mo ang email ni Ana",
            "buksan mo ang huling file",
            "open my last document",
            "open it",
            "open the first link",
            "buksan mo ito",
            "buksan mo ang ilaw",
            "isara mo ang Chrome",
            "close Chrome",
            "close it",
            "isara mo ang pinto",
            "i-type mo ang pangalan ko sa form",
            "i-type mo ang address natin",
            "type my name",
            "hanapin mo ang invoice",
            "hanapin mo ang file na pinadala ni Ana",
            "search for the invoice",
            "i-search mo ang contract sa folder ko",
            "google it",
            "google this",
            "search the web for this",
            "search the web for hotels and book one",
            "google docs is slow",
            "kopyahin mo ang file sa desktop",
            "i-copy mo ang table papunta sa Excel",
            "lakasan mo ang loob mo",
            "lipat tayo ng bahay",
            "i-send mo ang email",
            "i-delete mo yan",
            "burahin mo ang file",
            "ibalik mo ang libro",
            "bukas ng umaga may meeting tayo",
            "bukas na lang",
            "bukas",
            "sara na ang tindahan",
            "back pain ko grabe",
            "next week na lang",
            "ano ang nasa screen",
            "open for business na sila",
            "open na ba ang mall",
            "press conference mamaya",
            "copy ka lang ng copy sa klase",
            "type ko siya",
            "gusto ko ng kape",
            "pindutin mo ang asul na button",
            "i-close mo lahat ng tabs",
            "mag-send ka ng message kay Ana",
            "switch to a cheaper plan",
            "i-zoom mo ang mukha niya",
        ] {
            if let Some(a) = p(t) {
                bad.push(format!("{t:?} gave {a:?}"));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn web_searches_and_websites() {
        let url = |u: &str| Some(vec![Action::OpenUrl { url: u.into() }]);
        assert_eq!(
            p("search the web for cheap flights to Cebu"),
            url("https://www.google.com/search?q=cheap+flights+to+Cebu")
        );
        assert_eq!(
            p("Search the internet for C++ & Rust jobs."),
            url("https://www.google.com/search?q=C%2B%2B+%26+Rust+jobs")
        );
        assert_eq!(
            p("google best coffee in Davao"),
            url("https://www.google.com/search?q=best+coffee+in+Davao")
        );
        assert_eq!(
            p("search for cheap flights on google"),
            url("https://www.google.com/search?q=cheap+flights")
        );
        assert_eq!(
            p("i-google mo ang niño"),
            url("https://www.google.com/search?q=ni%C3%B1o")
        );
        assert_eq!(p("open youtube"), url("https://www.youtube.com"));
        assert_eq!(
            p("open google docs"),
            url("https://docs.google.com/document")
        );
    }

    #[test]
    fn a_mac_gets_command_shortcuts_and_real_app_names() {
        let k = |t: &str| on(Os::Mac, t).unwrap_or_else(|| panic!("{t}"));
        for (t, want) in [
            ("copy", "super+c"),
            ("i-paste mo", "super+v"),
            ("new tab", "super+t"),
            ("open a new tab", "super+t"),
            ("go back", "super+["),
            ("next tab", "ctrl+Tab"),
            ("undo", "super+z"),
            ("press control c", "ctrl+c"),
            ("press command c", "super+c"),
            ("take a screenshot", "super+shift+3"),
            ("press f5", "f5"),
            ("scroll to the top", "super+Up"),
        ] {
            match &k(t)[..] {
                [Action::Key { keys }] => assert!(keys.eq_ignore_ascii_case(want), "{t}: {keys}"),
                a => panic!("{t}: {a:?}"),
            }
        }
        assert_eq!(
            k("open chrome"),
            vec![Action::Launch {
                name: "Google Chrome".into()
            }]
        );
        assert_eq!(
            on(Os::Windows, "open chrome").unwrap(),
            vec![Action::Launch {
                name: "chrome".into()
            }]
        );
        assert_eq!(on(Os::Windows, "copy").unwrap(), vec![keys("ctrl+c")]);
        assert_eq!(
            on(Os::Windows, "take a screenshot").unwrap(),
            vec![keys("super+Print")]
        );
        // "again" repeats the shortcut that was used, not a second translation of it.
        let mut mem = InstantMemory::new();
        let t = Instant::now();
        let first = parse_for(Os::Mac, "undo", Point::new(0, 0), &mut mem, t).unwrap();
        assert_eq!(
            parse_for(Os::Mac, "again", Point::new(0, 0), &mut mem, t).unwrap(),
            first
        );
    }

    #[test]
    fn the_daily_plan_question() {
        let mut bad = vec![];
        for t in [
            "what's our plan for today",
            "What's the plan for today?",
            "What is my plan today?",
            "what's on my schedule today",
            "What's on my calendar today?",
            "what do I have today",
            "What do we have today?",
            "what are my tasks for today",
            "What's my to-do list for today?",
            "what's my agenda",
            "give me my briefing",
            "daily briefing",
            "Tell me the plan for today please.",
            "what's lined up for today",
            "how does my day look",
            "What does my day look like?",
            "plan for today",
            "today's schedule",
            "ano ang plan natin today",
            "Ano ang plano natin ngayon?",
            "ano plano ngayong araw",
            "Anong schedule ko ngayon?",
            "ano ang gagawin natin ngayon",
            "ano ang mga gagawin ko today",
            "Ano ba ang agenda natin ngayon?",
            "ano pong plan for today",
            "may schedule ba ako ngayon",
            "ano ang dapat kong gawin ngayon",
            "sabihin mo sa akin ang plano ngayon",
            "Good morning, what's the plan for today?",
            "ano ang to-do natin ngayong araw",
            "any updates?",
            "What's new?",
            "give me all the updates",
            "do I have any new updates today",
            "may updates ba",
            "ano ang bago",
            "catch me up",
        ] {
            if !asks_for_today(t) {
                bad.push(format!("missed {t:?}"));
            }
        }
        for t in [
            "email the plan for today to Sam",
            "send today's schedule to the team",
            "add a task for today",
            "move my meeting today to tomorrow",
            "what's the weather today",
            "what day is it today",
            "what's the plan for tomorrow",
            "ano ang plano bukas",
            "ano ang ulam natin ngayon",
            "ano ang date ngayon",
            "cancel my schedule today",
            "delete my tasks for today",
            "plan a trip for today",
            "make a plan for today",
            "gumawa ka ng plano ngayon",
            "write the plan for today in Notes",
            "what's our data plan",
            "ano ang plan ng Globe",
            "read my email today",
            "check for updates",
            "update me on the horse",
            "install the updates",
            "open the new one",
            "is there a new one",
            "today",
            "ngayon",
            "plan",
            "schedule",
            "what's up today",
            "is Ana here today",
            "open my calendar",
            "show me my day off requests",
            "i-send mo ang plano natin ngayon kay Ana",
            "what do you have today for lunch",
            "ano ang balita ngayon",
            "",
            "print the schedule for today",
            "do my tasks today",
            "show the calendar",
            "remind me about the plan for today",
        ] {
            if asks_for_today(t) {
                bad.push(format!("wrongly took {t:?}"));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
