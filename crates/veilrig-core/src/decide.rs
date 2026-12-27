//! A fast "decision" step for bounded questions that should not need the big planning model.
//!
//! The one question with a real consumer today is **is this overheard speech addressed to the
//! assistant?** (`voice.ignore_unaddressed`). Two deciders answer it:
//!
//! * [`HeuristicDecider`]: offline, instant, rule based. Always available.
//! * [`ModelDecider`]: asks any [`ModelProvider`] (ideally a small, fast model) to call an
//!   `answer` tool, under a hard timeout, and falls back to the heuristic on a timeout, an error
//!   or an answer it cannot read. It can only ever make the heuristic better informed; it never
//!   blocks the voice loop for longer than its timeout.

use crate::audio::{is_noise, parse_command};
use crate::geometry::Point;
use crate::grammar::{InstantMemory, parse_instant};
use crate::model::{ContentBlock, Message, ModelProvider, ModelRequest, ToolSpec};
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// Cannot tell. Callers treat this as "yes": ignoring someone who did mean it is worse than
    /// acting on a stray remark.
    Unsure,
}

impl Answer {
    /// Should the utterance be acted on?
    pub fn is_addressed(self) -> bool {
        self != Answer::No
    }
}

#[async_trait]
pub trait Decider: Send + Sync {
    fn name(&self) -> &str;
    /// Was `text`, just heard by the microphone, meant for the assistant?
    async fn addressed_to_me(&self, text: &str) -> Answer;
}

const REQUEST_OPENERS: &[&str] = &[
    "please",
    "can you",
    "could you",
    "would you",
    "will you",
    "i want you to",
    "i need you to",
    "i would like you to",
    "i'd like you to",
    "let's",
    "lets",
    "go ahead",
];

const IMPERATIVES: &[&str] = &[
    "open",
    "close",
    "click",
    "double",
    "right",
    "type",
    "write",
    "press",
    "hit",
    "scroll",
    "search",
    "find",
    "go",
    "navigate",
    "show",
    "take",
    "switch",
    "select",
    "copy",
    "paste",
    "delete",
    "remove",
    "send",
    "reply",
    "forward",
    "create",
    "make",
    "add",
    "start",
    "stop",
    "run",
    "launch",
    "play",
    "pause",
    "download",
    "save",
    "rename",
    "move",
    "drag",
    "fill",
    "log",
    "sign",
    "check",
    "read",
    "look",
    "zoom",
    "refresh",
    "reload",
    "tell",
    "give",
    "set",
    "turn",
    "enable",
    "disable",
    "install",
    "update",
    "compose",
    "schedule",
    "book",
    "order",
    "increase",
    "decrease",
    "mute",
    "unmute",
    "maximize",
    "minimize",
    "undo",
    "redo",
    "bring",
    "put",
    "pull",
    "fetch",
    "get",
    "list",
    "summarize",
    "translate",
    "calculate",
    "compute",
];

const CONVERSATION: &[&str] = &[
    "yeah", "yes", "yep", "nope", "no", "okay", "ok", "hmm", "uh", "um", "so", "well", "anyway",
    "right", "sure", "thanks", "thank", "lol", "haha", "oh", "ah", "wow", "i think", "i told",
    "i was", "i said", "he", "she", "they", "we", "you know", "that's", "it's", "what a", "nice",
    "great", "cool", "really",
];

/// Rule-based judge of whether speech is addressed to the assistant.
#[derive(Debug, Clone)]
pub struct HeuristicDecider {
    wake_words: Vec<String>,
}

impl HeuristicDecider {
    pub fn new(wake_words: Vec<String>) -> Self {
        Self {
            wake_words: wake_words.into_iter().map(|w| w.to_lowercase()).collect(),
        }
    }

    pub fn judge(&self, text: &str) -> Answer {
        let lower = text.to_lowercase();
        let words: Vec<String> = lower
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        if words.is_empty() {
            return Answer::No;
        }
        let joined = words.join(" ");
        // Called by name. Speech recognizers split a made-up name ("veil rig"), so two
        // neighbouring words that spell it together count as well.
        if self.wake_words.iter().any(|w| {
            words.iter().any(|x| x == w)
                || words.windows(2).any(|p| format!("{}{}", p[0], p[1]) == *w)
        }) {
            return Answer::Yes;
        }
        // A command the grammar understands, or a stop/pause/resume word.
        if parse_command(text).is_some()
            || parse_instant(
                text,
                Point::new(0, 0),
                &mut InstantMemory::new(),
                Instant::now(),
            )
            .is_some()
        {
            return Answer::Yes;
        }
        if REQUEST_OPENERS
            .iter()
            .any(|o| joined == *o || joined.starts_with(&format!("{o} ")))
        {
            return Answer::Yes;
        }
        if words.len() >= 2 && IMPERATIVES.contains(&words[0].as_str()) {
            return Answer::Yes;
        }
        if CONVERSATION
            .iter()
            .any(|c| joined == *c || joined.starts_with(&format!("{c} ")))
        {
            return Answer::No;
        }
        Answer::Unsure
    }
}

#[async_trait]
impl Decider for HeuristicDecider {
    fn name(&self) -> &str {
        "heuristic"
    }
    async fn addressed_to_me(&self, text: &str) -> Answer {
        self.judge(text)
    }
}

// ---- the name gate --------------------------------------------------------------------------

/// Small words people put in front of a name when they call someone.
const GREETINGS: &[&str] = &[
    "hey",
    "hi",
    "hello",
    "helo",
    "ok",
    "okay",
    "uy",
    "oy",
    "hoy",
    "yo",
    "um",
    "uh",
    "uhm",
    "umm",
    "ah",
    "eh",
    "so",
    "good",
    "morning",
    "afternoon",
    "evening",
    "magandang",
    "umaga",
    "tanghali",
    "hapon",
    "gabi",
    "excuse",
    "me",
    "please",
    "alright",
    "now",
    "teka",
    "sige",
    "o",
];
/// Small words after a name at the end of a sentence ("open Chrome, JV please").
const AFTER_NAME: &[&str] = &[
    "please", "po", "ha", "nga", "naman", "thanks", "salamat", "na",
];
/// A name right after one of these is being talked about, not called ("I asked JV", "si JV").
const ABOUT_BEFORE: &[&str] = &[
    "si", "kay", "ni", "kina", "sina", "nina", "to", "with", "about", "for", "from", "the", "a",
    "an", "my", "our", "your", "his", "her", "is", "was", "and", "or", "of", "at", "by", "as",
    "like", "called", "named", "ng", "ang", "yung", "sa", "in", "on", "than", "ask", "asked",
    "told", "tell", "tawagin", "pangalan",
];
/// ... and so is a name right before one of these.
const ABOUT_AFTER: &[&str] = &[
    "said", "says", "told", "was", "and", "or", "has", "had", "did", "does", "went", "daw", "raw",
];

