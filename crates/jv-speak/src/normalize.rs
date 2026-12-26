//! From written text to speakable sentences.
//!
//! [`sentences`] strips what is only for the eye (markdown, code, emoji), cuts the text into
//! sentences and writes everything out in words. In its output lower-case words are words, and a
//! single capital letter stands for the *name* of that letter ("P D F"), so nothing further down
//! has to guess.

use crate::numbers::{cardinal, digits, ordinal, plain, year};
use regex::{Captures, Regex};
use std::sync::LazyLock;

macro_rules! re {
    ($s:expr) => {{
        static R: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("valid pattern"));
        &*R
    }};
}

/// Longest stretch spoken in one breath; longer sentences are cut at a comma or a space.
const LONGEST: usize = 220;

/// The text as sentences, ready for [`crate::g2p`]. `say_as` is the person's own list of
/// (written, sounds like) pairs.
pub fn sentences(text: &str, say_as: &[(String, String)]) -> Vec<String> {
    let mut out = vec![];
    for raw in split(&strip(text)) {
        let spoken = expand(&respell(&raw, say_as));
        for part in shorten(&spoken) {
            if part.chars().any(char::is_alphanumeric) {
                out.push(part);
            }
        }
    }
    out
}

/// Remove markdown, code blocks, HTML tags and emoji; keep the words.
pub fn strip(text: &str) -> String {
    let t = text
        .replace("\r\n", "\n")
        .replace(['\u{2019}', '\u{2018}'], "'");
    let t = re!(r"(?s)```.*?(```|$)|~~~.*?(~~~|$)").replace_all(&t, "\n");
    let t = re!(r"(?s)<!--.*?-->").replace_all(&t, " ");
    let t = re!(r"</?[a-zA-Z][^<>\n]*>").replace_all(&t, " ");
    let t = re!(r"!\[([^\]\n]*)\]\([^)\n]*\)").replace_all(&t, "$1");
    let t = re!(r"\[([^\]\n]+)\]\([^)\n]*\)").replace_all(&t, "$1");
    let t = re!(r"\[\^?\d+\]").replace_all(&t, "");
    let mut lines = vec![];
    for line in t.lines() {
        let line =
            re!(r"^\s*(?:>\s*)*(?:#{1,6}\s+|[-*+\u{2022}]\s+(?:\[[ xX]\]\s*)?)?").replace(line, "");
        let line = line.trim();
        // Rules and the line under a table's head.
        if line.chars().all(|c| "-*_=|:# ".contains(c)) {
            lines.push(String::new());
            continue;
        }
        let line = if line.starts_with('|') {
            line.trim_matches('|')
                .split('|')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            line.to_string()
        };
        let line = re!(r"\*\*|__|~~|`|\*").replace_all(&line, "");
        let line = re!(r"(^|\W)_([^_]+)_(\W|$)").replace_all(&line, "$1$2$3");
        // "1. First thing" keeps its number, with a small pause.
        let line = re!(r"^(\d{1,2})[.)]\s+").replace(&line, "$1, ");
        lines.push(line.chars().filter(|c| !is_picture(*c)).collect());
    }
    lines.join("\n")
}

fn is_picture(c: char) -> bool {
    matches!(c as u32,
        0x200B..=0x200F | 0x2060 | 0xFE00..=0xFE0F | 0x20E3 | 0xFEFF
        | 0x2190..=0x21FF | 0x2300..=0x23FF | 0x2500..=0x27BF | 0x2900..=0x297F
        | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF | 0xE0000..=0xE007F)
}

/// Abbreviations whose full stop does not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "vs", "e.g", "i.e", "approx", "dept", "est",
    "fig", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
    "mt", "engr", "atty", "ave", "blvd", "st",
];

/// Cut into sentences. "3.5", "e.g.", "Mr." and "report.pdf" do not end one; a new line does.
pub fn split(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let chars: Vec<(usize, char)> = line.char_indices().collect();
        let mut from = 0;
        for (i, (at, c)) in chars.iter().enumerate() {
            if !matches!(c, '.' | '!' | '?' | '\u{2026}') {
                continue;
            }
            // Closing quotes and brackets belong to the sentence; "?!" ends once.
            let mut j = i + 1;
            while j < chars.len() && "\"')\u{201d}".contains(chars[j].1) {
                j += 1;
            }
            let after = chars.get(j).map(|c| c.1);
            if after.is_some_and(|n| !n.is_whitespace()) {
                continue;
            }
            let next = chars[j..].iter().map(|c| c.1).find(|c| !c.is_whitespace());
            if *c == '.' && next.is_some() {
                let word = line[from..*at].rsplit([' ', '(']).next().unwrap_or("");
                let low = word.to_lowercase();
                let next = next.unwrap_or(' ');
                let one_letter = word.chars().count() == 1 && word != "I" && word < "a";
                let goes_on = ABBREVIATIONS.contains(&low.as_str())
                    || (one_letter && next.is_uppercase())
                    || (low == "no" && next.is_ascii_digit())
                    || next.is_lowercase();
                if goes_on {
                    continue;
                }
            }
            let end = chars.get(j).map_or(line.len(), |c| c.0);
            out.push(line[from..end].trim().to_string());
            from = end;
        }
        out.push(line[from..].trim().to_string());
    }
    out.retain(|s| !s.is_empty());
    out
}

