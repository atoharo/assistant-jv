//! Read-only calendars from a private iCal (.ics) address: time zones, all-day events, simple
//! repeats with exceptions, cancelled and moved occurrences.

use crate::guard::clean;
use anyhow::{Result, bail};
use chrono::{DateTime, Days, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use std::collections::HashMap;

const MAX_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub place: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    Date(NaiveDate),
    At(NaiveDateTime, Tz),
}

/// Local time to an instant. A time that is skipped by summer time moves one hour later; one
/// that happens twice means the first.
pub fn instant(t: NaiveDateTime, tz: Tz) -> DateTime<Utc> {
    tz.from_local_datetime(&t)
        .earliest()
        .or_else(|| tz.from_local_datetime(&(t + Duration::hours(1))).earliest())
        .map_or_else(|| Utc.from_utc_datetime(&t), |d| d.with_timezone(&Utc))
}

pub fn midnight(d: NaiveDate, tz: Tz) -> DateTime<Utc> {
    instant(d.and_time(NaiveTime::MIN), tz)
}

impl When {
    fn utc(self, local: Tz) -> DateTime<Utc> {
        match self {
            When::Date(d) => midnight(d, local),
            When::At(t, tz) => instant(t, tz),
        }
    }
    /// Does this exception mean the occurrence that starts at `o`?
    fn same(self, o: When) -> bool {
        match (self, o) {
            (When::Date(a), When::Date(b)) => a == b,
            (When::Date(a), When::At(b, _)) | (When::At(b, _), When::Date(a)) => a == b.date(),
            (When::At(a, x), When::At(b, y)) => instant(a, x) == instant(b, y),
        }
    }
    fn plus(self, d: Duration) -> When {
        match self {
            When::Date(x) => When::Date(x + d),
            When::At(t, tz) => {
                let e = (instant(t, tz) + d).with_timezone(&tz);
                When::At(e.naive_local(), tz)
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    uid: String,
    title: String,
    place: String,
    cancelled: bool,
    start: When,
    length: Duration,
    rule: Option<String>,
    more: Vec<When>,
    except: Vec<When>,
    /// Set on a changed occurrence of a repeating event: the original start.
    replaces: Option<When>,
}

#[derive(Debug, Clone, Default)]
pub struct Calendar {
    entries: Vec<Entry>,
    /// Events that could not be understood: their day, or `None` if it may be any day. They are
    /// counted for the days they concern, so that nothing is hidden.
    unreadable: Vec<Option<NaiveDate>>,
}

struct Line<'a> {
    name: String,
    params: Vec<(String, String)>,
    value: &'a str,
}

fn split_line(l: &str) -> Option<Line<'_>> {
    let (mut quoted, mut colon) = (false, None);
    let mut cuts = vec![];
    for (i, c) in l.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => cuts.push(i),
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    cuts.push(colon);
    let name = l[..cuts[0]].to_ascii_uppercase();
    let params = cuts
        .windows(2)
        .filter_map(|w| l[w[0] + 1..w[1]].split_once('='))
        .map(|(k, v)| (k.to_ascii_uppercase(), v.trim_matches('"').to_string()))
        .collect();
    Some(Line {
        name,
        params,
        value: l[colon + 1..].trim(),
    })
}

impl Line<'_> {
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|p| p.0 == k).map(|p| p.1.as_str())
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n' | 'N') => out.push(' '),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    clean(&out, 200)
}

type Zones = HashMap<String, Tz>;