/// Ordinary English and Tagalog words. A fuzzy match may never turn one of these into the name
/// (hearing "maya" as the name "Mia" would make the assistant answer to small talk).
const ORDINARY: &str = "ng nang gatas a able about above across act actually add after again against age ago ahead air all almost alone along already also always am among an and angry animal another answer any anyone anything apart apple are area arm around arrive art as ask at away baby back bad bag ball bank bar base basic bath be beach bean bear beat beautiful because bed been beer before began begin behind being believe bell below best better between big bill bird bit black blue board boat body book born both bottle bottom bowl box boy bread break bring brother brown brush build bus business busy but buy by cake call came camera can car card care carry case cat catch cause cell center chair chance change cheap check cheese child choose church city class clean clear climb clock close cloth cloud club coat coffee cold color come common company cook cool copy corner cost could count country couple course cover cow cream cry cup cut dad daily dance dark data date daughter day days dead deal dear deep desk did die different dinner dirty do doctor does dog dollar done door double down draw dream dress drink drive drop dry during each ear early earth east easy eat egg eight either else empty end enjoy enough enter even evening ever every everybody everyone everything exam eye eyes face fact fall family far farm fast fat father favor fear feel feet fell few field fight fill film find fine finger finish fire first fish five fix floor flower fly follow food foot for forget form four free fresh friday friend friends from front fruit full fun funny game garden gave gel get gift girl give glad glass go goal god going gold gone good got grass great green grey ground group grow guess guy had hair half hall hand hang happen happy hard has hat hate have he head health hear heard heart heat heavy hello help her here hey hi high hill him his hit hold hole holiday home hope horse hospital hot hotel hour house how hundred hurry hurt husband i ice idea if ill important in inside into is it job join joy juice jump june july just java jelly jersey jam jet keep kept key kick kid kids kill kind king kiss kitchen knee knew know lady lake land large last late later laugh law lay lazy lead learn least leave left leg less let letter level lie life light like line lip list listen little live local long look lose lost lot loud love low luck lunch mad made mail main make man many map mark market marry matter may maybe me meal mean meat meet men met middle might mile milk mind mine minute mirror miss mom moment monday money month moon more morning most mother mouth move movie much music must my name near neck need neighbor never new news next nice night nine no nobody noise none noon nor north nose not note nothing now number of off offer office often oh oil ok okay old on once one only open or orange order other our out outside over own page paid pain paint pair paper parent park part party pass past pay peace pen people perhaps person phone photo pick picture piece place plan plane plant plate play please point police poor possible post power prepare present press pretty price print prize problem promise pull push put quarter question quick quiet quite radio rain ran reach read ready real really reason red remember rest result return rice rich ride right ring rise river road rock roll room round rule run sad safe said sail salt same sand sat saturday save saw say school sea season seat second see seem seen sell send sentence serve set seven several shall she ship shirt shoe shop short should show shower shut sick side sign simple since sing sister sit six size skin sky sleep slow small smell smile smoke snow so soft some someone something sometimes son song soon sorry sound soup south speak special spend spoon sport spring stand star start state station stay step still stone stop store story street strong student study such sugar summer sun sunday sure sweet swim table take talk tall taste taxi tea teach team tell ten test than thank thanks that the their them then there these they thick thin thing think third thirsty this those though thought three through thursday ticket time tired to today together told tomorrow tonight too took top touch toward town toy train travel tree trip trouble truck true try tuesday turn tv twelve twenty twice two under understand until up upon us use usual van vegetable very view visit voice wait wake walk wall want war warm was wash waste watch water way we wear weather wednesday week weekend weight welcome well went were west wet what wheel when where which while white who whole why wide wife will win wind window wine winter wish with without woman women wonder wood word work world worry would write wrong yard year yellow yes yesterday yet you young your zero zoo davy davey navy gravy wavy heavy sorry ravi levy jeep jail \
aalis abot ako akin alam alas alin alis amin ang ano anak anim apat apo aral araw asawa ate atin away ay ayan ayaw ayoko ayos ayun baba babae bagay bago bagong bahala bahay baka bakit bala balik balita bata bato bawal bayad bayan benta beses bibili bigas bigay bili bilis birthday boses bukas buksan bulaklak buhay buo buti buwan dagat dahil dalawa daan dapat dati daw dito diyan doon dumating gabi galing gamit ganda ganito ganoon ganun ganyan gawa gawin ginagawa gising gitna gusto gutom ha haba habang hagdan halaga halika hanap hanapin handa hanggang hapon hapunan hati hayaan hilig hindi hinto hintay hiya hoy huli huwag ibaba iba ibang ibig ikaw ilan ilaw inom init inyo ipon isa isang isara isda isip ito itong iyan iyon ka kahapon kahit kailan kailangan kain kakain kalimutan kalsada kami kamay kanin kanina kanya kapag kapatid kapit kasama kasi kaya kay kayo klase ko konti kotse kuha kulay kumain kumusta kuya laban lagay lagi lahat lakad lalaki lamang lang langit lapit laro lasa linggo lima lugar luma lumabas mabait mabilis mababa magaling maganda magkano mahal mahaba mahirap mainit makita malaki malamig malayo maliit manok marami mas masaya masarap mata matagal may maya maaga maaraw mayroon mga mo muna mura na naman namin nandito nandiyan nanay nasa natin nga ngayon ngunit ni nila nilang ninyo nito niya niyo noon nung nyo o oo opo oras pa paa paano pag pagkain pagod pala palagi palengke papel para pareho pasok patay pati pera pero piso po pong pwede puno punta puti pulis putol sa saan saging sakit sakto salamat sama sana sandali sarap sarili sayang siguro sige sila sino sira siya subukan sulat sundo tama tanong tao tapos tara tatay tatlo tawag tayo teka tindahan tingin tito tita totoo trabaho tubig tulog tuloy tulong tuwing ulan ulit umaga umuwi una upo uwi wala walang wag yan yata yun yung";

fn ordinary() -> &'static std::collections::HashSet<&'static str> {
    static SET: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| ORDINARY.split_whitespace().collect())
}

/// Words of computer work, on top of the everyday ones.
const COMPUTER: &str = "app apps browser button calendar canva chatgpt chrome click client computer contract cursor delete desktop doc docs download drive email emails excel facebook file files folder forward github gmail google icon inbox instagram invoice item keyboard laptop link linkedin login maximize meeting menu messenger microphone minimize mouse mute notes notion online password paste photoshop podcast powerpoint press presentation refresh reload reply report save schedule screen screenshot scroll send settings sheet sheets shortcut sign slack spotify spreadsheet summarize tab tabs tiktok title translate type undo unmute update upload video volume web website whatsapp wifi window word youtube zoom chart copy cut cancel pause resume continue hey plus minus dot com jan january february march april august september october november december first second third pm two am today today's what's it's don't let's i'm that's i'll can't";