/// Apply the person's own list first, so an entry wins over every rule below.
fn respell(s: &str, say_as: &[(String, String)]) -> String {
    let mut out = s.to_string();
    for (word, sound) in say_as {
        let Ok(r) = Regex::new(&format!(
            r"(?i)(^|[^\p{{L}}\p{{N}}])({})($|[^\p{{L}}\p{{N}}])",
            regex::escape(word)
        )) else {
            continue;
        };
        // Twice, because neighbours share the character between them.
        for _ in 0..2 {
            out = r
                .replace_all(&out, |c: &Captures| format!("{}{sound}{}", &c[1], &c[3]))
                .into_owned();
        }
    }
    out
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const MONTH: &str = r"(Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\.?";

fn month(name: &str) -> &'static str {
    let k = name.to_lowercase();
    MONTHS
        .iter()
        .find(|m| m.starts_with(&k[..3]))
        .unwrap_or(&"")
}

fn num(s: &str) -> u64 {
    s.chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

fn date(day: u64, month: usize, y: Option<u64>) -> String {
    let y = y.map(|y| format!(" {}", year(y))).unwrap_or_default();
    format!("{} {}{y}", MONTHS[month - 1], ordinal(day))
}

fn time(h: u64, m: u64, half: Option<&str>) -> String {
    let half = half.map(|h| {
        if h.eq_ignore_ascii_case("a") {
            " A M"
        } else {
            " P M"
        }
    });
    match (m, half) {
        (0, None) if h == 0 => "midnight".into(),
        (0, None) if h <= 12 => format!("{} o'clock", cardinal(h)),
        (0, None) => format!("{} hundred", cardinal(h)),
        (0, Some(p)) => format!("{}{p}", cardinal(h)),
        (1..10, p) => format!("{} oh {}{}", cardinal(h), cardinal(m), p.unwrap_or("")),
        (_, p) => format!("{} {}{}", cardinal(h), cardinal(m), p.unwrap_or("")),
    }
}

fn scale(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "k" => " thousand",
        "m" | "mn" | "mil" | "million" => " million",
        "b" | "bn" | "billion" => " billion",
        "thousand" => " thousand",
        "t" | "trillion" => " trillion",
        _ => "",
    }
}

/// (sign or code, one, many, one hundredth)
const MONEY: &[(&str, &str, &str, &str)] = &[
    ("$", "dollar", "dollars", "cent"),
    ("us$", "U S dollar", "U S dollars", "cent"),
    ("usd", "U S dollar", "U S dollars", "cent"),
    ("a$", "australian dollar", "australian dollars", "cent"),
    ("aud", "australian dollar", "australian dollars", "cent"),
    ("cad", "canadian dollar", "canadian dollars", "cent"),
    ("sgd", "singapore dollar", "singapore dollars", "cent"),
    ("\u{20b1}", "peso", "pesos", "centavo"),
    ("php", "peso", "pesos", "centavo"),
    ("\u{20ac}", "euro", "euros", "cent"),
    ("eur", "euro", "euros", "cent"),
    ("\u{a3}", "pound", "pounds", "P"),
    ("gbp", "pound", "pounds", "P"),
    ("\u{a5}", "yen", "yen", ""),
    ("jpy", "yen", "yen", ""),
    ("\u{20b9}", "rupee", "rupees", "paisa"),
    ("inr", "rupee", "rupees", "paisa"),
    ("aed", "dirham", "dirhams", "fil"),
];

fn money(code: &str, amount: &str, big: &str) -> Option<String> {
    let m = MONEY.iter().find(|m| m.0 == code.to_lowercase())?;
    if !scale(big).is_empty() {
        return Some(format!("{}{} {}", plain(amount), scale(big), m.2));
    }
    let (whole, part) = amount.split_once('.').unwrap_or((amount, ""));
    let (w, cents) = (num(whole), num(&format!("{part:0<2}")[..2]));
    if part.len() > 2 || (cents > 0 && m.3.is_empty()) {
        return Some(format!("{} {}", plain(amount), m.2));
    }
    let main = format!("{} {}", plain(whole), if w == 1 { m.1 } else { m.2 });
    let small = match (cents, m.3) {
        (0, _) => String::new(),
        (n, "P") => format!("{} P", cardinal(n)),
        (1, c) => format!("one {c}"),
        (n, c) => format!("{} {c}s", cardinal(n)),
    };
    Some(match (w, small.is_empty()) {
        (_, true) => main,
        (0, false) => small,
        _ => format!("{main} and {small}"),
    })
}

/// (written, one, many). Case matters only where two units differ by it.
const UNITS: &[(&str, &str, &str)] = &[
    ("km/h", "kilometre an hour", "kilometres an hour"),
    ("kph", "kilometre an hour", "kilometres an hour"),
    ("mph", "mile an hour", "miles an hour"),
    ("km", "kilometre", "kilometres"),
    ("cm", "centimetre", "centimetres"),
    ("mm", "millimetre", "millimetres"),
    ("m", "metre", "metres"),
    ("ft", "foot", "feet"),
    ("sqm", "square metre", "square metres"),
    ("kg", "kilogram", "kilograms"),
    ("g", "gram", "grams"),
    ("mg", "milligram", "milligrams"),
    ("lb", "pound", "pounds"),
    ("lbs", "pound", "pounds"),
    ("oz", "ounce", "ounces"),
    ("ml", "millilitre", "millilitres"),
    ("l", "litre", "litres"),
    ("kb", "kilobyte", "kilobytes"),
    ("mb", "megabyte", "megabytes"),
    ("gb", "gigabyte", "gigabytes"),
    ("tb", "terabyte", "terabytes"),
    ("mbps", "megabit per second", "megabits per second"),
    ("gbps", "gigabit per second", "gigabits per second"),
    ("hz", "hertz", "hertz"),
    ("khz", "kilohertz", "kilohertz"),
    ("mhz", "megahertz", "megahertz"),
    ("ghz", "gigahertz", "gigahertz"),
    ("ms", "millisecond", "milliseconds"),
    ("s", "second", "seconds"),
    ("sec", "second", "seconds"),
    ("secs", "second", "seconds"),
    ("min", "minute", "minutes"),
    ("mins", "minute", "minutes"),
    ("h", "hour", "hours"),
    ("hr", "hour", "hours"),
    ("hrs", "hour", "hours"),
    ("px", "pixel", "pixels"),
    ("fps", "frame per second", "frames per second"),
    ("w", "watt", "watts"),
    ("kw", "kilowatt", "kilowatts"),
    ("kwh", "kilowatt hour", "kilowatt hours"),
    ("v", "volt", "volts"),
    ("mah", "milliamp hour", "milliamp hours"),
    ("\u{b0}c", "degree celsius", "degrees celsius"),
    ("\u{b0}f", "degree fahrenheit", "degrees fahrenheit"),
    ("\u{b0}", "degree", "degrees"),
];

