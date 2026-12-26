//! From words to the sound symbols the voice model knows.
//!
//! The speech engine silently drops every word its word list lacks (names, plurals, numbers), so
//! this module does the whole job itself: the word list first, then word forms and compounds
//! built from it, then letter-to-sound rules. Every word comes out as *some* sound.

use anyhow::{Context, Result};
use std::path::Path;

/// Every symbol the voice model has (its `tokens.txt`).
const SYMBOLS: &str = ";:,.!?\u{2014}\u{2026}\"()\u{201c}\u{201d} \u{303}ʣʥʦʨᵝꭧAIOQSTWYᵊabcdefhijklmnopqrstuvwxyzɑɐɒæβɔɕçɖðʤəɚɛɜɟɡɥɨɪʝɯɰŋɳɲɴøɸθœɹɾɻʁɽʂʃʈʧʊʋʌɣɤχʎʒʔˈˌːʰʲ↓→↗↘ᵻ";

/// Product names and everyday words the list lacks or says wrongly for an assistant.
const EXTRA: &[(&str, &str)] = &[
    ("airtable", "ˈɛːtˌAbᵊl"),
    ("android", "ˈandɹYd"),
    ("asana", "əsˈɑːnə"),
    ("canva", "kˈanvə"),
    ("capcut", "kˈapkʌt"),
    ("centavo", "sɛntˈɑːvQ"),
    ("chatgpt", "ʧˌat ʤˌiːpˌiːtˈiː"),
    ("claude", "klˈɔːd"),
    ("clickup", "klˈɪkʌp"),
    ("content", "kˈɒntɛnt"),
    ("etcetera", "ɛtsˈɛtəɹə"),
    ("excel", "ɛksˈɛl"),
    ("figma", "fˈɪɡmə"),
    ("github", "ɡˈɪthʌb"),
    ("gmail", "ʤˈiːmAl"),
    ("html", "ˌAʧtˌiːˌɛmˈɛl"),
    ("hubspot", "hˈʌbspɒt"),
    ("icloud", "ˈIklWd"),
    ("ios", "ˌIˌQˈɛs"),
    ("ipad", "ˈIpad"),
    ("iphone", "ˈIfQn"),
    ("jpeg", "ʤˈApɛɡ"),
    ("linkedin", "lˈɪŋktɪn"),
    ("macbook", "mˈakbʊk"),
    ("macos", "mˌakˌQˈɛs"),
    ("openai", "ˌQpᵊnˌAˈI"),
    ("peso", "pˈAsQ"),
    ("pesos", "pˈAsQz"),
    ("powerpoint", "pˈWəpYnt"),
    ("shopify", "ʃˈɒpɪfI"),
    ("spotify", "spˈɒtɪfI"),
    ("telegram", "tˈɛlɪɡɹam"),
    ("tiktok", "tˈɪktɒk"),
    ("trello", "tɹˈɛlQ"),
    ("viber", "vˈIbə"),
    ("whatsapp", "wˈɒtsap"),
    ("wifi", "wˈIfI"),
];

const LETTERS: [&str; 26] = [
    "ˈA",
    "bˈiː",
    "sˈiː",
    "dˈiː",
    "ˈiː",
    "ˈɛf",
    "ʤˈiː",
    "ˈAʧ",
    "ˈI",
    "ʤˈA",
    "kˈA",
    "ˈɛl",
    "ˈɛm",
    "ˈɛn",
    "ˈQ",
    "pˈiː",
    "kjˈuː",
    "ˈɑː",
    "ˈɛs",
    "tˈiː",
    "jˈuː",
    "vˈiː",
    "dˈʌbᵊljuː",
    "ˈɛks",
    "wˈI",
    "zˈɛd",
];

/// Said once for a stretch of writing the voice has no sounds for, so it is not lost silently.
const OTHER_SCRIPT: &str = "sˌʌmθɪŋ ɪn ənˌʌðə skɹˈɪpt";

/// The word list, kept as one text with an index of its lines (sorted by word).
pub struct Lexicon {
    text: String,
    lines: Vec<u32>,
}