/// How much of `text` is made of words we know, 0.0 to 1.0. Speech written down in the wrong
/// language comes out as word salad ("Books and Moang Chrome"), so this tells which of two
/// transcripts of the same clip to believe. Made-up text counts as nothing.
pub fn known_words(text: &str) -> f32 {
    static EXTRA: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    let extra = EXTRA.get_or_init(|| {
        COMPUTER
            .split_whitespace()
            .chain(TAGALOG_ORDERS.iter().copied())
            .chain(IMPERATIVES.iter().copied())
            .chain(QUESTIONS.iter().copied())
            .chain([
                "ituloy", "itigil", "pababa", "pataas", "ipadala", "nyo", "tungkol", "anong",
                "mong", "kong", "nating", "naming",
            ])
            .collect()
    });
    if is_noise(text) {
        return 0.0;
    }
    let low = text.to_lowercase().replace('\u{2019}', "'");
    let words: Vec<&str> = low
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let known = |w: &str| {
        let w = w.trim_matches('\'');
        ordinary().contains(w)
            || extra.contains(w)
            || w.chars().all(|c| c.is_ascii_digit())
            // plurals, "-ing", "-ed" of English words; "-ng" linkers of Tagalog ones
            || ["s", "ed", "d", "ing", "ly", "er", "'s", "ng", "g"]
                .iter()
                .any(|e| w.strip_suffix(e).is_some_and(|b| b.len() >= 3 && (ordinary().contains(b) || extra.contains(b))))
    };
    if words.is_empty() {
        return 0.0;
    }
    words.iter().filter(|w| known(w)).count() as f32 / words.len() as f32
}

/// One word of an utterance and where it was.
struct Tok {
    /// Lower case, letters and digits only ("J.V.," is "jv").
    low: String,
    start: usize,
    end: usize,
    /// A comma or sentence mark right after it.
    pause_after: bool,
}

fn tokens(text: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = vec![];
    let mut start = None;
    let mut push = |a: usize, b: usize| {
        let raw = &text[a..b];
        let low: String = raw
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if low.is_empty() {
            // A lone dash or comma is a pause after the word before it.
            if let Some(t) = out.last_mut() {
                t.pause_after = true;
            }
            return;
        }
        // "J.V." is spelled out, "Open it." ends a sentence.
        let initials = raw.contains('.')
            && low.chars().count() <= 4
            && raw
                .split('.')
                .all(|p| p.chars().count() <= 1 || p.starts_with(','));
        let pause = raw.ends_with([',', '!', '?', ';', ':', '…'])
            || (raw.ends_with('.') && !(initials || low.chars().count() == 1));
        out.push(Tok {
            low,
            start: a,
            end: b,
            pause_after: pause,
        });
    };
    for (i, c) in text.char_indices() {
        let sep = c.is_whitespace() || c == ',';
        match (start, sep) {
            (None, false) => start = Some(i),
            (Some(a), true) => {
                let e = if c == ',' { i + 1 } else { i };
                push(a, e);
                start = None;
            }
            (None, true) if c == ',' => push(i, i + 1),
            _ => {}
        }
    }
    if let Some(a) = start {
        push(a, text.len());
    }
    out
}

/// A rough "how it sounds" form that is the same for spellings English and Filipino speakers (and
/// speech recognisers) mix up: v/b, f/p, c/k/q, z/s, j/dy, ee/i/y, silent e.
fn sound(word: &str) -> Vec<char> {
    let mut w: Vec<char> = word
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect();
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u');
    // A silent e makes the vowel before it long: "Kate", "Jave".
    let n = w.len();
    let mut long = None;
    if n >= 4 && w[n - 1] == 'e' && !vowel(w[n - 2]) && vowel(w[n - 3]) {
        long = Some(n - 3);
        w.pop();
    }
    let mut out: Vec<char> = vec![];
    let mut i = 0;
    let mut put = |c: char| {
        if out.last() != Some(&c) {
            out.push(c);
        }
    };
    while i < w.len() {
        let (c, next) = (w[i], w.get(i + 1).copied().unwrap_or(' '));
        if long == Some(i) && c == 'a' {
            put('e');
            i += 1;
            continue;
        }
        let (codes, used): (&str, usize) = match (c, next) {
            ('a', 'y' | 'i') | ('e', 'y' | 'i') if i + 2 < w.len() || c == 'a' => ("e", 2),
            ('e', 'e' | 'a' | 'y' | 'i') | ('i', 'e') => ("i", 2),
            ('o', 'o' | 'u') => ("u", 2),
            ('a', 'u' | 'w') => ("o", 2),
            ('o', 'w' | 'a') => ("o", 2),
            ('p', 'h') => ("b", 2),
            ('t', 'h') => ("t", 2),
            ('g', 'h') => ("", 2),
            ('c', 'h') => ("J", 2),
            ('s', 'h') => ("s", 2),
            ('c', 'k') => ("k", 2),
            ('d', 'y' | 'j') => ("J", 2),
            ('q', 'u') => ("k", 2),
            ('c', 'e' | 'i' | 'y') => ("s", 1),
            ('c' | 'q' | 'k', _) => ("k", 1),
            ('x', _) => ("ks", 1),
            ('z' | 's', _) => ("s", 1),
            ('v' | 'b', _) => ("b", 1),
            ('f' | 'p', _) => ("p", 1),
            ('j', _) => ("J", 1),
            ('h', _) if i > 0 => ("", 1),
            ('y', n) if i == 0 || vowel(n) => ("y", 1),
            ('y', _) => ("i", 1),
            (c, _) => {
                put(c);
                i += 1;
                continue;
            }
        };
        codes.chars().for_each(&mut put);
        i += used;
    }
    out
}

/// How different two sounds are, 0.0 (the same) to 1.0.
fn sound_cost(a: char, b: char) -> f32 {
    if a == b {
        return 0.0;
    }
    let pair = |x: &str| x.contains(a) && x.contains(b);
    let vowel = |c: char| "aeiou".contains(c);
    if vowel(a) && vowel(b) {
        return if pair("ei") || pair("ou") { 0.3 } else { 0.6 };
    }
    if [
        "bp", "dt", "gk", "sJ", "mn", "lr", "Jd", "Jg", "Jy", "bw", "yi",
    ]
    .iter()
    .any(|p| pair(p))
    {
        return 0.6;
    }
    1.0
}