const WEEKDAYS: &[(&str, &str)] = &[
    ("Mon", "monday"),
    ("Tue", "tuesday"),
    ("Tues", "tuesday"),
    ("Wed", "wednesday"),
    ("Thu", "thursday"),
    ("Thur", "thursday"),
    ("Thurs", "thursday"),
    ("Fri", "friday"),
    ("Sat", "saturday"),
    ("Sun", "sunday"),
];

/// How the common file endings are said; others are spelled or read as a word.
const ENDINGS: &[(&str, &str)] = &[
    ("jpg", "J peg"),
    ("jpeg", "J peg"),
    ("docx", "dock X"),
    ("doc", "dock"),
    ("xlsx", "X L S X"),
    ("pptx", "P P T X"),
    ("gif", "gif"),
    ("txt", "text"),
    ("zip", "zip"),
    ("exe", "E X E"),
    ("app", "app"),
    ("json", "jason"),
];

const TLDS: &str = "com|org|net|io|ai|co|ph|app|dev|gov|edu|uk|me|info|biz|shop|site|online|tech|xyz|us|ca|au|sg|tv|gg|so|design|agency|media|studio";

/// Letters and digits in an address or a file name, with the signs between them said aloud.
fn address(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '.' => out.push_str(" dot "),
            '-' => out.push_str(" dash "),
            '_' => out.push_str(" underscore "),
            '/' => out.push_str(" slash "),
            '@' => out.push_str(" at "),
            '+' => out.push_str(" plus "),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    let split = re!(r"(\p{L})(\d)").replace_all(&out, "$1 $2");
    let split = re!(r"(\d)(\p{L})").replace_all(&split, "$1 $2");
    re!(r"\d+")
        .replace_all(&split, |c: &Captures| code_number(&c[0]))
        .into_owned()
}

/// A number inside a name or a code: short ones as numbers, long ones digit by digit.
fn code_number(s: &str) -> String {
    match s.len() {
        4 if (1900..2100).contains(&num(s)) => year(num(s)),
        1..=3 if !s.starts_with('0') || s == "0" => cardinal(num(s)),
        _ => digits(s),
    }
}