impl Lexicon {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| "The voice files are damaged. Please download the voice again.")?;
        Ok(Self::new(text))
    }

    /// Lines of `word s o u n d s`.
    pub fn new(text: String) -> Self {
        let mut lines = vec![];
        let mut at = 0u32;
        for l in text.split_inclusive('\n') {
            if l.contains(' ') {
                lines.push(at);
            }
            at += l.len() as u32;
        }
        let key = |i: &u32| text[*i as usize..].split(' ').next().unwrap_or("");
        lines.sort_by(|a, b| key(a).cmp(key(b)));
        Self { text, lines }
    }

    fn line(&self, i: u32) -> (&str, &str) {
        let l = self.text[i as usize..].lines().next().unwrap_or("");
        l.split_once(' ').unwrap_or((l, ""))
    }

    /// The sounds of a word (lower case), exactly as listed.
    fn listed(&self, word: &str) -> Option<String> {
        if let Ok(i) = EXTRA.binary_search_by(|e| e.0.cmp(word)) {
            return Some(EXTRA[i].1.into());
        }
        let i = self
            .lines
            .binary_search_by(|l| self.line(*l).0.cmp(word))
            .ok()?;
        let sounds: String = self.line(self.lines[i]).1.split_whitespace().collect();
        (!sounds.is_empty()).then_some(sounds)
    }

    /// Listed, or an ordinary form of a listed word (plural, past, -ing, ...).
    fn known(&self, w: &str) -> Option<String> {
        self.listed(w).or_else(|| self.form(w))
    }

    fn form(&self, w: &str) -> Option<String> {
        let get = |s: &str| (s.len() >= 2).then(|| self.listed(s)).flatten();
        // The stem of "-ing", "-ed", "-er": as is, with its "e" back, or without a doubled letter.
        let stem = |s: &str| {
            get(s).or_else(|| get(&format!("{s}e"))).or_else(|| {
                let b = s.as_bytes();
                let n = b.len();
                (n > 3 && b[n - 1] == b[n - 2])
                    .then(|| get(&s[..n - 1]))
                    .flatten()
            })
        };
        let y = |s: &str| s.strip_suffix('i').and_then(|s| get(&format!("{s}y")));
        if let Some(s) = w.strip_suffix("'s").or_else(|| w.strip_suffix("s'")) {
            return self.known(s).map(|p| plural(&p));
        }
        let ies = w.strip_suffix("ies").and_then(|s| get(&format!("{s}y")));
        let es = || {
            let s = w.strip_suffix('s').filter(|s| !s.ends_with('s'))?;
            let hisses = |b: &&str| {
                b.ends_with(['s', 'x', 'z', 'o']) || b.ends_with("ch") || b.ends_with("sh")
            };
            get(s).or_else(|| s.strip_suffix('e').filter(hisses).and_then(get))
        };
        if let Some(p) = ies.or_else(es) {
            return Some(plural(&p));
        }
        if let Some(p) = w.strip_suffix("ed").and_then(|s| stem(s).or_else(|| y(s))) {
            return Some(past(&p));
        }
        for (end, sound) in [
            ("ing", "ɪŋ"),
            ("ings", "ɪŋz"),
            ("er", "ə"),
            ("ers", "əz"),
            ("est", "ɪst"),
            ("ly", "li"),
            ("ness", "nəs"),
            ("less", "ləs"),
            ("ful", "fᵊl"),
            ("ment", "mənt"),
            ("ments", "mənts"),
            ("able", "əbᵊl"),
        ] {
            if let Some(s) = w.strip_suffix(end) {
                let base = if sound.starts_with(['ɪ', 'ə']) {
                    stem(s)
                } else {
                    get(s)
                };
                if let Some(p) = base.or_else(|| y(s)) {
                    // A silent final r is heard again before a vowel ("tear", "tearing").
                    let r = s.ends_with('r') && sound.starts_with(['ɪ', 'ə']) && !p.ends_with('ɹ');
                    return Some(format!("{p}{}{sound}", if r { "ɹ" } else { "" }));
                }
            }
        }
        for (start, sound) in [
            ("un", "ˌʌn"),
            ("re", "ɹˌiː"),
            ("non", "nˌɒn"),
            ("pre", "pɹˌiː"),
            ("multi", "mˌʌlti"),
        ] {
            if let Some(p) = w.strip_prefix(start).filter(|s| s.len() > 3).and_then(get) {
                return Some(format!("{sound}{p}"));
            }
        }
        None
    }

    /// Two known words written as one ("standup" + "meeting").
    fn compound(&self, w: &str) -> Option<String> {
        let n = w.len();
        if !w.is_ascii() || n < 7 {
            return None;
        }
        // The most even split wins: "news|letter", not "new|sletter".
        let mut cuts: Vec<usize> = (3..=n - 3).collect();
        cuts.sort_by_key(|c| c.abs_diff(n / 2));
        cuts.into_iter().find_map(|c| {
            let (a, b) = w.split_at(c);
            let (a, b) = (self.known(a)?, self.known(b)?);
            Some(format!("{a}{}", b.replace('ˈ', "ˌ")))
        })
    }

    /// The sounds of one written word. Never empty for a word with Latin letters.
    pub fn word(&self, w: &str) -> String {
        let low = w.to_lowercase();
        let bare = low.trim_matches('\'');
        if let Some(p) = self.known(bare) {
            return p;
        }
        // CamelCase: the pieces.
        let pieces = camel(w);
        if pieces.len() > 1 {
            return join_pieces(pieces.iter().map(|p| {
                let mut c = p.chars();
                match (c.next(), c.next()) {
                    (Some(l), None) => letter(l).unwrap_or_default(),
                    _ => self.word(p),
                }
            }));
        }
        let plain = unaccent(bare);
        if let Some(p) = self.known(&plain).or_else(|| self.compound(&plain)) {
            return p;
        }
        if let Some(s) = plain.strip_suffix("'s") {
            return plural(&self.word(s));
        }
        let plain: String = plain.chars().filter(char::is_ascii_alphabetic).collect();
        if plain.is_empty() {
            return String::new();
        }
        if !plain.contains(['a', 'e', 'i', 'o', 'u', 'y']) {
            // Nothing to pronounce: spell it.
            return spell(plain.chars());
        }
        letters_to_sounds(&plain)
    }

    /// A whole sentence from [`crate::normalize`], ending in a full stop. Questions and
    /// exclamations end like statements on purpose: the voice then always comes down at the end.
    pub fn sentence(&self, s: &str) -> String {
        let mut out: Vec<String> = vec![];
        let mut said_other = false;
        let words: Vec<&str> = s.split_whitespace().collect();
        let mut i = 0;
        while i < words.len() {
            // A run of letter names is one word: "P D F" has one main stress, on the last.
            let run: Vec<&str> = words[i..]
                .iter()
                .scan(false, |stop, w| {
                    let go = !*stop && is_letter_name(w);
                    *stop |= w.ends_with([',', '.', ':', '!', '?']);
                    go.then_some(*w)
                })
                .collect();
            if !run.is_empty() {
                let last = run[run.len() - 1];
                let mut p = spell(
                    run.iter()
                        .filter_map(|w| w.chars().find(|c| c.is_alphabetic())),
                );
                if last.contains("'s") {
                    p = plural(&p);
                }
                p.push_str(pause(last));
                out.push(p);
                i += run.len();
                continue;
            }
            let w = words[i];
            let core = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
            let p = self.in_context(core, i, &words);
            if p.is_empty() {
                if core.chars().any(char::is_alphanumeric) && !said_other {
                    said_other = true;
                    out.push(format!("{OTHER_SCRIPT}{}", pause(w)));
                } else if let Some(l) = out.last_mut().filter(|l| !l.ends_with([',', ':'])) {
                    l.push_str(pause(w));
                }
            } else {
                out.push(format!("{p}{}", pause(w)));
            }
            i += 1;
        }
        let mut t: String = out
            .join(" ")
            .chars()
            .filter(|c| SYMBOLS.contains(*c))
            .collect();
        t.truncate(t.trim_end_matches([',', ':', ' ', '.']).len());
        if !t.is_empty() {
            t.push('.');
        }
        t
    }

    /// Little words that change with their neighbours.
    fn in_context(&self, w: &str, i: usize, words: &[&str]) -> String {
        let prev = i.checked_sub(1).map_or("", |p| words[p]);
        let next = || -> bool {
            let Some(n) = words.get(i + 1) else {
                return false;
            };
            let p = if is_letter_name(n) {
                n.chars().next().and_then(letter).unwrap_or_default()
            } else {
                self.word(n.trim_matches(|c: char| !c.is_alphanumeric()))
            };
            p.trim_start_matches(['ˈ', 'ˌ']).starts_with([
                'A', 'I', 'O', 'Q', 'W', 'Y', 'a', 'i', 'u', 'ɑ', 'ɒ', 'ɔ', 'ə', 'ɛ', 'ɜ', 'ɪ',
                'ʊ', 'ʌ', 'ɐ',
            ])
        };
        let low = w.to_lowercase();
        let any = |list: &[&str]| list.contains(&prev);
        match low.as_str() {
            "a" => "ɐ".into(),
            "the" => if next() { "ði" } else { "ðə" }.into(),
            "to" => if next() { "tʊ" } else { "tə" }.into(),
            "read"
                if any(&[
                    "have", "has", "had", "been", "was", "were", "is", "already", "i've", "you've",
                ]) =>
            {
                "ɹˈɛd".into()
            }
            "live" if any(&["i", "you", "we", "they", "to", "who", "people"]) => "lˈɪv".into(),
            "close" if !any(&["a", "very", "too", "so", "is", "are", "really", "how"]) => {
                "klˈQz".into()
            }
            "use" if any(&["the", "of", "in", "no", "any", "for"]) => "jˈuːs".into(),
            "record" if any(&["to", "i", "you", "will", "can", "i'll", "shall"]) => {
                "ɹɪkˈɔːd".into()
            }
            _ => self.word(w),
        }
    }
}