fn parse_when(v: &str, tzid: Option<&str>, zones: &Zones, floating: Tz) -> Option<When> {
    let v = v.trim();
    if v.len() == 8 {
        return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(When::Date);
    }
    let (t, utc) = match v.strip_suffix('Z') {
        Some(t) => (t, true),
        None => (v, false),
    };
    let t = NaiveDateTime::parse_from_str(t, "%Y%m%dT%H%M%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&format!("{t}00"), "%Y%m%dT%H%M%S"))
        .ok()?;
    let tz = match tzid {
        _ if utc => Tz::UTC,
        // A zone nobody knows: better no event than one at a wrong hour.
        Some(id) => zones.get(id).copied().or_else(|| zone(id))?,
        None => floating,
    };
    Some(When::At(t, tz))
}

fn parse_duration(v: &str) -> Option<Duration> {
    let v = v.trim();
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let mut n: i64 = 0;
    let mut secs: i64 = 0;
    for c in v.strip_prefix('P')?.chars() {
        let unit = match c {
            '0'..='9' => {
                n = n.checked_mul(10)?.checked_add(c as i64 - '0' as i64)?;
                continue;
            }
            'T' => continue,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        secs = secs.checked_add(n.checked_mul(unit)?)?;
        n = 0;
    }
    (!neg && secs < 86_400 * 3660).then(|| Duration::seconds(secs))
}

/// One property block while it is being read.
#[derive(Default)]
struct Raw {
    lines: Vec<(String, Option<String>, String)>,
}
impl Raw {
    fn get(&self, k: &str) -> Option<(&str, Option<&str>)> {
        self.lines
            .iter()
            .find(|l| l.0 == k)
            .map(|l| (l.2.as_str(), l.1.as_deref()))
    }
    fn list(&self, k: &str, zones: &Zones, fl: Tz) -> Vec<When> {
        self.lines
            .iter()
            .filter(|l| l.0 == k)
            .flat_map(|l| {
                l.2.split(',')
                    .filter_map(|v| {
                        parse_when(v.split('/').next().unwrap_or(v), l.1.as_deref(), zones, fl)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

impl Calendar {
    pub fn parse(text: &str, local: Tz) -> Result<Self> {
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if !text
            .get(..15)
            .is_some_and(|h| h.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
        {
            bail!(
                "That address did not give me a calendar. Please copy the secret iCal address from your calendar's settings again."
            );
        }
        let mut lines: Vec<String> = vec![];
        for l in text.lines() {
            match (l.strip_prefix([' ', '\t']), lines.last_mut()) {
                (Some(rest), Some(prev)) => prev.push_str(rest),
                _ => lines.push(l.to_string()),
            }
        }
        let mut floating = local;
        let mut zones = Zones::new();
        let mut raws: Vec<Raw> = vec![];
        let mut path: Vec<String> = vec![];
        let mut raw = Raw::default();
        let (mut tzid, mut offset) = (None::<String>, None::<String>);
        for l in &lines {
            let Some(l) = split_line(l) else { continue };
            match l.name.as_str() {
                "BEGIN" => {
                    let v = l.value.to_ascii_uppercase();
                    match v.as_str() {
                        "VEVENT" => raw = Raw::default(),
                        "VTIMEZONE" => (tzid, offset) = (None, None),
                        _ => {}
                    }
                    path.push(v);
                }
                "END" => match path.pop().as_deref() {
                    Some("VEVENT") => {
                        if raws.len() >= MAX_ENTRIES {
                            bail!("That calendar is too large for me to read.");
                        }
                        raws.push(std::mem::take(&mut raw));
                    }
                    Some("VTIMEZONE") => {
                        if let Some(id) = tzid.take()
                            && let Some(z) = zone(&id).or_else(|| fixed(offset.take().as_deref()?))
                        {
                            zones.insert(id, z);
                        }
                    }
                    _ => {}
                },
                _ => match path.last().map(String::as_str) {
                    Some("VEVENT") => raw.lines.push((
                        l.name.clone(),
                        l.param("TZID").map(String::from),
                        l.value.to_string(),
                    )),
                    Some("VTIMEZONE") if l.name == "TZID" => tzid = Some(l.value.to_string()),
                    Some("STANDARD") if l.name == "TZOFFSETTO" => {
                        offset = Some(l.value.to_string())
                    }
                    Some("VCALENDAR") if l.name == "X-WR-TIMEZONE" => {
                        floating = zone(l.value).unwrap_or(local)
                    }
                    _ => {}
                },
            }
        }
        let mut cal = Calendar::default();
        for r in raws {
            match Self::entry(&r, &zones, floating) {
                Some(e) => cal.entries.push(e),
                None => cal.unreadable.push(
                    r.get("DTSTART")
                        .filter(|_| r.get("RRULE").is_none())
                        .and_then(|x| NaiveDate::parse_from_str(x.0.get(..8)?, "%Y%m%d").ok()),
                ),
            }
        }
        Ok(cal)
    }

    fn entry(r: &Raw, zones: &Zones, fl: Tz) -> Option<Entry> {
        let when = |k: &str| r.get(k).map(|(v, z)| parse_when(v, z, zones, fl));
        let start = when("DTSTART")??;
        let length = match (when("DTEND"), r.get("DURATION")) {
            (Some(end), _) => end?.utc(Tz::UTC) - start.utc(Tz::UTC),
            (None, Some((d, _))) => parse_duration(d)?,
            (None, None) if matches!(start, When::Date(_)) => Duration::days(1),
            _ => Duration::zero(),
        };
        Some(Entry {
            uid: r.get("UID").map(|x| x.0.to_string()).unwrap_or_default(),
            title: r
                .get("SUMMARY")
                .map(|x| unescape(x.0))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Busy".into()),
            place: r.get("LOCATION").map(|x| unescape(x.0)).unwrap_or_default(),
            cancelled: r
                .get("STATUS")
                .is_some_and(|x| x.0.eq_ignore_ascii_case("CANCELLED")),
            start,
            length: length.max(Duration::zero()),
            rule: r.get("RRULE").map(|x| x.0.to_ascii_uppercase()),
            more: r.list("RDATE", zones, fl),
            except: r.list("EXDATE", zones, fl),
            replaces: match when("RECURRENCE-ID") {
                Some(w) => Some(w?),
                None => None,
            },
        })
    }

    /// Everything that touches `from..to`, earliest first, and how many events could not be read.
    pub fn between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        local: Tz,
    ) -> (Vec<Event>, usize) {
        let mut replaced: HashMap<&str, Vec<When>> = HashMap::new();
        for e in &self.entries {
            if let Some(r) = e.replaces {
                replaced.entry(&e.uid).or_default().push(r);
            }
        }
        let started = std::time::Instant::now();
        let days = (from - Duration::days(1)).date_naive()..=(to + Duration::days(1)).date_naive();
        let mut unreadable = self
            .unreadable
            .iter()
            .filter(|d| d.is_none_or(|d| days.contains(&d)))
            .count();
        let mut out = vec![];
        for e in self.entries.iter().filter(|e| !e.cancelled) {
            let mut starts = vec![e.start];
            if e.replaces.is_none() {
                if let Some(rule) = &e.rule {
                    // A damaged or hostile file must not keep the computer busy.
                    let found = (started.elapsed().as_secs() < 5)
                        .then(|| occurrences(e, rule, from, to))
                        .flatten();
                    match found {
                        Some(o) => starts = o,
                        None => unreadable += 1,
                    }
                }
                starts.extend(&e.more);
                let gone = replaced.get(e.uid.as_str());
                starts.retain(|s| {
                    !e.except.iter().any(|x| x.same(*s))
                        && !gone.is_some_and(|g| g.iter().any(|x| x.same(*s)))
                });
            }
            for s in starts {
                let (start, end) = (s.utc(local), s.plus(e.length).utc(local));
                if start < to && (end > from || (start == end && start >= from)) {
                    out.push(Event {
                        uid: e.uid.clone(),
                        title: e.title.clone(),
                        place: e.place.clone(),
                        start,
                        end,
                        all_day: matches!(s, When::Date(_)),
                    });
                }
            }
        }
        out.sort_by(|a, b| (a.start, &a.title, &a.uid).cmp(&(b.start, &b.title, &b.uid)));
        out.dedup_by(|a, b| a.start == b.start && a.uid == b.uid && a.title == b.title);
        (out, unreadable)
    }
}

fn occurrences(e: &Entry, rule: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Option<Vec<When>> {
    let (first, tz) = match e.start {
        When::Date(d) => (d.and_time(NaiveTime::MIN), Tz::UTC),
        When::At(t, tz) => (t, tz),
    };
    // All-day repeats are counted in UTC; one day of room on both sides covers every zone.
    let day = Duration::days(1);
    let (from, to) = (from - e.length - day, to + day);
    let mut parts = vec![];
    for p in rule.split(';').filter(|p| !p.trim().is_empty()) {
        let (k, v) = p.split_once('=')?;
        match k {
            "FREQ" if matches!(v, "SECONDLY" | "MINUTELY") => return None,
            "UNTIL" => {
                let until = match parse_when(v, None, &Zones::new(), tz)? {
                    When::Date(d) => instant(d.and_hms_opt(23, 59, 59)?, tz),
                    When::At(t, z) => instant(t, z),
                };
                if until < from {
                    return Some(vec![]);
                }
                parts.push(format!("UNTIL={}", until.format("%Y%m%dT%H%M%SZ")));
            }
            _ => parts.push(p.to_string()),
        }
    }
    let start = if tz == Tz::UTC {
        format!("DTSTART:{}Z", first.format("%Y%m%dT%H%M%S"))
    } else {
        format!(
            "DTSTART;TZID={}:{}",
            tz.name(),
            first.format("%Y%m%dT%H%M%S")
        )
    };
    let set: rrule::RRuleSet = format!("{start}\nRRULE:{}", parts.join(";")).parse().ok()?;
    let res = set
        .after(from.with_timezone(&rrule::Tz::UTC))
        .before(to.with_timezone(&rrule::Tz::UTC))
        .all(2000);
    Some(
        res.dates
            .into_iter()
            .map(|d| match e.start {
                When::Date(_) => When::Date(d.with_timezone(&Utc).date_naive()),
                When::At(..) => When::At(d.with_timezone(&tz).naive_local(), tz),
            })
            .collect(),
    )
}

/// The person's own time zone.
pub fn local_zone() -> Tz {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|n| n.parse().ok())
        .or_else(|| fixed(&chrono::Local::now().format("%z").to_string()))
        .unwrap_or(Tz::UTC)
}

/// `+0800` → a zone with that fixed offset.
fn fixed(offset: &str) -> Option<Tz> {
    let v: i32 = offset.trim().parse().ok()?;
    let v = if v.abs() > 9999 { v / 100 } else { v };
    match v {
        530 => Some(Tz::Asia__Kolkata),
        545 => Some(Tz::Asia__Kathmandu),
        930 => Some(Tz::Australia__Darwin),
        330 => Some(Tz::Asia__Tehran),
        430 => Some(Tz::Asia__Kabul),
        630 => Some(Tz::Asia__Yangon),
        0 => Some(Tz::UTC),
        // The names count the other way round: Etc/GMT-8 is eight hours ahead.
        v if v % 100 == 0 => format!("Etc/GMT{:+}", -v / 100).parse().ok(),
        _ => None,
    }
}

/// An IANA name, a prefixed one (`/x/y/Europe/London`) or a Windows name as Outlook writes it.
fn zone(id: &str) -> Option<Tz> {
    let id = id.trim().trim_matches('"');
    if let Ok(z) = id.parse() {
        return Some(z);
    }
    let parts: Vec<&str> = id.split('/').collect();
    for n in [3, 2] {
        if parts.len() > n
            && let Ok(z) = parts[parts.len() - n..].join("/").parse()
        {
            return Some(z);
        }
    }
    WINDOWS_ZONES
        .iter()
        .find(|(w, _)| w.eq_ignore_ascii_case(id))
        .and_then(|(_, z)| z.parse().ok())
}

/// Windows zone names and their main IANA zone (Unicode CLDR `windowsZones`).
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("UTC-11", "Etc/GMT+11"),
    ("Aleutian Standard Time", "America/Adak"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Marquesas Standard Time", "Pacific/Marquesas"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("UTC-09", "Etc/GMT+9"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("UTC-08", "Etc/GMT+8"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("Mountain Standard Time", "America/Denver"),
    ("Yukon Standard Time", "America/Whitehorse"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Central Standard Time", "America/Chicago"),
    ("Easter Island Standard Time", "Pacific/Easter"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Canada Central Standard Time", "America/Regina"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("Eastern Standard Time (Mexico)", "America/Cancun"),
    ("Eastern Standard Time", "America/New_York"),
    ("Haiti Standard Time", "America/Port-au-Prince"),
    ("Cuba Standard Time", "America/Havana"),
    ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
    ("Turks And Caicos Standard Time", "America/Grand_Turk"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("Tocantins Standard Time", "America/Araguaina"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
    ("Greenland Standard Time", "America/Nuuk"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("Magallanes Standard Time", "America/Punta_Arenas"),
    ("Saint Pierre Standard Time", "America/Miquelon"),
    ("Bahia Standard Time", "America/Bahia"),
    ("UTC-02", "Etc/GMT+2"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    ("UTC", "Etc/UTC"),
    ("Coordinated Universal Time", "Etc/UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Sao Tome Standard Time", "Africa/Sao_Tome"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("West Bank Standard Time", "Asia/Hebron"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("South Sudan Standard Time", "Africa/Juba"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Sudan Standard Time", "Africa/Khartoum"),
    ("Libya Standard Time", "Africa/Tripoli"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    ("Volgograd Standard Time", "Europe/Volgograd"),
    ("Iran Standard Time", "Asia/Tehran"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Astrakhan Standard Time", "Europe/Astrakhan"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Russia Time Zone 3", "Europe/Samara"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Saratov Standard Time", "Europe/Saratov"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Caucasus Standard Time", "Asia/Yerevan"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("Qyzylorda Standard Time", "Asia/Qyzylorda"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("India Standard Time", "Asia/Kolkata"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Nepal Standard Time", "Asia/Kathmandu"),
    ("Central Asia Standard Time", "Asia/Bishkek"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Omsk Standard Time", "Asia/Omsk"),
    ("Myanmar Standard Time", "Asia/Yangon"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Altai Standard Time", "Asia/Barnaul"),
    ("W. Mongolia Standard Time", "Asia/Hovd"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("Tomsk Standard Time", "Asia/Tomsk"),
    ("China Standard Time", "Asia/Shanghai"),
    ("North Asia East Standard Time", "Asia/Irkutsk"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Malay Peninsula Standard Time", "Asia/Singapore"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("Aus Central W. Standard Time", "Australia/Eucla"),
    ("Transbaikal Standard Time", "Asia/Chita"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("North Korea Standard Time", "Asia/Pyongyang"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("Lord Howe Standard Time", "Australia/Lord_Howe"),
    ("Bougainville Standard Time", "Pacific/Bougainville"),
    ("Russia Time Zone 10", "Asia/Srednekolymsk"),
    ("Magadan Standard Time", "Asia/Magadan"),
    ("Norfolk Standard Time", "Pacific/Norfolk"),
    ("Sakhalin Standard Time", "Asia/Sakhalin"),
    ("Central Pacific Standard Time", "Pacific/Guadalcanal"),
    ("Russia Time Zone 11", "Asia/Kamchatka"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("UTC+12", "Etc/GMT-12"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("Chatham Islands Standard Time", "Pacific/Chatham"),
    ("UTC+13", "Etc/GMT-13"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("Samoa Standard Time", "Pacific/Apia"),
    ("Line Islands Standard Time", "Pacific/Kiritimati"),
];

/// The first and last instant of the day that `now` is in.
pub fn day_of(now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let d = now.with_timezone(&tz).date_naive();
    (
        midnight(d, tz),
        midnight(d.checked_add_days(Days::new(1)).unwrap_or(d), tz),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MNL: Tz = Tz::Asia__Manila;

    fn cal(body: &str) -> Calendar {
        Calendar::parse(
            &format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}\r\nEND:VCALENDAR\r\n"),
            MNL,
        )
        .unwrap()
    }
    fn ev(body: &str) -> String {
        format!("BEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Call\r\n{body}\r\nEND:VEVENT")
    }
    fn on(c: &Calendar, day: &str) -> Vec<String> {
        let d: NaiveDate = day.parse().unwrap();
        c.between(midnight(d, MNL), midnight(d + Days::new(1), MNL), MNL)
            .0
            .iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e.start.with_timezone(&MNL).format("%m-%d %H:%M"),
                    e.title
                )
            })
            .collect()
    }

    #[test]
    fn every_windows_name_is_a_real_zone() {
        for (w, z) in WINDOWS_ZONES {
            assert!(z.parse::<Tz>().is_ok(), "{w} {z}");
        }
    }

    #[test]
    fn zones_utc_floating_windows_and_folded_text() {
        let c = cal(&[
            ev("DTSTART:20261226T013000Z\r\nDTEND:20261226T020000Z"),
            ev("DTSTART;TZID=America/New_York:20261225T210000")
                .replace("Call", "New\r\n  York\\, late"),
            ev("DTSTART;TZID=\"Singapore Standard Time\":20261226T110000")
                .replace("Call", "Outlook"),
            ev("DTSTART:20261226T120000").replace("Call", "Floating"),
            ev("DTSTART;TZID=Nowhere/Land:20261226T130000").replace("Call", "Lost"),
        ]
        .join("\r\n"));
        assert_eq!(
            on(&c, "2026-12-26"),
            [
                "12-26 09:30 Call",
                "12-26 10:00 New York, late",
                "12-26 11:00 Outlook",
                "12-26 12:00 Floating"
            ]
        );
        let bad = |d: &str| {
            let d: NaiveDate = d.parse().unwrap();
            c.between(midnight(d, MNL), midnight(d + Days::new(1), MNL), MNL)
                .1
        };
        assert_eq!((bad("2026-12-26"), bad("2027-02-01")), (1, 0));
    }

    #[test]
    fn a_private_zone_uses_its_own_offset() {
        let c = cal(&format!(
            "BEGIN:VTIMEZONE\r\nTZID:My Zone\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0900\r\nTZOFFSETTO:+0900\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n{}",
            ev("DTSTART;TZID=My Zone:20261226T100000")
        ));
        assert_eq!(on(&c, "2026-12-26"), ["12-26 09:00 Call"]);
    }

    #[test]
    fn all_day_and_several_days() {
        let c = cal(&ev(
            "DTSTART;VALUE=DATE:20261226\r\nDTEND;VALUE=DATE:20261228",
        ));
        assert!(on(&c, "2026-12-25").is_empty());
        assert_eq!(on(&c, "2026-12-26").len(), 1);
        assert_eq!(on(&c, "2026-12-27").len(), 1);
        assert!(on(&c, "2026-12-28").is_empty());
        let yearly = cal(&ev("DTSTART;VALUE=DATE:20200301\r\nRRULE:FREQ=YEARLY"));
        assert_eq!(on(&yearly, "2027-03-01").len(), 1);
        assert!(on(&yearly, "2027-02-28").is_empty());
    }

    #[test]
    fn weekly_with_exception_moved_and_cancelled_occurrences() {
        let body = [
            ev("DTSTART;TZID=Asia/Manila:20261204T090000\r\nDTEND;TZID=Asia/Manila:20261204T093000\r\nRRULE:FREQ=WEEKLY;BYDAY=FR;UNTIL=20270115\r\nEXDATE;TZID=Asia/Manila:20261211T090000"),
            // The 18th was moved to Saturday, the 25th was cancelled.
            ev("RECURRENCE-ID;TZID=Asia/Manila:20261218T090000\r\nDTSTART;TZID=Asia/Manila:20261219T140000").replace("Call", "Moved"),
            ev("RECURRENCE-ID:20261225T010000Z\r\nSTATUS:CANCELLED\r\nDTSTART;TZID=Asia/Manila:20261225T090000"),
        ]
        .join("\r\n");
        let c = cal(&body);
        assert_eq!(on(&c, "2026-12-04"), ["12-04 09:00 Call"]);
        assert!(on(&c, "2026-12-11").is_empty());
        assert!(on(&c, "2026-12-18").is_empty());
        assert_eq!(on(&c, "2026-12-19"), ["12-19 14:00 Moved"]);
        assert!(on(&c, "2026-12-25").is_empty());
        assert_eq!(on(&c, "2027-01-15").len(), 1);
        assert!(on(&c, "2027-01-22").is_empty());
    }

    #[test]
    fn repeats_keep_their_local_hour_over_summer_time() {
        let c = cal(&ev(
            "DTSTART;TZID=America/New_York:20261001T090000\r\nRRULE:FREQ=DAILY",
        ));
        assert_eq!(on(&c, "2026-10-30"), ["10-30 21:00 Call"]);
        assert_eq!(on(&c, "2026-11-03"), ["11-03 22:00 Call"]);
    }

    #[test]
    fn count_is_counted_from_the_first_and_cancelled_events_are_gone() {
        let c = cal(&ev(
            "DTSTART:20261220T010000Z\r\nDURATION:PT1H\r\nRRULE:FREQ=DAILY;COUNT=3",
        ));
        assert_eq!(on(&c, "2026-12-22").len(), 1);
        assert!(on(&c, "2026-12-23").is_empty());
        let c = cal(&ev("DTSTART:20261226T010000Z\r\nSTATUS:CANCELLED"));
        assert!(on(&c, "2026-12-26").is_empty());
    }

    #[test]
    fn hostile_and_broken_rules_are_counted_not_hidden() {
        for r in ["FREQ=SECONDLY", "FREQ=NEVER", "nonsense"] {
            let c = cal(&ev(&format!("DTSTART:20200101T000000Z\r\nRRULE:{r}")));
            let d: NaiveDate = "2026-12-26".parse().unwrap();
            let (found, bad) = c.between(midnight(d, MNL), midnight(d + Days::new(1), MNL), MNL);
            assert!(found.is_empty() && bad == 1, "{r}");
        }
        assert!(Calendar::parse("<html>sign in</html>", MNL).is_err());
        assert!(Calendar::parse("", MNL).is_err());
    }
}