/// Write out everything that is not a word yet.
pub fn expand(s: &str) -> String {
    let t = s
        .replace('\u{a0}', " ")
        .replace(['\u{201c}', '\u{201d}', '"'], "");
    // -- addresses -------------------------------------------------------------------------
    let t = re!(r"(?i)\b([a-z0-9][\w.+-]*)@([a-z0-9-]+(?:\.[a-z0-9-]+)+)")
        .replace_all(&t, |c: &Captures| {
            format!("{} at {}", address(&c[1]), address(&c[2]))
        });
    let site = |c: &Captures| {
        let end = c[0].len()
            - c[0]
                .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\''])
                .len();
        let (whole, tail) = c[0].split_at(c[0].len() - end);
        let body = re!(r"(?i)^(?:https?://)?(?:www\.)?").replace(whole, "");
        let body = body
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let (host, path) = body.split_once('/').unwrap_or((body, ""));
        // A short path is read out; a long one is noise to the ear.
        let path = if !path.is_empty() && path.len() <= 24 && path.matches('/').count() < 2 {
            format!(" slash {}", address(path))
        } else {
            String::new()
        };
        let port = host.split(':').next().unwrap_or(host);
        format!("{}{path}{tail}", address(port))
    };
    let t = re!(r"(?i)\bhttps?://[^\s<>]+").replace_all(&t, site);
    static SITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"\b(?:www\.)?(?:[A-Za-z0-9-]+\.)+(?:{TLDS})\b(?:/[^\s<>]*)?"
        ))
        .expect("valid pattern")
    });
    let t = SITE.replace_all(&t, site);
    // -- file names ------------------------------------------------------------------------
    let t = re!(r"(?:[~.]{0,2}/)?(?:[\w-]+/)*([\w][\w.-]*)\.(pdf|png|jpe?g|gif|svg|webp|docx?|xlsx?|pptx?|csv|txt|md|zip|mp[34]|mov|wav|heic|exe|dmg|msi|app|html?|css|js|ts|json|toml|yaml|rs|py|psd|ai)\b")
        .replace_all(&t, |c: &Captures| {
            let end = c[2].to_lowercase();
            let end = ENDINGS
                .iter()
                .find(|e| e.0 == end)
                .map(|e| e.1.to_string())
                .unwrap_or_else(|| {
                    end.chars()
                        .map(|c| match c.to_digit(10) {
                            Some(d) => cardinal(d as u64),
                            None => c.to_ascii_uppercase().to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                });
            let name = c[1].replace(['_', '-'], " ");
            let name = re!(r"\bv(\d+)\b").replace_all(&name, "version $1");
            format!("{} dot {end}", address(&name))
        });
    // -- dates and times -------------------------------------------------------------------
    let t = re!(r"\b(\d{4})-(\d{2})-(\d{2})(?:T(\d{2}):(\d{2})(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?)?\b")
        .replace_all(&t, |c: &Captures| {
            let (m, d) = (num(&c[2]), num(&c[3]));
            if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return digits(&c[0]);
            }
            let at = c
                .get(4)
                .map(|h| format!(" at {}", time(num(h.as_str()), num(&c[5]), None)))
                .unwrap_or_default();
            format!("{}{at}", date(d, m as usize, Some(num(&c[1]))))
        });
    let t = re!(r"\b(\d{1,2})/(\d{1,2})/(\d{4}|\d{2})\b").replace_all(&t, |c: &Captures| {
        let (mut m, mut d, mut y) = (num(&c[1]), num(&c[2]), num(&c[3]));
        if m > 12 {
            (m, d) = (d, m);
        }
        if y < 100 {
            y += 2000;
        }
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return c[0].replace('/', " slash ");
        }
        date(d, m as usize, Some(y))
    });
    static MONTH_DAY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"\b{MONTH}\s+(\d{{1,2}})(?:st|nd|rd|th)?(?:\s*(?:-|\x{{2013}}|to)\s*(\d{{1,2}}))?(?:,?\s+(\d{{4}}))?\b"))
            .expect("valid pattern")
    });
    let t = MONTH_DAY.replace_all(&t, |c: &Captures| {
        let to = c
            .get(3)
            .map(|d| format!(" to {}", ordinal(num(d.as_str()))))
            .unwrap_or_default();
        let y = c
            .get(4)
            .map(|y| format!(" {}", year(num(y.as_str()))))
            .unwrap_or_default();
        format!("{} {}{to}{y}", month(&c[1]), ordinal(num(&c[2])))
    });
    static DAY_MONTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"\b(\d{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?{MONTH}(?:,?\s+(\d{{4}}))?(\W|$)"
        ))
        .expect("valid pattern")
    });
    let t = DAY_MONTH.replace_all(&t, |c: &Captures| {
        // "2 may" is not a date unless it could be one.
        if !(1..=31).contains(&num(&c[1])) {
            return c[0].to_string();
        }
        let y = c
            .get(3)
            .map(|y| format!(" {}", year(num(y.as_str()))))
            .unwrap_or_default();
        format!(
            "the {} of {}{y}{}",
            ordinal(num(&c[1])),
            month(&c[2]),
            &c[4]
        )
    });
    static MONTH_YEAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"\b{MONTH}\s+(\d{{4}})\b")).expect("valid pattern"));
    let t = MONTH_YEAR.replace_all(&t, |c: &Captures| {
        format!("{} {}", month(&c[1]), year(num(&c[2])))
    });
    let t = re!(r"\b(Mon|Tues?|Wed|Thu(?:rs?)?|Fri|Sat|Sun)\b(\.?,?)(\s+(?:at\s|the\s|\d|january|february|march|april|may|june|july|august|september|october|november|december)|$)")
        .replace_all(&t, |c: &Captures| {
            let day = WEEKDAYS.iter().find(|d| d.0 == &c[1]).map_or("", |d| d.1);
            format!("{day}{}{}", c[2].replace('.', ""), &c[3])
        });
    let t = re!(r"(?i)\b([01]?\d|2[0-3]):([0-5]\d)(?::[0-5]\d)?(?:\s*([ap])\.?m\b\.?)?")
        .replace_all(&t, |c: &Captures| {
            let end = if c[0].ends_with('.') { "." } else { "" };
            format!(
                "{}{end}",
                time(num(&c[1]), num(&c[2]), c.get(3).map(|m| m.as_str()))
            )
        });
    let t = re!(r"(?i)\b(1[0-2]|0?[1-9])\s*([ap])\.?m\b(\.?)").replace_all(&t, |c: &Captures| {
        format!("{}{}", time(num(&c[1]), 0, Some(&c[2])), &c[3])
    });
    let t = re!(r"\b24/7\b").replace_all(&t, "twenty four seven");
    // -- money, phone numbers, amounts -----------------------------------------------------
    const AMOUNT: &str = r"(\d[\d,]*(?:\.\d+)?)";
    static MONEY_BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"(?i)(-?)(US\$|A\$|[$\x{{20b1}}\x{{20ac}}\x{{a3}}\x{{a5}}\x{{20b9}}]|\b(?:PHP|USD|EUR|GBP|AUD|CAD|SGD|JPY|INR|AED))\s?{AMOUNT}(?:\s?(k|mn?|bn?|million|billion|thousand|trillion)\b)?"))
            .expect("valid pattern")
    });
    let t = MONEY_BEFORE.replace_all(&t, |c: &Captures| {
        let comma = if c[3].ends_with(',') { "," } else { "" };
        let v = money(
            &c[2],
            c[3].trim_end_matches(','),
            c.get(4).map_or("", |m| m.as_str()),
        );
        let minus = if c[1].is_empty() { "" } else { "minus " };
        format!("{minus}{}{comma}", v.unwrap_or_default())
    });
    static MONEY_AFTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"\b{AMOUNT}(?:\s?(k|K|M|million|billion))?\s?(PHP|USD|EUR|GBP|AUD|CAD|SGD|JPY|INR|AED|\x{{20ac}}|\x{{20b1}})"))
            .expect("valid pattern")
    });
    let t = MONEY_AFTER.replace_all(&t, |c: &Captures| {
        money(&c[3], &c[1], c.get(2).map_or("", |m| m.as_str())).unwrap_or_default()
    });
    let t = re!(r"\+\d[\d\s()-]{7,}\d|\b0\d{2,3}[\s-]\d{3}[\s-]\d{4}\b|\b\d{3}-\d{3}-\d{4}\b|\(\d{2,4}\)\s?\d{3,4}[\s-]?\d{4}\b|\b0\d{9,10}\b")
        .replace_all(&t, |c: &Captures| {
            let plus = if c[0].starts_with('+') { "plus " } else { "" };
            let groups: Vec<String> = c[0]
                .split(|c: char| !c.is_ascii_digit())
                .filter(|g| !g.is_empty())
                .map(digits)
                .collect();
            format!("{plus}{}", groups.join(", "))
        });
    let t = re!(r"(?i)\bv(?:er(?:sion)?)?\.?\s?(\d+(?:\.\d+)+|\d+)\b").replace_all(
        &t,
        |c: &Captures| {
            let v: Vec<String> = c[1].split('.').map(|p| cardinal(num(p))).collect();
            format!("version {}", v.join(" point "))
        },
    );
    let t = re!(r"\b\d+(?:\.\d+){2,}\b").replace_all(&t, |c: &Captures| {
        c[0].split('.')
            .map(|p| cardinal(num(p)))
            .collect::<Vec<_>>()
            .join(" point ")
    });
    let t = re!(r"\b(1[1-9]|20)(\d)0s\b").replace_all(&t, |c: &Captures| {
        let decade = [
            "hundreds",
            "tens",
            "twenties",
            "thirties",
            "forties",
            "fifties",
            "sixties",
            "seventies",
            "eighties",
            "nineties",
        ];
        format!("{} {}", cardinal(num(&c[1])), decade[num(&c[2]) as usize])
    });
    let t = re!(r"(\d[\d,.]*)\s?%").replace_all(&t, "$1 percent");
    let t = re!(r"(\d)\s?[-\x{2013}\x{2014}]\s?(\d)").replace_all(&t, "$1 to $2");
    let t = re!(r"(\d[\d,]*(?:\.\d+)?)\s?(\x{b0}\s?[CF]\b|\x{b0}|(?:km/h|[A-Za-z]{1,4})\b)")
        .replace_all(&t, |c: &Captures| {
            let unit = c[2].replace(' ', "");
            let spaced = c[0].contains(' ');
            let found = UNITS
                .iter()
                .find(|u| u.0 == unit.to_lowercase())
                .filter(|u| {
                    // "5 m" and "5m" yes, but a capital single letter is not a unit ("2 V" is).
                    !(u.0.len() == 1 && unit != u.0 && !matches!(u.0, "w" | "v"))
                        && !(spaced && matches!(u.0, "s" | "h" | "l" | "g" | "min"))
                        || u.0 == "min"
                });
            match found {
                Some(u) if &c[1] == "1" => format!("one {}", u.1),
                Some(u) => format!("{} {}", plain(&c[1]), u.2),
                None if !spaced && !scale(&unit).is_empty() && unit.len() == 1 => {
                    format!("{}{}", plain(&c[1]), scale(&unit))
                }
                None => c[0].to_string(),
            }
        });
    // -- the numbers that are left ---------------------------------------------------------
    let t =
        re!(r"(?i)\b([\d,]+)(?:st|nd|rd|th)\b").replace_all(&t, |c: &Captures| ordinal(num(&c[1])));
    let t =
        re!(r"\b(\d+)/(\d+)\b").replace_all(&t, |c: &Captures| match (num(&c[1]), num(&c[2])) {
            (1, 2) => "one half".into(),
            (1, 3) => "one third".into(),
            (2, 3) => "two thirds".into(),
            (1, 4) => "one quarter".into(),
            (3, 4) => "three quarters".into(),
            (a, b) if a <= b => format!("{} out of {}", cardinal(a), cardinal(b)),
            (a, b) => format!("{} slash {}", cardinal(a), cardinal(b)),
        });
    let t = re!(r"#\s?(\d)").replace_all(&t, "number $1");
    let t = re!(r"\bNo\.\s?(\d)").replace_all(&t, "number $1");
    // Codes: letters and digits in one piece ("MP4", "A320"), split between the kinds.
    let t = re!(r"\b(?:\p{L}+\d|\d+\p{L})[\p{L}\d]*\b").replace_all(&t, |c: &Captures| {
        let s = re!(r"(\p{L})(\d)").replace_all(&c[0], "$1 $2").into_owned();
        let s = re!(r"(\d)(\p{L})").replace_all(&s, "$1 $2").into_owned();
        re!(r"\d+")
            .replace_all(&s, |c: &Captures| code_number(&c[0]))
            .into_owned()
    });
    let t = re!(r"(\p{L})-(\d)").replace_all(&t, "$1 $2");
    let t = re!(r"(^|[\s(])[-\x{2212}](\d)").replace_all(&t, "${1}minus $2");
    let t = re!(r"\d[\d,]*(?:\.\d+)?").replace_all(&t, |c: &Captures| {
        let tail = if c[0].ends_with(',') { "," } else { "" };
        let n = c[0].trim_end_matches(',');
        let words = if n.len() == 4
            && n.bytes().all(|b| b.is_ascii_digit())
            && (1900..2100).contains(&num(n))
        {
            year(num(n))
        } else {
            plain(n)
        };
        format!(" {words}{tail}")
    });
    // -- signs -----------------------------------------------------------------------------
    let t = re!(r"(?i)\be\.g\.,?").replace_all(&t, "for example,");
    let t = re!(r"(?i)\bi\.e\.,?").replace_all(&t, "that is,");
    let t = re!(r"(?i)\betc\b").replace_all(&t, "etcetera");
    let t = re!(r"\bw/o\b").replace_all(&t, "without");
    let t = re!(r"\bw/\s?").replace_all(&t, "with ");
    let t = re!(r"\band/or\b").replace_all(&t, "and or");
    let mut out = String::new();
    for c in t.chars() {
        match c {
            '&' => out.push_str(" and "),
            '@' => out.push_str(" at "),
            '+' => out.push_str(" plus "),
            '=' => out.push_str(" equals "),
            '%' => out.push_str(" percent "),
            '~' | '\u{2248}' => out.push_str(" about "),
            '\u{d7}' => out.push_str(" by "),
            '\u{f7}' => out.push_str(" divided by "),
            '<' => out.push_str(" less than "),
            '>' => out.push_str(" more than "),
            '/' | '\\' => out.push_str(" slash "),
            '#' => out.push_str(" hash "),
            '\u{b0}' => out.push_str(" degrees "),
            '\u{2014}' | '\u{2013}' | '(' | ')' | '[' | ']' | '{' | '}' => out.push_str(", "),
            '\u{2026}' | ';' => out.push(','),
            '_' | '|' | '*' | '^' | '`' | '$' => out.push(' '),
            c => out.push(c),
        }
    }
    let out = re!(r"\s-+\s").replace_all(&out, ", ").into_owned();
    // -- words -----------------------------------------------------------------------------
    let shouting = {
        let long: Vec<&str> = out.split_whitespace().filter(|w| w.len() > 1).collect();
        long.len() > 2 && long.iter().all(|w| w.to_uppercase() == **w)
    };
    let count = out.split_whitespace().count();
    let mut words: Vec<String> = vec![];
    for (i, w) in out.split_whitespace().enumerate() {
        let first = i == 0 && count > 1;
        words.push(word(w, first, shouting));
    }
    tidy(&words.join(" "))
}