fn sound_distance(a: &[char], b: &[char]) -> f32 {
    let gap = |c: char| if "aeiouy".contains(c) { 0.6 } else { 0.9 };
    let mut row: Vec<f32> = std::iter::once(0.0)
        .chain(b.iter().scan(0.0, |t, c| {
            *t += gap(*c);
            Some(*t)
        }))
        .collect();
    for x in a {
        let mut diag = row[0];
        row[0] += gap(*x);
        for (j, y) in b.iter().enumerate() {
            let best = (diag + sound_cost(*x, *y))
                .min(row[j + 1] + gap(*x))
                .min(row[j] + gap(*y));
            diag = row[j + 1];
            row[j + 1] = best;
        }
    }
    row[b.len()]
}

/// The ways one spoken letter gets written down.
fn letter_spellings(c: char) -> &'static [&'static str] {
    match c {
        'a' => &["a", "ay", "ey", "eh", "ei"],
        'b' => &["b", "be", "bee", "bi", "v", "vee", "vi"],
        'c' => &["c", "see", "sea", "si", "cee", "ci"],
        'd' => &["d", "dee", "di", "de"],
        'e' => &["e", "ee", "i"],
        'f' => &["f", "ef", "eff"],
        'g' => &["g", "gee", "ji", "jee", "dyi"],
        'h' => &["h", "aitch", "eych", "etch"],
        'i' => &["i", "eye", "ay", "ai"],
        'j' => &["j", "jay", "je", "jei", "jey", "jai", "dyey", "dyei", "dj"],
        'k' => &["k", "kay", "kei", "key", "key", "ke"],
        'l' => &["l", "el", "ell"],
        'm' => &["m", "em"],
        'n' => &["n", "en"],
        'o' => &["o", "oh", "ow"],
        'p' => &["p", "pee", "pi", "pe"],
        'q' => &["q", "queue", "cue", "kyu", "kyou"],
        'r' => &["r", "ar", "are"],
        's' => &["s", "es", "ess"],
        't' => &["t", "tee", "tea", "ti", "te"],
        'u' => &["u", "you", "yu"],
        'v' => &[
            "v", "vee", "vi", "ve", "vie", "b", "be", "bee", "bi", "by", "vy",
        ],
        'w' => &["w", "doubleu", "dobolyu"],
        'x' => &["x", "ex", "eks"],
        'y' => &["y", "why", "wai", "way"],
        'z' => &["z", "zee", "zed", "zi"],
        _ => &[],
    }
}

/// Can `s` be read as the letters of `name` said one by one ("jayvee", "jv", "jb" for "jv")?
fn spells(s: &str, name: &[char]) -> bool {
    match name.split_first() {
        None => s.is_empty(),
        Some((c, rest)) => letter_spellings(*c)
            .iter()
            .any(|p| s.strip_prefix(p).is_some_and(|s| spells(s, rest))),
    }
}

#[derive(Debug, Clone)]
struct CallName {
    /// Lower-case letters without spaces.
    letters: String,
    sound: Vec<char>,
    words: usize,
    /// "JV", "KC": said letter by letter.
    initials: bool,
    /// The name is itself an everyday word ("Friday", "Maya").
    everyday: bool,
}

/// How well a stretch of speech matches the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    /// Only good enough to look closer with a better model.
    Maybe,
    /// Sounds like it; needs other signs that someone was called.
    Close,
    Exact,
}

/// What the name gate made of an utterance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Called {
    /// The name was not used to call the assistant.
    No,
    /// Only the name ("JV?", "Hey JV").
    NameOnly,
    /// The name and this request (the name is taken out).
    Request(String),
}

/// Recognises the assistant's name in what a speech recogniser wrote, although recognisers misspell
/// names they do not know. Strict: talk *about* the assistant, and ordinary words that sound a
/// little like the name, are not calls.
#[derive(Debug, Clone)]
pub struct NameGate {
    names: Vec<CallName>,
}

impl NameGate {
    pub fn new<S: AsRef<str>>(names: &[S]) -> Self {
        let names = names
            .iter()
            .filter_map(|n| {
                let raw = n.as_ref().trim();
                let letters: String = raw
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect();
                if letters.is_empty() {
                    return None;
                }
                let count = letters.chars().count();
                let no_vowel = !letters.contains(['a', 'e', 'i', 'o', 'u', 'y']);
                let shouted = raw
                    .chars()
                    .filter(|c| c.is_alphabetic())
                    .all(|c| c.is_uppercase());
                Some(CallName {
                    sound: sound(&letters),
                    words: raw.split_whitespace().count().max(1),
                    initials: (2..=4).contains(&count)
                        && (no_vowel || shouted)
                        && letters.is_ascii(),
                    everyday: ordinary().contains(letters.as_str()),
                    letters,
                })
            })
            .collect();
        Self { names }
    }

    fn compare(name: &CallName, window: &[Tok]) -> Option<Match> {
        // A pause inside would join two sentences ("Jay, be careful").
        if window[..window.len() - 1].iter().any(|t| t.pause_after) {
            return None;
        }
        let joined: String = window.iter().map(|t| t.low.as_str()).collect();
        if joined == name.letters {
            return Some(Match::Exact);
        }
        let words = ordinary();
        let all_ordinary = window.iter().all(|t| words.contains(t.low.as_str()));
        if name.initials {
            let letters: Vec<char> = name.letters.chars().collect();
            if spells(&joined, &letters) {
                let plain = window
                    .iter()
                    .any(|t| t.low.len() > 1 && words.contains(t.low.as_str()));
                return Some(if plain { Match::Close } else { Match::Exact });
            }
            // Written as one word, the way it sounds: "Javi", "Jevy".
            let spoken: String = letters
                .iter()
                .map(|c| letter_spellings(*c).get(1).copied().unwrap_or(""))
                .collect();
            if window.len() == 1 && !all_ordinary && joined.len() >= 3 {
                let d = sound_distance(&sound(&joined), &sound(&spoken));
                return if d <= 0.7 {
                    Some(Match::Close)
                } else if d <= 1.3 {
                    Some(Match::Maybe)
                } else {
                    None
                };
            }
            return None;
        }
        if name.letters.chars().count() < 3 {
            return None;
        }
        let heard = sound(&joined);
        let d = sound_distance(&heard, &name.sound);
        let first = match (heard.first(), name.sound.first()) {
            (Some(a), Some(b)) => sound_cost(*a, *b) <= 0.6,
            _ => false,
        };
        // One wrong sound in a longer name, less in a short one.
        let limit = match name.sound.len() {
            0..=3 => 0.35,
            4 => 0.65,
            _ => 1.0,
        };
        if d <= 0.01 && !all_ordinary {
            Some(Match::Exact) // the same sounds, spelled differently ("Kaira" for "Kyra")
        } else if d <= limit && first && !all_ordinary {
            Some(Match::Close)
        } else if d <= limit + 0.7 && (!all_ordinary || d <= limit) {
            Some(Match::Maybe)
        } else {
            None
        }
    }

