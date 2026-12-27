//! What kind of request this is, judged from its words alone, on this computer.
//!
//! A picture of the screen makes the first answer slower, and many requests do not need one. The
//! rule is careful: only what is plainly a question about the world, or small talk, goes without.
//! Everything that may be about the screen, an app, "this" or "that", or that asks for something
//! to be done, gets the picture. English, Tagalog and a mix of both.

/// Beyond this a request is more than a plain question.
const LONGEST: usize = 25;

/// How a plain question or small talk begins.
const BEGINS: &str = "\
    what whats who whos whom whose when whens where wheres why how hows which is are was were \
    does did has have explain define calculate ano anong sino sinong kailan saan saang nasaan \
    bakit paano ilan ilang magkano gaano alin aling hello hi hey thanks thank salamat kumusta \
    kamusta good magandang nice great haha joke";

/// Said before the question itself, and without a meaning of its own.
const FILLERS: &str = "\
    hey hi hello ok okay so um uh well please sir and uy oy teka eh ah";

/// Ways to ask for an answer that sound like asking for a deed.
const TELL_ME: &[&str] = &["can you tell me", "could you tell me", "can you explain"];

/// Any of these can point at the screen, at an app, at the person's own things, at the clock
/// (which only the screen shows), or at something to be done. In that order: this and that, own
/// things, time, the screen and what is on it, looking, doing, apps by name.
const POINTS: &str = "\
    this that thats these those here heres there theres it its they them one ones ito eto etong \
    itong iyan iyang yan yang iyon iyong yun yon yong dito diyan dyan doon dun nandito andito \
    nandiyan andiyan nandyan andyan nandoon andun nito niyan nyan niyon nun noon ganito ganyan \
    ganon ganun ganoon above below first second third last latest next previous left right top \
    bottom current currently i im ive my mine our ours we ko akin aking natin namin atin amin \
    ako tayo kami time date today tonight tomorrow yesterday now week oras petsa ngayon ngayong \
    bukas kahapon mamaya kanina screen monitor display window windows tab tabs page pages site \
    website web browser app apps application program software file files folder folders desktop \
    document documents doc docs pdf sheet spreadsheet slide slides presentation email emails \
    mail inbox message messages chat post comment comments photo picture image video song music \
    playing running loading button icon menu link links url error warning popup dialog cursor \
    mouse keyboard clipboard copied selected highlighted notification notifications battery wifi \
    internet volume brightness calendar meeting meetings schedule appointment task tasks note \
    notes list table row column cell paragraph sentence line title heading subject sender total \
    price cost result results answer question code form field settings password login account \
    computer laptop mac pc printer bintana larawan litrato nakasulat nakalagay nakikita kulay \
    color colour see seeing look looks looking show showing shows shown read reading say says \
    written watch watching visible tingnan tignan basahin ipakita makita nakita do doing done \
    open opened close closed click press type write scroll go search find play pause stop send \
    sent reply forward delete remove move copy paste save saved download upload install update \
    turn set switch change make create add book order buy pay start run launch check fill draft \
    remind remember forget put get bring use help fix continue finish again back translate \
    summarize summarise summary compare print sign log call join share edit select zoom record \
    buksan isara pindutin isulat hanapin ipadala burahin tanggalin alisin gawin gawan gumawa \
    ilagay kopyahin patugtugin itigil ituloy simulan palitan baguhin idagdag dagdagan bilhin \
    bayaran sagutin ulit ulitin tulungan pwede puwede pwedeng puwedeng chrome safari firefox \
    edge brave arc word excel powerpoint outlook teams notion slack gmail google drive spotify \
    youtube netflix facebook fb messenger instagram ig tiktok twitter linkedin whatsapp telegram \
    viber discord canva photoshop premiere capcut figma finder explorer terminal calculator \
    chatgpt vscode github trello asana monday shopee lazada finished ready working installed \
    connected enabled stuck frozen typed sending opening";