/// Capitalised short words that are words even in capitals.
const LOUD_WORDS: &[&str] = &[
    "OK", "NO", "YES", "NOT", "AND", "THE", "FOR", "ALL", "NOW", "NEW", "YOU", "ARE", "IS", "IT",
    "IN", "ON", "OR", "TO", "OF", "BY", "BE", "DO", "GO", "SO", "UP", "MY", "WE", "HE", "ME", "IF",
    "AN", "AS", "AT", "OUT", "OFF", "BUT", "CAN", "HAS", "HAD", "WAS", "GET", "ONE", "TWO", "TOP",
    "BIG", "SALE", "FREE", "DONE", "STOP", "ONLY", "MUST", "EVER", "NEVER", "ALWAYS", "HOT",
];
/// Initials that people say as one word.
const SPOKEN_INITIALS: &[&str] = &[
    "NASA", "NATO", "ASAP", "SAAS", "RAM", "ROM", "PIN", "SIM", "GIF", "JPEG", "ASEAN", "COVID",
    "UNESCO", "UNICEF", "OPEC", "LAN", "WAN", "GIS", "SWAT", "SWOT", "SCUBA", "LASER", "RADAR",
    "CAPTCHA", "VAT", "SMART", "AWOL", "BIOS", "CAD",
];