    /// The best match that starts at token `i`: how good, how many tokens, an everyday word?
    fn at(&self, toks: &[Tok], i: usize) -> Option<(Match, usize, bool)> {
        let mut best: Option<(Match, usize, bool)> = None;
        for n in &self.names {
            let most = if n.initials {
                n.letters.chars().count()
            } else {
                n.words + 1
            };
            for len in 1..=most.min(toks.len() - i) {
                if let Some(m) = Self::compare(n, &toks[i..i + len])
                    && best.is_none_or(|(b, ..)| m > b)
                {
                    best = Some((m, len, n.everyday));
                }
            }
        }
        best
    }

    /// Could the name be in here somewhere? Deliberately generous: this only decides whether the
    /// better model has a look. Never act on it.
    pub fn maybe(&self, text: &str) -> bool {
        let toks = tokens(text);
        (0..toks.len()).any(|i| self.at(&toks, i).is_some())
    }

    /// Was the assistant called by name, and what is the rest of the sentence?
    pub fn judge(&self, text: &str) -> Called {
        let toks = tokens(text);
        if toks.is_empty() || self.names.is_empty() {
            return Called::No;
        }
        // At the start, after at most three small words ("okay so hey JV ...").
        let mut i = 0;
        while i <= 3 && i < toks.len() {
            if let Some((m, len, everyday)) = self.at(&toks, i).filter(|(m, ..)| *m >= Match::Close)
            {
                let after = i + len;
                let rest = self.clean_end(text, &toks, after);
                let next = toks.get(after).map(|t| t.low.as_str()).unwrap_or("");
                let about = ABOUT_AFTER.contains(&next) && !toks[after - 1].pause_after;
                let greeted = i > 0 && !matches!(toks[i - 1].low.as_str(), "so" | "now" | "o");
                let paused = toks[after - 1].pause_after;
                let sure = m == Match::Exact && !everyday;
                let asked = if everyday {
                    clearly_a_request(&rest)
                } else {
                    sounds_like_request(&rest)
                };
                if !about && (sure || greeted || paused || rest.is_empty() || asked) {
                    return self.called(rest);
                }
            }
            if !GREETINGS.contains(&toks[i].low.as_str()) {
                break;
            }
            i += 1;
        }
        // At the end ("open Chrome, JV please").
        let mut end = toks.len();
        while end > 1 && AFTER_NAME.contains(&toks[end - 1].low.as_str()) {
            end -= 1;
        }
        for start in (end.saturating_sub(4).max(1)..end).rev() {
            let Some((m, len, everyday)) =
                self.at(&toks, start).filter(|(m, ..)| *m >= Match::Close)
            else {
                continue;
            };
            if start + len != end || ABOUT_BEFORE.contains(&toks[start - 1].low.as_str()) {
                continue;
            }
            let rest = text[..toks[start].start]
                .trim()
                .trim_end_matches([',', '-', ' '])
                .to_string();
            let paused = toks[start - 1].pause_after;
            let asked = if everyday {
                clearly_a_request(&rest)
            } else {
                sounds_like_request(&rest)
            };
            let short = m == Match::Exact && toks[..start].len() <= 2 && !everyday;
            let vocative = if everyday {
                paused && asked
            } else {
                asked || short || (paused && m == Match::Exact)
            };
            if vocative {
                return self.called(rest);
            }
        }
        Called::No
    }

    /// The text from token `from`, without a second use of the name at the end.
    fn clean_end(&self, text: &str, toks: &[Tok], from: usize) -> String {
        let Some(first) = toks.get(from) else {
            return String::new();
        };
        let mut end = text.len();
        for start in (from + 1).max(toks.len().saturating_sub(4))..toks.len() {
            if let Some((Match::Exact, len, false)) = self.at(toks, start)
                && start + len == toks.len()
                && !ABOUT_BEFORE.contains(&toks[start - 1].low.as_str())
            {
                end = toks[start - 1].end;
                break;
            }
        }
        text[first.start..end]
            .trim()
            .trim_matches(|c: char| matches!(c, ',' | '-' | ' '))
            .to_string()
    }

    fn called(&self, rest: String) -> Called {
        let words = tokens(&rest);
        // "Hey JV", "JV po", "JV, JV": nothing but the call.
        let again = |t: &Tok| {
            matches!(
                self.at(std::slice::from_ref(t), 0),
                Some((Match::Exact, ..))
            )
        };
        if words.iter().all(|t| {
            again(t)
                || AFTER_NAME.contains(&t.low.as_str())
                || matches!(t.low.as_str(), "hey" | "hi" | "hello" | "uy" | "oy" | "hoy")
        }) {
            Called::NameOnly
        } else {
            Called::Request(rest)
        }
    }
}

const QUESTIONS: &[&str] = &[
    "what", "whats", "what's", "who", "who's", "when", "where", "where's", "why", "how", "how's",
    "which", "can", "could", "would", "will", "do", "does", "did", "is", "are", "am", "should",
    "any", "ano", "anong", "anu", "sino", "sinong", "kailan", "saan", "nasaan", "asan", "nasan",
    "paano", "pano", "papaano", "bakit", "magkano", "ilan", "ilang", "alin", "may", "meron",
    "mayroon", "pwede", "pwedeng", "puwede", "puwedeng", "maaari", "maaaring", "kaya", "kumusta",
    "kamusta", "musta",
];
/// Tagalog verbs people give orders with. Focus and tense are written into the word, so these are
/// whole words; "i-" and "paki-" are handled as prefixes.
const TAGALOG_ORDERS: &[&str] = &[
    "buksan",
    "isara",
    "sarhan",
    "hanapin",
    "hanap",
    "maghanap",
    "tingnan",
    "tignan",
    "titignan",
    "basahin",
    "isulat",
    "sulatan",
    "gawin",
    "gumawa",
    "gawan",
    "ipadala",
    "padalhan",
    "magpadala",
    "sabihin",
    "tawagan",
    "tumawag",
    "patugtugin",
    "magpatugtog",
    "ilagay",
    "lagyan",
    "tanggalin",
    "burahin",
    "ayusin",
    "palitan",
    "baguhin",
    "dagdagan",
    "bawasan",
    "lakasan",
    "hinaan",
    "taasan",
    "babaan",
    "itaas",
    "ibaba",
    "ipakita",
    "pakita",
    "pumunta",
    "punta",
    "lumipat",
    "lipat",
    "bumalik",
    "balik",
    "ibalik",
    "ulitin",
    "itigil",
    "ihinto",
    "ituloy",
    "simulan",
    "tapusin",
    "kopyahin",
    "idikit",
    "pindutin",
    "piliin",
    "alamin",
    "kunin",
    "kumuha",
    "tulungan",
    "paalalahanan",
    "ipaalala",
    "tandaan",
    "ihanda",
    "isama",
    "sagutin",
    "bilangin",
    "patayin",
    "bigyan",
    "gusto",
    "gustong",
    "kailangan",
    "kelangan",
    "tapos",
    "ngayon",
];