/// Lower-case words. "What's" is one word, and so is "i-click".
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .map(|w| w.trim_matches('-').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// `list` is words with spaces between them.
fn is_in(word: &str, list: &str) -> bool {
    list.split(' ').any(|l| l == word)
}

fn has(words: &[String], list: &str) -> bool {
    words.iter().any(|w| is_in(w, list))
}

/// Whether the screen may matter for this request. In doubt it does.
pub fn needs_screen(text: &str) -> bool {
    // An address, a path or a mail address is something to work with.
    if text.contains("://") || text.contains(['@', '/', '\\', '\n']) && !is_sum(text) {
        return true;
    }
    if is_sum(text) {
        return false;
    }
    let all = words(text);
    if all.is_empty() || all.len() > LONGEST {
        return true;
    }
    let start = all.iter().position(|w| !is_in(w, FILLERS)).unwrap_or(0);
    let mut rest = &all[start..];
    let line = rest.join(" ");
    if let Some(t) = TELL_ME.iter().find(|t| line.starts_with(**t)) {
        rest = &rest[t.split(' ').count()..];
        if rest.is_empty() {
            return true;
        }
    } else if !is_in(&rest[0], BEGINS) && !line.starts_with("tell me ") {
        return true;
    }
    // Tagalog "'to" is "this"; the English word is harmless.
    let tagalog = has(
        rest,
        "ano anong sino sinong saan bakit paano ba ang ng magkano",
    );
    // "i-click", "paki-open", "magpadala": deeds made with a prefix.
    let deed = |w: &String| {
        (w.starts_with("i-") || w.starts_with("mag-") || w.starts_with("pag-"))
            || (w.starts_with("paki") && w.len() > 5)
    };
    has(rest, POINTS) || (tagalog && has(rest, "to tong")) || rest.iter().any(deed)
}

/// "12 * 7", "what is 15 percent of 80?", "calculate 3 plus 4".
fn is_sum(text: &str) -> bool {
    const TERMS: &str = "\
        what whats is calculate how much plus minus times x divided multiplied by percent of and \
        the square root squared point";
    let w = words(text);
    let number = |w: &String| w.chars().any(|c| c.is_ascii_digit()) && w.parse::<f64>().is_ok();
    !text.contains("://")
        && w.iter().filter(|w| number(w)).count() >= 2
        && w.iter().all(|w| number(w) || is_in(w, TERMS))
        && (w.len() > w.iter().filter(|w| number(w)).count()
            || text.contains(['+', '*', '/', '-', '\u{d7}', '\u{f7}', '%']))
}

/// A request for one plain thing whose effect can be seen at once: "open the calendar". Anything
/// that could hide more steps is not.
pub fn one_step(text: &str) -> bool {
    const DEEDS: &str = "\
        open close scroll click press minimize minimise maximize maximise launch buksan isara \
        pindutin i-open i-close i-click i-scroll i-press";
    const MORE: &str = "\
        and then also after before until plus with for to all every each both tapos saka at pati \
        pagkatapos lahat bawat para hanggang";
    const POLITE: &str = "\
        please can could would you hey ok okay now just paki nga pwede mo ba";
    if text.contains([',', ';', ':', '\n']) {
        return false;
    }
    let all = words(text);
    let start = all.iter().position(|w| !is_in(w, POLITE));
    let Some(rest) = start.map(|s| &all[s..]) else {
        return false;
    };
    rest.len() <= 6 && is_in(&rest[0], DEEDS) && !has(rest, MORE)
}

/// An answer that only says what will be done, or that something could not be seen, is not the end.
pub fn leaves_work(answer: &str) -> bool {
    const PROMISES: &[&str] = &[
        "i will",
        "i'll",
        "i am going to",
        "i'm going to",
        "let me",
        "one moment",
        "a moment",
        "right away",
        "on it",
        "give me",
        "shall i",
        "should i",
        "would you like me",
        "i can't",
        "i cannot",
        "i can not",
        "i'm unable",
        "i am unable",
        "i don't have access",
        "your screen",
        "the screen",
        "screenshot",
        "could you",
        "opening",
        "working on",
    ];
    let a = answer.to_lowercase().replace('\u{2019}', "'");
    PROMISES.iter().any(|p| a.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_questions_and_small_talk_go_without_a_picture() {
        for t in [
            "What's the capital of France?",
            "what is the capital of Australia",
            "Who wrote Noli Me Tangere?",
            "how far is the moon from the earth",
            "Why is the sky blue?",
            "Can you tell me who invented the telephone?",
            "okay so what is photosynthesis",
            "Ano ang capital ng Japan?",
            "Sino ang pambansang bayani ng Pilipinas?",
            "Bakit maalat ang dagat?",
            "ilan ang planeta",
            "ano yung meaning ng photosynthesis",
            "Thank you!",
            "salamat",
            "hello",
            "how are you?",
            "kumusta ka",
            "tell me a joke",
            "what is 15 percent of 80?",
            "what's 12 times 7",
            "120 / 4",
            "calculate 3.5 plus 4",
        ] {
            assert!(!needs_screen(t), "{t}");
        }
    }

    #[test]
    fn everything_that_may_be_about_the_screen_or_a_deed_gets_one() {
        for t in [
            "",
            "what is this?",
            "what's on my screen",
            "who sent that?",
            "what does the second paragraph say",
            "why is it red",
            "is Chrome open?",
            "what is the total",
            "how do I export",
            "how do i boil an egg",
            "what time is it",
            "what day is today",
            "open the calculator",
            "Can you open YouTube?",
            "can you zoom",
            "could you be so kind",
            "please close it",
            "what is the capital of France and open Chrome",
            "tell me what you see",
            "tell Anna the plan",
            "tell me about https://example.com",
            "what is in C:\\Users",
            "who is ada@example.com",
            "ano ito?",
            "ano 'to",
            "sino to",
            "ano ba yan",
            "ano nakasulat dito",
            "bakit ganyan",
            "buksan mo ang Chrome",
            "paki-open ng Gmail",
            "pakibasa",
            "ano ang pwedeng i-click",
            "anong oras na",
            "i-send mo na",
            "yes",
            "the blue one",
            "continue",
            "what about the other window",
            "what's next on the calendar",
            "is the file saved",
            "is Blender installed",
            "good, now send it",
            "15 80",
        ] {
            assert!(needs_screen(t), "{t}");
        }
        assert!(needs_screen(&format!("what is {}", "very ".repeat(30))));
    }

    #[test]
    fn only_a_single_plain_deed_is_one_step() {
        for t in [
            "open the calculator",
            "Can you please open Chrome?",
            "scroll down a bit",
            "buksan mo ang Notes",
            "press the blue button",
        ] {
            assert!(one_step(t), "{t}");
        }
        for t in [
            "open the calculator and add 5 to 7",
            "open Chrome, search for shoes",
            "close all the tabs",
            "reply to the email",
            "book a table",
            "buksan mo ang Notes tapos isulat mo ito",
            "open the newest report that Anna sent me yesterday",
            "please",
            "",
        ] {
            assert!(!one_step(t), "{t}");
        }
    }

    #[test]
    fn a_promise_is_not_an_answer() {
        for t in [
            "I will open it now.",
            "Right away.",
            "I\u{2019}ll look it up.",
            "I cannot see it.",
            "Shall I go on?",
        ] {
            assert!(leaves_work(t), "{t}");
        }
        for t in ["Paris.", "It is open.", "Good evening to you too."] {
            assert!(!leaves_work(t), "{t}");
        }
    }
}