fn word(w: &str, first: bool, shouting: bool) -> String {
    let core = w.trim_matches(|c: char| !c.is_alphanumeric());
    let Some(at) = w.find(core).filter(|_| !core.is_empty()) else {
        return w.to_string();
    };
    let (before, after) = (&w[..at], &w[at + core.len()..]);
    let parts: Vec<String> = core
        .split('-')
        .filter(|p| !p.is_empty())
        .map(|p| initials(p, first, shouting))
        .collect();
    format!("{before}{}{after}", parts.join(" "))
}

fn initials(p: &str, first: bool, shouting: bool) -> String {
    // Dotted initials: "U.S.A", "a.m".
    let dots: Vec<&str> = p.split('.').collect();
    if dots.len() > 1 && dots.iter().all(|d| d.chars().count() == 1) {
        return dots.join(" ").to_uppercase();
    }
    // A name or number run together with dots or commas keeps its parts.
    if dots.len() > 1 {
        let v: Vec<String> = dots
            .iter()
            .filter(|d| !d.is_empty())
            .map(|d| initials(d, false, shouting))
            .collect();
        return v.join(" dot ");
    }
    let (stem, tail) = match p.find('\'') {
        Some(i) => p.split_at(i),
        None => (p, ""),
    };
    let caps = |s: &str| s.chars().all(char::is_uppercase);
    let n = stem.chars().count();
    if n == 1 {
        // "A" at the start of a sentence is the little word, and so is "I" always.
        return if (first && stem == "A") || stem == "I" {
            p.to_lowercase()
        } else {
            p.to_string()
        };
    }
    if stem.chars().all(char::is_alphabetic) && n <= 6 {
        // "PDFs", "CEO's"
        let (base, plural) = match stem.strip_suffix('s') {
            Some(b) if caps(b) && b.chars().count() > 1 => (b, true),
            _ => (stem, false),
        };
        if caps(base) {
            let spoken = shouting
                || LOUD_WORDS.contains(&base)
                || SPOKEN_INITIALS.contains(&base)
                || (base.len() >= 5 && base.chars().any(|c| "AEIOU".contains(c)));
            if !spoken {
                let mut l: Vec<String> = base.chars().map(String::from).collect();
                if let Some(z) = l.last_mut() {
                    z.push_str(if plural { "'s" } else { tail });
                }
                return l.join(" ");
            }
        }
    }
    p.to_string()
}