/// An order with nothing doubtful about it: an instant command, an action verb, "please ...".
fn clearly_a_request(text: &str) -> bool {
    let low = text.to_lowercase();
    let words: Vec<String> = low
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    let Some(first) = words.first().map(String::as_str) else {
        return false;
    };
    let orders = TAGALOG_ORDERS.contains(&first)
        || first.starts_with("paki")
        || (matches!(first, "i" | "e") && low.trim_start().get(1..2) == Some("-"))
        || (first.starts_with("mag") && low.trim_start().get(3..4) == Some("-"));
    (orders && !matches!(first, "tapos" | "ngayon"))
        || (words.len() >= 2 && IMPERATIVES.contains(&first))
        || (words.len() >= 2 && words[1] == "mo" && !ordinary_statement(first))
        || HeuristicDecider::new(vec![]).judge(text) == Answer::Yes
}

/// "alam mo ..." ("you know ..."), "sabi mo ..." ("you said ..."): talk, not orders.
fn ordinary_statement(first: &str) -> bool {
    matches!(
        first,
        "alam"
            | "sabi"
            | "akala"
            | "gusto"
            | "kasama"
            | "nanay"
            | "tatay"
            | "anak"
            | "bahay"
            | "kapatid"
            | "tingin"
            | "hindi"
            | "di"
            | "wala"
            | "nasa"
            | "ba"
            | "sinabi"
            | "ginawa"
            | "kaibigan"
            | "asawa"
    )
}

/// Does this read like something you say to an assistant: an order or a question?
pub fn sounds_like_request(text: &str) -> bool {
    if clearly_a_request(text) {
        return true;
    }
    let low = text.to_lowercase();
    let first = low
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .find(|w| !w.is_empty())
        .unwrap_or("")
        .to_string();
    QUESTIONS.contains(&first.as_str())
        || TAGALOG_ORDERS.contains(&first.as_str())
        || (text.trim_end().ends_with('?') && !first.is_empty())
}

/// Does this add to, or change, something that is being done ("also ...", "I also want ...",
/// "no, the blue one", "dagdagan mo ...")? Only the beginning counts. `to_him`: it was said right
/// into the assistant's words, so a plain wish ("I want ...", "yung blue") counts as well.
pub fn is_addition(text: &str, to_him: bool) -> bool {
    const BEGINS: &[&str] = &[
        "also",
        "i also",
        "i want it",
        "i would also",
        "i d also",
        "and also",
        "and add",
        "and make",
        "and put",
        "and i want",
        "and i also",
        "but also",
        "but make",
        "instead",
        "no not",
        "no the",
        "no make",
        "no use",
        "not that",
        "not the",
        "wait make",
        "wait also",
        "one more thing",
        "pati",
        "at saka",
        "dagdag",
        "dagdagan",
        "idagdag",
        "hindi yung",
        "hindi ganyan",
        "palitan",
        "imbes",
        "sa halip",
    ];
    const WISHES: &[&str] = &[
        "i want",
        "i need",
        "i would",
        "i d like",
        "i prefer",
        "i mean",
        "i meant",
        "and then",
        "but i",
        "plus",
        "no i",
        "no that",
        "no it",
        "actually",
        "wait i",
        "wait no",
        "change",
        "use",
        "with",
        "without",
        "saka",
        "tapos",
        "gusto ko",
        "ayaw ko",
        "ayoko",
        "hindi yan",
        "hindi iyan",
        "yung",
        "gawin mo",
    ];
    let t = crate::audio::normalize(text);
    let t = t
        .split(' ')
        .skip_while(|w| {
            matches!(
                *w,
                "um" | "uh" | "oh" | "ah" | "ok" | "okay" | "oy" | "hey" | "teka" | "so"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let begins = |list: &[&str]| {
        list.iter()
            .any(|b| t.strip_prefix(b).is_some_and(|r| r.starts_with(' ')))
    };
    begins(BEGINS) || t.ends_with(" instead") || (to_him && begins(WISHES))
}

/// Only thanks or a reaction ("salamat", "okay", "haha"): nothing to act on, even right after the
/// assistant spoke.
pub fn is_courtesy(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "thanks", "thank", "you", "very", "much", "so", "salamat", "maraming", "po", "ha", "haha",
        "hahaha", "hehe", "ok", "okay", "nice", "great", "cool", "good", "job", "galing", "ang",
        "wow", "hmm", "mm", "mhm", "uh", "um", "ah", "oh", "yeah", "alright", "sige", "ayos",
        "perfect", "awesome", "lol", "na", "right", "got", "it", "i", "see", "bye", "welcome",
    ];
    let toks = tokens(text);
    toks.len() <= 5 && toks.iter().all(|t| WORDS.contains(&t.low.as_str()))
}

/// Is an utterance without the name, said right after the assistant spoke or worked, still part of
/// the conversation? Yes unless it is only a courtesy, a made-up sentence, or clearly said to
/// someone else.
pub fn is_follow_up(text: &str) -> bool {
    if is_noise(text) || is_courtesy(text) {
        return false;
    }
    let low = format!(" {} ", crate::audio::normalize(text));
    const TO_OTHERS: &[&str] = &[
        " i told him ",
        " i told her ",
        " i told them ",
        " he said ",
        " she said ",
        " they said ",
        " sabi niya ",
        " sabi nya ",
        " sabi nila ",
        " anak ",
        " love ",
        " hon ",
        " mahal ",
        " kuya ",
        " ate ",
        " nay ",
        " tay ",
        " ma ",
        " mom ",
        " dad ",
    ];
    // Someone else's name for "you", or a story about others, unless it is worded as an order.
    sounds_like_request(text) || !TO_OTHERS.iter().any(|t| low.contains(t))
}

const SYSTEM: &str = "You are a gatekeeper for a voice assistant that controls the user's computer. You are given one piece of speech picked up by the microphone. Decide whether the user said it to the assistant as a request, command or question about the computer (yes), or whether it is background talk, a remark to someone else, or thinking aloud (no). Reply only by calling the `answer` tool.";

fn answer_tool() -> ToolSpec {
    ToolSpec {
        name: "answer".into(),
        description: "Your decision.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {"addressed": {"type": "string", "enum": ["yes", "no"]}},
            "required": ["addressed"],
        }),
    }
}

/// Asks a model, with the heuristic as the safety net.
pub struct ModelDecider {
    model: Arc<dyn ModelProvider>,
    fallback: HeuristicDecider,
    timeout: Duration,
}