fn is_letter_name(w: &str) -> bool {
    let t = w.trim_end_matches([',', '.', ':', '!', '?']);
    let t = t.strip_suffix("'s").unwrap_or(t);
    let mut c = t.chars();
    matches!((c.next(), c.next()), (Some(l), None) if l.is_ascii_uppercase())
}

fn pause(w: &str) -> &'static str {
    match w.chars().last() {
        Some(',') => ",",
        Some(':') => ":",
        // A full stop inside a sentence (an abbreviation) is a small pause.
        Some('.' | '!' | '?') => ",",
        _ => "",
    }
}

fn letter(c: char) -> Option<String> {
    let i = (c.to_ascii_uppercase() as usize).checked_sub('A' as usize)?;
    LETTERS.get(i).map(|s| s.to_string())
}

fn spell(letters: impl Iterator<Item = char>) -> String {
    join_pieces(letters.filter_map(letter))
}

/// One word from pieces: the last keeps the main stress.
fn join_pieces(pieces: impl Iterator<Item = String>) -> String {
    let v: Vec<String> = pieces.filter(|p| !p.is_empty()).collect();
    let n = v.len();
    v.into_iter()
        .enumerate()
        .map(|(i, p)| if i + 1 < n { p.replace('ˈ', "ˌ") } else { p })
        .collect()
}