/// Lower-case the words, keep the letter names, and put the punctuation in order.
fn tidy(s: &str) -> String {
    let words: Vec<String> = s
        .split_whitespace()
        .map(|w| {
            let letters: String = w.chars().filter(|c| c.is_alphanumeric()).collect();
            let name = letters.chars().next().is_some_and(char::is_uppercase)
                && (letters.chars().count() == 1 || re!(r"^\W*\p{Lu}'s\W*$").is_match(w));
            // Camel case is still needed to find the words inside a name.
            let inner_caps = letters.chars().skip(1).any(char::is_uppercase)
                && letters.chars().any(char::is_lowercase);
            if name || inner_caps {
                w.to_string()
            } else {
                w.to_lowercase()
            }
        })
        .collect();
    let t = words.join(" ");
    let t = re!(r"\s+([,.!?:])").replace_all(&t, "$1");
    let t = re!(r"[,:]*([.!?])[,.!?:]*").replace_all(&t, "$1");
    let t = re!(r"[,:]{2,}").replace_all(&t, ",");
    let t = re!(r"([,.!?:])(\w)").replace_all(&t, "$1 $2");
    t.trim_start_matches([',', '.', '!', '?', ':', ' ', '-', '\''])
        .trim_end_matches([' ', ',', ':', '-'])
        .to_string()
}