impl ModelDecider {
    pub fn new(
        model: Arc<dyn ModelProvider>,
        fallback: HeuristicDecider,
        timeout: Duration,
    ) -> Self {
        Self {
            model,
            fallback,
            timeout,
        }
    }

    fn parse(resp: &crate::model::ModelResponse) -> Option<Answer> {
        let word = |s: &str| match s
            .trim()
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_lowercase()
            .as_str()
        {
            "yes" | "true" => Some(Answer::Yes),
            "no" | "false" => Some(Answer::No),
            _ => None,
        };
        for (_, name, input) in resp.tool_calls() {
            if name == "answer"
                && let Some(a) = input["addressed"].as_str().and_then(word)
            {
                return Some(a);
            }
        }
        // A model that ignored the tool and just said "Yes." / "No".
        resp.content.iter().find_map(|b| match b {
            ContentBlock::Text { text } => word(text.split_whitespace().next().unwrap_or("")),
            _ => None,
        })
    }
}

#[async_trait]
impl Decider for ModelDecider {
    fn name(&self) -> &str {
        "model"
    }
    async fn addressed_to_me(&self, text: &str) -> Answer {
        let req = ModelRequest {
            system: Some(SYSTEM.into()),
            messages: vec![Message::user_text(format!("Overheard speech: \"{text}\""))],
            tools: vec![answer_tool()],
            max_tokens: 32,
            temperature: Some(0.0),
            quick: false,
        };
        match tokio::time::timeout(self.timeout, self.model.complete(req)).await {
            Ok(Ok(resp)) => Self::parse(&resp).unwrap_or_else(|| self.fallback.judge(text)),
            Ok(Err(e)) => {
                tracing::debug!("decision model failed ({e}); using the heuristic");
                self.fallback.judge(text)
            }
            Err(_) => {
                tracing::debug!("decision model timed out; using the heuristic");
                self.fallback.judge(text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h() -> HeuristicDecider {
        HeuristicDecider::new(vec!["veilrig".into()])
    }

    #[test]
    fn additions_are_told_from_talk() {
        for t in [
            "I also want a human riding the horse.",
            "Also, make it brown",
            "and add a saddle",
            "a white one instead",
            "No, the blue one.",
            "um, dagdagan mo ng tao",
            "Pati yung kabayo",
        ] {
            assert!(is_addition(t, false), "{t}");
        }
        for t in [
            "I want a rider on it",
            "yung blue na lang",
            "use the other file",
        ] {
            assert!(is_addition(t, true) && !is_addition(t, false), "{t}");
        }
        for t in [
            "the soup is ready",
            "He also said no",
            "also",
            "ang ganda ng kabayo",
        ] {
            assert!(!is_addition(t, true), "{t}");
        }
    }

    #[test]
    fn requests_are_addressed_chatter_is_not() {
        for yes in [
            "open the browser and search for flights",
            "Veilrig what is on my screen",
            "hey veil rig are you there",
            "hey veilrig",
            "hey veil rig are you there",
            "please scroll down a bit",
            "can you close this window",
            "I need you to find the invoice",
            "scroll down",
            "next tab",
            "stop",
            "click",
            "type hello",
            "search for cheap flights to Lisbon",
            "Let's open the calendar",
        ] {
            assert_eq!(h().judge(yes), Answer::Yes, "{yes}");
        }
        for no in [
            "yeah I told him about it yesterday",
            "hmm okay",
            "so anyway she said that we should go",
            "that's really nice",
            "uh",
            "thanks",
            "",
            "...",
        ] {
            assert_eq!(h().judge(no), Answer::No, "{no:?}");
        }
        // Not clear either way: acted on (is_addressed), because ignoring a real request is worse.
        let a = h().judge("that dog looks hungry");
        assert_eq!(a, Answer::Unsure);
        assert!(a.is_addressed());
        assert!(!Answer::No.is_addressed());
    }

    #[test]
    fn a_single_ordinary_word_is_not_a_command() {
        assert_eq!(h().judge("open"), Answer::Unsure);
        assert_eq!(
            h().judge("copy"),
            Answer::Yes,
            "copy is an instant command on its own"
        );
    }

    fn req(names: &[&str], text: &str) -> Called {
        NameGate::new(names).judge(text)
    }

    fn check(names: &[&str], cases: &[(&str, &str)]) {
        let mut bad = vec![];
        for (said, want) in cases {
            let want = match *want {
                "-" => Called::No,
                "" => Called::NameOnly,
                w => Called::Request(w.into()),
            };
            let got = req(names, said);
            if got != want {
                bad.push(format!("{said:?}: {got:?}, wanted {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{names:?}\n{}", bad.join("\n"));
    }

    #[test]
    fn a_name_made_of_letters_is_heard_however_it_is_spelled() {
        check(
            &["JV"],
            &[
                ("JV, open Chrome", "open Chrome"),
                ("JV open Chrome.", "open Chrome."),
                ("J.V., open Chrome.", "open Chrome."),
                ("J. V. open Chrome", "open Chrome"),
                ("J V, open Chrome", "open Chrome"),
                ("Jay Vee, open Chrome", "open Chrome"),
                ("Jayvee open Chrome", "open Chrome"),
                ("Jay-V, what time is it?", "what time is it?"),
                ("JB, open Chrome", "open Chrome"),
                ("Jay B, open Chrome", "open Chrome"),
                ("Javi, open Chrome", "open Chrome"),
                ("Javy open Chrome", "open Chrome"),
                ("Jay be, open Chrome", "open Chrome"),
                ("Hey JV, open Chrome", "open Chrome"),
                ("Hey, JV. Open Chrome.", "Open Chrome."),
                ("Okay JV scroll down", "scroll down"),
                ("Uy JV, buksan mo ang Chrome", "buksan mo ang Chrome"),
                ("Oy, Jayvee! Ano ang oras?", "Ano ang oras?"),
                ("Open Chrome, JV", "Open Chrome"),
                ("Open Chrome JV please.", "Open Chrome"),
                ("Buksan mo ang Chrome, JV.", "Buksan mo ang Chrome"),
                ("i-scroll mo pababa JV", "i-scroll mo pababa"),
                ("Kumusta, JV?", "Kumusta"),
                ("JV", ""),
                ("JV?", ""),
                ("Hey JV!", ""),
                ("J.V.", ""),
                ("Jayvee.", ""),
                ("Hey, Javi?", ""),
                ("JV, JV.", ""),
                ("JV po", ""),
                ("JV, stop.", "stop."),
                ("JV, teka lang", "teka lang"),
                (
                    "JV, buksan mo ang Canva tapos i-type mo ang title, JV",
                    "buksan mo ang Canva tapos i-type mo ang title",
                ),
                // talk about him, and talk that only sounds similar
                ("I told JV about the meeting", "-"),
                ("sabi ni JV okay na raw", "-"),
                ("si JV ang gumawa nito", "-"),
                ("JV said he will call later", "-"),
                ("I was talking to JV", "-"),
                ("Ask JV", "-"),
                ("the TV is too loud", "-"),
                ("TV", "-"),
                ("TV, please", "-"),
                ("Turn on the TV", "-"),
                ("Baby, come here", "-"),
                ("Maybe we should go", "-"),
                ("Java is a programming language", "-"),
                ("Hey baby", "-"),
                ("Jay, be careful with that", "-"),
                ("Jay will be here at five", "-"),
                ("Navy blue looks good", "-"),
                ("DJ, play the next one", "-"),
                ("CV ko nasa desk", "-"),
                ("Heavy traffic daw sa EDSA", "-"),
                ("Grabe ang traffic kanina", "-"),
                ("Bibili ako ng tubig", "-"),
                ("Gabi na, matulog na tayo", "-"),
                ("Hi, good morning everyone", "-"),
                ("", "-"),
            ],
        );
    }

    #[test]
    fn ordinary_names_are_heard_with_one_wrong_sound() {
        check(
            &["Nova"],
            &[
                ("Nova, open my calendar", "open my calendar"),
                ("Noba, buksan mo ang mail", "buksan mo ang mail"),
                ("Hey Nora, what time is it?", "-"),
                ("Hey Novah", ""),
                ("No, but I will call you", "-"),
                ("No way, that is crazy", "-"),
                ("Now we can go", "-"),
            ],
        );
        check(
            &["Mira"],
            &[
                ("Mira, scroll down", "scroll down"),
                ("Meera scroll down", "scroll down"),
                ("Myra, scroll down", "scroll down"),
                ("Hey Miro, scroll down", "scroll down"),
                ("The mirror is broken", "-"),
                ("Mirror, mirror on the wall", "-"),
                ("Mura lang ito", "-"),
                ("Mahirap ang buhay", "-"),
                ("Mirasol ang pangalan ng bulaklak", "-"),
                ("Marami tayong gagawin bukas", "-"),
            ],
        );
        check(
            &["Atlas"],
            &[
                ("Atlas, type hello", "type hello"),
                ("Atlus, type hello", "type hello"),
                ("Hey Atlas", ""),
                ("Hey, at last we made it", "-"),
                ("At least it is Friday", "-"),
                ("Atras ka ng konti", "-"),
            ],
        );
        check(
            &["Oliver"],
            &[
                ("Oliver, find the invoice", "find the invoice"),
                ("Olivar find the invoice", "find the invoice"),
                ("Hey Olive her, find the invoice", "find the invoice"),
                ("All of her friends came", "-"),
                ("It is all over now", "-"),
                ("Over there please", "-"),
            ],
        );
        check(
            &["Miss Ana"],
            &[
                ("Miss Ana, stop", "stop"),
                ("Ms. Ana stop", "-"),
                ("I miss Ana so much", "-"),
            ],
        );
    }

    #[test]
    fn a_name_that_is_an_everyday_word_needs_to_be_called() {
        check(
            &["Friday"],
            &[
                ("Friday, open Chrome", "open Chrome"),
                ("Hey Friday, what's next?", "what's next?"),
                ("Friday buksan mo ang Chrome", "buksan mo ang Chrome"),
                ("Friday is good for me", "-"),
                ("See you on Friday", "-"),
                ("Let's meet Friday", "-"),
                ("Friday night dinner tayo", "-"),
            ],
        );
        check(
            &["Maya"],
            &[
                ("Maya, i-scroll mo pababa", "i-scroll mo pababa"),
                ("Maya maya na lang", "-"),
                ("mamaya na", "-"),
                ("bayad ko sa Maya", "-"),
            ],
        );
    }

    #[test]
    fn a_quick_look_is_generous_but_not_blind() {
        let g = NameGate::new(&["JV"]);
        for t in [
            "JV open",
            "Hey, Javi",
            "jayvi buksan",
            "J. B.",
            "Jovi, open the",
            "and then JV said",
        ] {
            assert!(g.maybe(t), "{t}");
        }
        for t in [
            "I will be there at five",
            "kumain ka na ba",
            "the weather is nice today",
            "",
        ] {
            assert!(!g.maybe(t), "{t}");
        }
        assert!(!NameGate::new::<&str>(&[]).maybe("anything"));
        assert_eq!(NameGate::new(&[" "]).judge("anything at all"), Called::No);
    }

    #[test]
    fn follow_ups_exclude_thanks_and_side_talk() {
        for t in [
            "now the second one",
            "make it bigger",
            "the blue one",
            "yung pangalawa",
            "tapos i-save mo",
            "yes, that one",
            "kay Ana",
            "bukas ng umaga",
            "what about tomorrow?",
        ] {
            assert!(is_follow_up(t), "{t}");
        }
        for t in [
            "thanks",
            "Salamat po!",
            "okay",
            "haha nice",
            "Thank you.",
            "hon, kain na tayo",
            "sabi niya uuwi siya",
            "I told him already",
            "",
            "Oh wow.",
        ] {
            assert!(!is_follow_up(t), "{t}");
        }
    }

    #[test]
    fn requests_and_questions_are_told_from_statements() {
        for t in [
            "open Chrome",
            "buksan mo ang mail",
            "Pakibasa ang email",
            "i-type mo hello",
            "ano ang oras",
            "what time is it",
            "pwede mo bang basahin",
            "mag-search ka ng hotel",
            "gawin mo na",
        ] {
            assert!(sounds_like_request(t), "{t}");
        }
        for t in [
            "masarap ang ulam",
            "we went home early",
            "alam mo ba yun",
            "umuulan sa labas",
            "",
        ] {
            assert!(!sounds_like_request(t), "{t}");
        }
    }

    #[test]
    fn word_salad_is_told_from_language() {
        for t in [
            "open Chrome",
            "Buksan mo ang Chrome.",
            "find the invoice from March and send it to the client",
            "ano ang plan natin today",
            "Sige.",
            "What time is it?",
            "The meetings started early",
            "Bibili ako ng gatas sa tindahan mamaya.",
        ] {
            assert!(known_words(t) >= 0.75, "{t}: {}", known_words(t));
        }
        for t in [
            "Anuang plan that inuday",
            "Icecroll Mopababa",
            "Buxan Moangkrom",
            "[speaking in foreign language]",
            "anu anu anu anu anu anu anu anu",
            "Tamanath.",
            "Itulayimot",
            "",
        ] {
            assert!(known_words(t) < 0.6, "{t}: {}", known_words(t));
        }
    }
}