fn camel(w: &str) -> Vec<String> {
    let c: Vec<char> = w.chars().collect();
    let mut out = vec![String::new()];
    for i in 0..c.len() {
        let cut = i > 0
            && c[i].is_uppercase()
            && (c[i - 1].is_lowercase()
                || (c[i - 1].is_uppercase() && c.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if cut {
            out.push(String::new());
        }
        out.last_mut().expect("never empty").push(c[i]);
    }
    // A run of capitals inside a name is spelled: "SedOS" is "Sed O S".
    out.into_iter()
        .flat_map(|p| {
            let caps = p.chars().count() > 1 && p.chars().all(char::is_uppercase) && p != w;
            if caps {
                p.chars().map(String::from).collect()
            } else {
                vec![p]
            }
        })
        .collect()
}

fn plural(p: &str) -> String {
    let end = match p.chars().last() {
        Some('s' | 'z' | 'ʃ' | 'ʒ' | 'ʧ' | 'ʤ') => "ɪz",
        Some('p' | 't' | 'k' | 'f' | 'θ') => "s",
        _ => "z",
    };
    format!("{p}{end}")
}

fn past(p: &str) -> String {
    let end = match p.chars().last() {
        Some('t' | 'd') => "ɪd",
        Some('p' | 'k' | 'f' | 's' | 'ʃ' | 'ʧ' | 'θ') => "t",
        _ => "d",
    };
    format!("{p}{end}")
}

fn unaccent(w: &str) -> String {
    w.chars()
        .map(|c| {
            match c {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => "a",
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' | 'ə' => "e",
                'í' | 'ì' | 'î' | 'ï' | 'ī' | 'ı' => "i",
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ő' => "o",
                'ú' | 'ù' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
                'ý' | 'ÿ' => "y",
                'ñ' | 'ń' => "ny",
                'ç' | 'ć' | 'č' => "ch",
                'ş' | 'š' | 'ś' => "sh",
                'ž' | 'ź' | 'ż' => "z",
                'ğ' => "g",
                'ł' => "l",
                'ř' => "r",
                'ß' => "ss",
                'æ' => "ae",
                'œ' => "oe",
                'ð' | 'þ' => "th",
                // Combining marks.
                '\u{300}'..='\u{36f}' => "",
                c => return c.to_string(),
            }
            .to_string()
        })
        .collect()
}

/// One piece of sound; `vowel` pieces can carry stress.
struct Sound {
    s: String,
    vowel: bool,
}

/// Letter-to-sound rules for a word nobody listed (`a-z` only).
pub fn letters_to_sounds(w: &str) -> String {
    let sounds = if open_syllables(w) {
        pure_vowels(w)
    } else {
        english(w)
    };
    let vowels: Vec<usize> = (0..sounds.len()).filter(|i| sounds[*i].vowel).collect();
    let n = vowels.len();
    let ends_open = sounds.last().is_some_and(|s| s.vowel);
    let stressed = match n {
        0 => None,
        1 => Some(vowels[0]),
        // "Maricel", "Zambales": last but one; English-looking long words one earlier.
        2 => Some(vowels[0]),
        _ if ends_open || open_syllables(w) => Some(vowels[n - 2]),
        _ => Some(vowels[n - 3]),
    };
    let mut out = String::new();
    for (i, s) in sounds.iter().enumerate() {
        if Some(i) == stressed {
            out.push('ˈ');
            out.push_str(&s.s);
        } else if s.vowel && n > 1 {
            // Away from the stress the open "a" is a small, neutral sound.
            out.push_str(match s.s.as_str() {
                "ɑː" => "a",
                "a" if i + 1 >= sounds.len() || i == vowels[0] => "ə",
                "iː" if i + 1 == sounds.len() => "i",
                x => x,
            });
        } else {
            out.push_str(&s.s);
        }
    }
    if n == 0 { spell(w.chars()) } else { out }
}

fn is_vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u')
}

/// Does the word look like consonant-vowel-consonant-vowel (Filipino, Spanish, Italian,
/// Japanese names)? Then every vowel is said as written.
fn open_syllables(w: &str) -> bool {
    let b = w.as_bytes();
    let count = b.iter().filter(|c| is_vowel(**c)).count();
    if count < 3
        || w.ends_with('e') && count < 4
        || [
            "ee", "oo", "ou", "ea", "ck", "sh", "ph", "th", "gh", "wh", "x", "ei", "tion", "sion",
            "ture", "ous", "ment", "ial", "able", "ible", "ative", "ology",
        ]
        .iter()
        .any(|d| w.contains(d))
    {
        return false;
    }
    let last = b[b.len() - 1];
    if w.ends_with("er")
        || !is_vowel(last) && !matches!(last, b'n' | b's' | b'l' | b'r' | b'g' | b'd' | b'y' | b'z')
    {
        return false;
    }
    let mut run = 0;
    for c in b {
        run = if is_vowel(*c) { 0 } else { run + 1 };
        if run > 3 {
            return false;
        }
    }
    true
}

fn pure_vowels(w: &str) -> Vec<Sound> {
    let b = w.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let rest = &w[i..];
        let next = |k: usize| b.get(i + k).copied().unwrap_or(0);
        let last = |k: usize| i + k >= b.len();
        let (s, k, v): (&str, usize, bool) = if rest.starts_with("ch") {
            ("ʧ", 2, false)
        } else if i == 0 && rest.starts_with("joa") {
            ("w", 2, false)
        } else if rest.starts_with("ng") {
            ("ŋ", 2, false)
        } else if rest.starts_with("ny") && is_vowel(next(2)) {
            ("nj", 2, false)
        } else if rest.starts_with("ll") {
            (
                if i > 0 && is_vowel(next(2)) {
                    "lj"
                } else {
                    "l"
                },
                2,
                false,
            )
        } else if rest.starts_with("qu") {
            (
                if matches!(next(2), b'e' | b'i') {
                    "k"
                } else {
                    "kw"
                },
                2,
                false,
            )
        } else if rest.starts_with("ay") && !is_vowel(next(2)) || rest.starts_with("ai") {
            ("I", 2, true)
        } else if rest.starts_with("oy") && !is_vowel(next(2)) {
            ("Y", 2, true)
        } else if rest.starts_with("au") || rest.starts_with("aw") && !is_vowel(next(2)) {
            ("W", 2, true)
        } else {
            match b[i] {
                b'a' => ("ɑː", 1, true),
                b'e' => ("ɛ", 1, true),
                b'i' if is_vowel(next(1)) => ("i", 1, true),
                b'i' => (if last(1) { "i" } else { "iː" }, 1, true),
                b'o' => (
                    if last(1) || !is_vowel(next(1)) && is_vowel(next(2)) {
                        "Q"
                    } else {
                        "ɒ"
                    },
                    1,
                    true,
                ),
                b'u' if is_vowel(next(1)) => ("w", 1, false),
                b'u' => ("uː", 1, true),
                b'y' if is_vowel(next(1)) => ("j", 1, false),
                b'y' => ("i", 1, true),
                b'j' => ("h", 1, false),
                b'c' if matches!(next(1), b'e' | b'i') => ("s", 1, false),
                b'r' if last(1) => ("", 1, false),
                c => (consonant(c), if next(1) == c { 2 } else { 1 }, false),
            }
        };
        out.push(Sound {
            s: s.into(),
            vowel: v,
        });
        i += k;
    }
    out
}