/// Cut a very long sentence at a comma, or at a space when there is none.
fn shorten(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = s.trim();
    while rest.chars().count() > LONGEST {
        let end = rest.char_indices().nth(LONGEST).map_or(rest.len(), |c| c.0);
        let head = &rest[..end];
        let cut = head
            .rfind([',', ':'])
            .filter(|i| *i > end / 3)
            .map(|i| i + 1)
            .or_else(|| head.rfind(' '))
            .unwrap_or(end);
        out.push(rest[..cut].trim_end_matches([',', ':', ' ']).to_string());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(cases: &[(&str, &str)]) {
        let bad: Vec<String> = cases
            .iter()
            .filter_map(|(i, want)| {
                let got = expand(i);
                (got != *want).then(|| format!("\n  {i:?}\n    want {want:?}\n    got  {got:?}"))
            })
            .collect();
        assert!(bad.is_empty(), "{}", bad.concat());
    }

    #[test]
    fn numbers() {
        all(&[
            ("You have 3 files.", "you have three files."),
            (
                "It costs 1,500 in total",
                "it costs one thousand five hundred in total",
            ),
            ("About 3.14 of it", "about three point one four of it"),
            ("It is -5 outside", "it is minus five outside"),
            ("In 2026 we grow", "in twenty twenty six we grow"),
            (
                "There are 1500 rows",
                "there are one thousand five hundred rows",
            ),
            ("The 21st try", "the twenty first try"),
            ("Up 12.5% today", "up twelve point five percent today"),
            ("Pages 10-15", "pages ten to fifteen"),
            ("Ticket #42 is due", "ticket number forty two is due"),
            ("Add 1/2 cup", "add one half cup"),
            ("Step 3/7", "step three out of seven"),
            ("Open 24/7", "open twenty four seven"),
            ("The 1990s", "the nineteen nineties"),
            ("Room 101, floor 2", "room one hundred and one, floor two"),
            (
                "Version 2.0.4 is out",
                "version two point zero point four is out",
            ),
            ("v3 is ready", "version three is ready"),
            ("10k followers", "ten thousand followers"),
            (
                "Call 0917 555 0123.",
                "call zero nine one seven, five five five, zero one two three.",
            ),
            (
                "Call +1 555 010 9999",
                "call plus one, five five five, zero one zero, nine nine nine nine",
            ),
        ]);
    }

    #[test]
    fn times_and_dates() {
        all(&[
            (
                "Your call is at 8:30 PM.",
                "your call is at eight thirty P M.",
            ),
            ("At 8:05 a.m. we start", "at eight oh five A M. we start"),
            ("Meet at 9am", "meet at nine A M"),
            ("Meet at 9:00", "meet at nine o'clock"),
            ("Meet at 14:45", "meet at fourteen forty five"),
            (
                "From 9:00 to 17:00",
                "from nine o'clock to seventeen hundred",
            ),
            (
                "Due 2026-12-26.",
                "due december twenty sixth twenty twenty six.",
            ),
            (
                "Due 12/26/2026",
                "due december twenty sixth twenty twenty six",
            ),
            (
                "Due 26/12/2026",
                "due december twenty sixth twenty twenty six",
            ),
            ("Due Dec 26", "due december twenty sixth"),
            (
                "On Fri, Jan. 2, 2026",
                "on friday, january second twenty twenty six",
            ),
            ("On 3 March we meet", "on the third of march we meet"),
            ("Since June 2024.", "since june twenty twenty four."),
            ("You may 2 times", "you may two times"),
            (
                "2026-01-05T09:30:00Z",
                "january fifth twenty twenty six at nine thirty",
            ),
            ("Dec 26-28", "december twenty sixth to twenty eighth"),
        ]);
    }

    #[test]
    fn money_and_units() {
        all(&[
            (
                "Pay PHP 1,500 now",
                "pay one thousand five hundred pesos now",
            ),
            (
                "Pay \u{20b1}1,500.50",
                "pay one thousand five hundred pesos and fifty centavos",
            ),
            ("It is $1.", "it is one dollar."),
            (
                "It is $19.99",
                "it is nineteen dollars and ninety nine cents",
            ),
            ("It is $0.50", "it is fifty cents"),
            (
                "Raised $1.2M last year",
                "raised one point two million dollars last year",
            ),
            ("Raised $3 million", "raised three million dollars"),
            ("\u{20ac}20 or \u{a3}5", "twenty euros or five pounds"),
            ("1,500 PHP", "one thousand five hundred pesos"),
            ("USD 20, please", "twenty U S dollars, please"),
            ("A 5 km run", "a five kilometres run"),
            ("It weighs 1 kg", "it weighs one kilogram"),
            (
                "350MB left of 2 GB",
                "three hundred and fifty megabytes left of two gigabytes",
            ),
            ("It is 31\u{b0}C", "it is thirty one degrees celsius"),
            ("Wait 30 mins", "wait thirty minutes"),
            ("In 250ms", "in two hundred and fifty milliseconds"),
            ("80 km/h", "eighty kilometres an hour"),
        ]);
    }

    #[test]
    fn letters_and_names() {
        all(&[
            ("The QPR design", "the Q P R design"),
            ("Send the PDFs", "send the P D F's"),
            ("The CEO's note", "the C E O's note"),
            ("An MP4 file", "an M P four file"),
            ("The U.S. team", "the U S. team"),
            ("Your AI plan", "your A I plan"),
            ("OK, done", "ok, done"),
            ("NASA called", "nasa called"),
            ("A client called", "a client called"),
            ("Plan A is best", "plan A is best"),
            ("I think I can", "i think i can"),
            ("STOP THAT NOW", "stop that now"),
            ("The OpenDoor app", "the OpenDoor app"),
            ("Read & reply", "read and reply"),
            ("Yes/no", "yes slash no"),
            ("Fast, e.g. today", "fast, for example, today"),
            ("a well-known name", "a well known name"),
            ("It works \u{2014} finally", "it works, finally"),
            ("He said \u{201c}hello\u{201d}.", "he said hello."),
            ("COVID-19", "covid nineteen"),
        ]);
    }

    #[test]
    fn addresses() {
        all(&[
            (
                "Mail jane.doe@example.com now",
                "mail jane dot doe at example dot com now",
            ),
            (
                "See https://www.example.com/help?x=1.",
                "see example dot com slash help.",
            ),
            (
                "See https://example.com/a/very/long/path/that/nobody/wants",
                "see example dot com",
            ),
            ("Open example.ph", "open example dot ph"),
            ("Saved report_v2.pdf", "saved report version two dot P D F"),
            ("Saved /tmp/out/photo-1.jpg", "saved photo one dot J peg"),
        ]);
    }

    #[test]
    fn markdown_code_and_emoji_are_not_read() {
        let t = "# Title\n\n**Bold** and `code` and [a link](https://example.com/x).\n\n```rust\nfn main() {}\n```\n- first item\n- [x] second item\n\n---\n1. One thing \u{1f600}\n\n| Name | Due |\n|---|---|\n| Logo | Friday |\n> quoted <b>text</b>";
        assert_eq!(
            sentences(t, &[]),
            [
                "title",
                "bold and code and a link.",
                "first item",
                "second item",
                "one, one thing",
                "name, due",
                "logo, friday",
                "quoted text",
            ]
        );
        assert!(sentences("```\nlet x = 1;\n```", &[]).is_empty());
        assert!(sentences("\u{1f44d}\u{1f3fd} \u{2705}", &[]).is_empty());
        assert!(sentences("  \n ", &[]).is_empty());
        assert_eq!(
            sentences("snake_case_name stays", &[]),
            ["snake case name stays"]
        );
    }

    #[test]
    fn sentence_ends() {
        assert_eq!(
            split(
                "Hello. It is 3.5 now! Dr. Smith agrees? Yes... See e.g. this. At 5 p.m. we go. Ask J. Smith. No. 5 wins."
            ),
            [
                "Hello.",
                "It is 3.5 now!",
                "Dr. Smith agrees?",
                "Yes...",
                "See e.g. this.",
                "At 5 p.m. we go.",
                "Ask J. Smith.",
                "No. 5 wins.",
            ]
        );
        assert_eq!(split("One\nTwo\n\nThree"), ["One", "Two", "Three"]);
        assert_eq!(
            split("He said \"go.\" Then left."),
            ["He said \"go.\"", "Then left."]
        );
    }

    #[test]
    fn long_sentences_are_cut_and_nothing_is_lost() {
        let long = format!("{} word", "alpha beta gamma, delta ".repeat(30));
        let parts = sentences(&long, &[]);
        assert!(parts.len() > 2 && parts.iter().all(|p| p.chars().count() <= LONGEST));
        let count = |s: &str| s.split_whitespace().count();
        assert_eq!(parts.iter().map(|p| count(p)).sum::<usize>(), count(&long));
        assert_eq!(sentences(&"x".repeat(1000), &[]).concat().len(), 1000);
    }

    #[test]
    fn the_persons_list_wins() {
        let list = [
            ("QPR".into(), "luxury team".into()),
            ("Zorb".into(), "zorbee".into()),
        ];
        assert_eq!(
            sentences("QPR QPR, zorb and Zorbing.", &list),
            ["luxury team luxury team, zorbee and zorbing."]
        );
    }

    #[test]
    fn strange_input_never_panics() {
        for s in [
            "\u{202e}\u{0}\u{1}",
            "$",
            "$,",
            "1,,,2",
            "99/99/9999",
            "0000-00-00",
            "%%%",
            "'''",
            "-",
            "#",
            "\u{4f60}\u{597d}",
            "a.b.c.d",
            "http://",
            "@",
            "12:99",
            "31\u{b0}",
            "\u{e9}\u{e9}",
            "+",
            "()",
            "9".repeat(400).as_str(),
            "$99999999999999999999999.999",
            "Dec 99",
            "1/0",
        ] {
            let _ = sentences(s, &[]);
        }
    }
}