fn consonant(c: u8) -> &'static str {
    match c {
        b'b' => "b",
        b'c' | b'k' | b'q' => "k",
        b'd' => "d",
        b'f' => "f",
        b'g' => "ɡ",
        b'h' => "h",
        b'j' => "ʤ",
        b'l' => "l",
        b'm' => "m",
        b'n' => "n",
        b'p' => "p",
        b'r' => "ɹ",
        b's' => "s",
        b't' => "t",
        b'v' => "v",
        b'w' => "w",
        b'x' => "ks",
        b'y' => "j",
        b'z' => "z",
        _ => "",
    }
}

fn english(w: &str) -> Vec<Sound> {
    // (letters, sound, is a vowel, where: "" anywhere, "^" start, "$" end, "C" before a
    // consonant or the end, "V" before a vowel). First match wins.
    const RULES: &[(&str, &str, bool, &str)] = &[
        ("eigh", "A", true, ""),
        ("ough", "Q", true, ""),
        ("augh", "ɔː", true, ""),
        ("tion", "ʃᵊn", true, "$"),
        ("sion", "ʒᵊn", true, "$"),
        ("ture", "ʧə", true, "$"),
        ("tch", "ʧ", false, ""),
        ("dge", "ʤ", false, ""),
        ("sch", "sk", false, "^"),
        ("sch", "ʃ", false, ""),
        ("igh", "I", true, ""),
        ("eau", "Q", true, ""),
        ("eer", "ɪə", true, "C"),
        ("ear", "ɪə", true, "C"),
        ("air", "ɛː", true, "C"),
        ("are", "ɛː", true, "$"),
        ("ire", "Iə", true, "$"),
        ("ore", "ɔː", true, "$"),
        ("ure", "jʊə", true, "$"),
        ("oar", "ɔː", true, "C"),
        ("oor", "ɔː", true, "C"),
        ("our", "Wə", true, "C"),
        ("ous", "əs", true, "$"),
        ("igne", "In", true, "$"),
        ("que", "k", false, "$"),
        ("gue", "ɡ", false, "$"),
        ("ch", "ʧ", false, ""),
        ("sh", "ʃ", false, ""),
        ("th", "θ", false, ""),
        ("ph", "f", false, ""),
        ("wh", "w", false, "^"),
        ("ck", "k", false, ""),
        ("qu", "kw", false, ""),
        ("gh", "ɡ", false, "^"),
        ("gh", "", false, ""),
        ("kn", "n", false, "^"),
        ("gn", "n", false, "^"),
        ("wr", "ɹ", false, "^"),
        ("ps", "s", false, "^"),
        ("mb", "m", false, "$"),
        ("ng", "n", false, "^"),
        ("ng", "ŋ", false, "$"),
        ("ng", "ŋɡ", false, ""),
        ("nk", "ŋk", false, ""),
        ("zz", "ts", false, "V"),
        ("le", "ᵊl", true, "$"),
        ("ar", "ɑː", true, "C"),
        ("er", "ə", true, "$"),
        ("er", "ɜː", true, "C"),
        ("ir", "ɜː", true, "C"),
        ("ur", "ɜː", true, "C"),
        ("or", "ɔː", true, "C"),
        ("ee", "iː", true, ""),
        ("ea", "iː", true, ""),
        ("ai", "A", true, ""),
        ("ay", "A", true, "C"),
        ("ei", "A", true, ""),
        ("ey", "i", true, "$"),
        ("ey", "A", true, ""),
        ("oo", "uː", true, ""),
        ("ou", "W", true, ""),
        ("ow", "Q", true, "$"),
        ("ow", "W", true, "C"),
        ("oi", "Y", true, ""),
        ("oy", "Y", true, ""),
        ("au", "ɔː", true, ""),
        ("aw", "ɔː", true, "C"),
        ("oa", "Q", true, ""),
        ("oe", "Q", true, "$"),
        ("ie", "i", true, "$"),
        ("ie", "iː", true, ""),
        ("ue", "uː", true, ""),
        ("ui", "uː", true, ""),
        ("ew", "juː", true, "C"),
        ("eu", "juː", true, ""),
        ("ae", "A", true, ""),
        ("ia", "iə", true, ""),
        ("io", "iQ", true, ""),
        ("a", "ə", true, "$"),
        ("i", "i", true, "$"),
        ("o", "Q", true, "$"),
        ("u", "uː", true, "$"),
        ("x", "z", false, "^"),
        ("y", "j", false, "V"),
    ];
    let b = w.as_bytes();
    let mut out: Vec<Sound> = vec![];
    let mut i = 0;
    'next: while i < b.len() {
        for (l, s, v, at) in RULES {
            if !w[i..].starts_with(l) {
                continue;
            }
            let after = b.get(i + l.len()).copied();
            let fits = match *at {
                "^" => i == 0,
                "$" => after.is_none(),
                "C" => !after
                    .is_some_and(|c| is_vowel(c) || c == b'y' || c == b'r' && l.ends_with('r')),
                "V" => after.is_some_and(is_vowel),
                _ => true,
            };
            // "-le" needs a consonant before it, "-a" and friends another vowel is fine.
            if fits && !(*l == "le" && (i == 0 || is_vowel(b[i - 1]))) {
                out.push(Sound {
                    s: s.to_string(),
                    vowel: *v,
                });
                i += l.len();
                continue 'next;
            }
        }
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        let had_vowel = out.iter().any(|s| s.vowel);
        // vowel + one consonant + final e: the long sound ("Brave", "Zone").
        let long = i + 3 == b.len() && !is_vowel(next) && next != b'x' && b[i + 2] == b'e'
            || i + 4 == b.len() && !is_vowel(next) && &b[i + 2..] == b"es";
        let (s, v) = match c {
            b'a' => (if long { "A" } else { "a" }, true),
            b'e' if had_vowel
                && !out.last().is_some_and(|s| s.vowel)
                && (i + 1 == b.len() || i + 2 == b.len() && next == b's') =>
            {
                ("", false)
            }
            b'e' => (
                if long || i + 1 == b.len() {
                    "iː"
                } else {
                    "ɛ"
                },
                true,
            ),
            b'i' => (if long { "I" } else { "ɪ" }, true),
            b'o' => (if long { "Q" } else { "ɒ" }, true),
            b'u' => (
                if long || !is_vowel(next) && b.get(i + 2).is_some_and(|c| is_vowel(*c)) {
                    "uː"
                } else {
                    "ʌ"
                },
                true,
            ),
            b'y' => (
                match (i + 1 == b.len(), had_vowel) {
                    (true, true) => "i",
                    (true, false) => "I",
                    _ => "ɪ",
                },
                true,
            ),
            b'c' if matches!(next, b'e' | b'i' | b'y') => ("s", false),
            b'g' if matches!(next, b'e' | b'y') && i > 0 => ("ʤ", false),
            b's' if i > 0 && is_vowel(b[i - 1]) && next == b'e' && i + 2 == b.len() => ("z", false),
            b's' if i + 1 == b.len()
                && i > 0
                && !matches!(
                    b[i - 1],
                    b'p' | b't' | b'k' | b'f' | b's' | b'c' | b'u' | b'i'
                ) =>
            {
                ("z", false)
            }
            // The British r is only heard before a vowel.
            b'r' if !is_vowel(next) && next != b'y' && next != b'r' && i > 0 => ("", false),
            b'h' if i + 1 == b.len() => ("", false),
            b'w' if i + 1 == b.len() => ("", false),
            c => (consonant(c), false),
        };
        out.push(Sound {
            s: s.into(),
            vowel: v,
        });
        i += if !is_vowel(c) && next == c { 2 } else { 1 };
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const SMALL: &str = "system sˈɪstəm\nfile fˈIl\nopen ˈQpᵊn\nmake mˈAk\nstop stˈɒp\nboard bˈɔːd\ndash dˈaʃ\n\
        email ˈiːmAl\ncall kˈɔːl\nbox bˈɒks\nreply ɹɪplˈI\nupload ˌʌplˈQd\nthree θɹˈiː\ntear tˈɪə\nhouse hˈWs\nnight nˈIt\nlight lˈIt\n\
        is ɪz\nready ɹˈɛdi\nyou jˈuː\ngo ɡˈQ\nit ɪt\nhave hav\ni ˈI\nzebra zˈɛbɹə\n";

    pub fn small() -> Lexicon {
        // The real file has the sounds apart: "s ˈ ɪ s ...".
        Lexicon::new(
            SMALL
                .lines()
                .map(|l| {
                    let (w, p) = l.trim().split_once(' ').unwrap();
                    let p: Vec<String> = p.chars().map(String::from).collect();
                    format!("{w} {}\n", p.join(" "))
                })
                .collect(),
        )
    }

    #[test]
    fn extra_words_are_sorted_and_sayable() {
        assert!(EXTRA.windows(2).all(|w| w[0].0 < w[1].0));
        for (w, p) in EXTRA {
            assert!(p.chars().all(|c| SYMBOLS.contains(c)), "{w}");
        }
        for p in LETTERS.iter().chain([&OTHER_SCRIPT]) {
            assert!(p.chars().all(|c| SYMBOLS.contains(c)), "{p}");
        }
    }

    #[test]
    fn listed_words_and_their_forms() {
        let l = small();
        for (w, p) in [
            ("system", "sˈɪstəm"),
            ("Systems", "sˈɪstəmz"),
            ("system's", "sˈɪstəmz"),
            ("boxes", "bˈɒksɪz"),
            ("making", "mˈAkɪŋ"),
            ("stopped", "stˈɒpt"),
            ("stopping", "stˈɒpɪŋ"),
            ("replies", "ɹɪplˈIz"),
            ("replied", "ɹɪplˈId"),
            ("uploaded", "ˌʌplˈQdɪd"),
            ("tearing", "tˈɪəɹɪŋ"),
            ("reopen", "ɹˌiːˈQpᵊn"),
            ("dashboard", "dˈaʃbˌɔːd"),
            ("DashBoard", "dˌaʃbˈɔːd"),
            ("canva", "kˈanvə"),
        ] {
            assert_eq!(l.word(w), p, "{w}");
        }
    }

    #[test]
    fn unknown_words_always_make_a_sound_the_model_knows() {
        let l = small();
        for w in [
            "zorblex",
            "quillify",
            "dimasupil",
            "makiling",
            "tagaytay",
            "strkjv",
            "brght",
            "xq",
            "aeiou",
            "yy",
            "e",
            "h",
            "ñandu",
            "café",
            "Łódź",
            "o'zorb",
            "zzz",
            "wrzyk",
            "ngg",
            "thth",
            "schmaltz",
        ] {
            let p = l.word(w);
            assert!(!p.is_empty(), "{w} vanished");
            assert!(p.chars().all(|c| SYMBOLS.contains(c)), "{w}: {p}");
            assert_eq!(p.matches('ˈ').count(), 1, "{w}: {p}");
        }
    }

    #[test]
    fn letter_to_sound() {
        for (w, p) in [
            ("zorb", "zˈɔːb"),
            ("blick", "blˈɪk"),
            ("shrane", "ʃɹˈAn"),
            ("plimble", "plˈɪmbᵊl"),
            ("trenno", "tɹˈɛnQ"),
            ("phoot", "fˈuːt"),
            ("knade", "nˈAd"),
            ("quast", "kwˈast"),
            ("makiling", "makˈiːliːŋ"),
            ("talisay", "talˈiːsI"),
            ("batanes", "batˈɑːnɛs"),
            ("joaquil", "wˈɑːkiːl"),
            ("deyes", "dˈAɛz"),
            ("nguval", "nˈuːval"),
        ] {
            let got = letters_to_sounds(w);
            assert_eq!(got, p, "{w}");
        }
    }

    #[test]
    fn sentences_in_context() {
        let l = small();
        assert_eq!(l.sentence("the file is ready."), "ðə fˈIl ɪz ɹˈɛdi.");
        assert_eq!(l.sentence("open the email?"), "ˈQpᵊn ði ˈiːmAl.");
        assert_eq!(l.sentence("a P D F, ready"), "ɐ pˌiːdˌiːˈɛf, ɹˈɛdi.");
        assert_eq!(l.sentence("the P D F's"), "ðə pˌiːdˌiːˈɛfs.");
        assert_eq!(l.sentence("go to it"), "ɡˈQ tʊ ɪt.");
        assert_eq!(l.sentence("three P M. go"), "θɹˈiː pˌiːˈɛm, ɡˈQ.");
        assert_eq!(
            l.sentence("you have \u{4f60}\u{597d} \u{4e16}"),
            format!("jˈuː hav {OTHER_SCRIPT}.")
        );
        assert_eq!(l.sentence("..."), "");
        assert_eq!(l.sentence(""), "");
    }
}
