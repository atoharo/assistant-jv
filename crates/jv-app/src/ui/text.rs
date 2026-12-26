//! Text that comes from outside (ChatGPT, connections, web pages) and long documents.

/// Make outside text safe to show: no control characters, and no invisible characters that
/// reverse or hide part of a line (they could make a question read as something else).
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut n = 0;
    for c in s.chars() {
        let c = match c {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => continue,
            '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{061c}'
            | '\u{e0000}'..='\u{e007f}' => {
                continue;
            }
            c => c,
        };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        if n == max {
            out.truncate(out.trim_end().len());
            out.push('…');
            return out;
        }
        out.push(c);
        n += 1;
    }
    out.truncate(out.trim_end().len());
    out
}

/// "312 MB".
pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 10.0 || bytes == 0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// A connection's address as the person typed it: whole, https, and without a password in it.
pub fn https_url(s: &str) -> Result<String, &'static str> {
    let s = s.trim();
    let Some(rest) = s
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &s[8..])
    else {
        return Err("The address must start with https://");
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.contains('@') {
        return Err("Leave the name and password out of the address.");
    }
    let name = host.split(':').next().unwrap_or("");
    let ok = name.contains('.')
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    if !ok || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That does not look like a web address.");
    }
    Ok(format!("https://{rest}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Title,
    Text,
    Bullet,
    Blank,
}

/// One line on the screen of a long document.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub kind: Kind,
    pub text: String,
}

/// Take the Markdown marks out of a line of text.
fn plain(s: &str) -> String {
    let s = s.replace("**", "").replace("__", "").replace('`', "");
    // [text](address) -> text (address), and just the address when they are the same
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(open) = rest.find('[') {
        let tail = &rest[open + 1..];
        let link = tail.find("](").and_then(|mid| {
            let end = tail[mid + 2..].find(')')?;
            Some((&tail[..mid], &tail[mid + 2..mid + 2 + end], mid + 3 + end))
        });
        match link {
            Some((text, url, len)) if !text.contains('[') => {
                out.push_str(&rest[..open]);
                out.push_str(text);
                if url.contains("://") && !url.contains(text) {
                    out.push_str(&format!(" ({url})"));
                }
                rest = &tail[len..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out.replace("<br>", " ")
}

/// Break a document into lines that fit `width`. Every row then has the same height, so only
/// the rows on the screen need drawing, however long the document is.
pub fn rows(doc: &str, width: f32, mut char_width: impl FnMut(Kind, char) -> f32) -> Vec<Row> {
    let mut out = vec![];
    let mut fenced = false;
    // Markdown joins lines that follow each other into one paragraph.
    let mut open: Option<(Kind, String)> = None;
    let mut close = |open: &mut Option<(Kind, String)>, out: &mut Vec<Row>| {
        if let Some((kind, text)) = open.take() {
            wrap(kind, &text, width, &mut char_width, out);
        }
    };
    for raw in doc.lines() {
        let l = raw.trim_end().replace('\t', "    ");
        let t = l.trim_start();
        if t.starts_with("```") {
            close(&mut open, &mut out);
            fenced = !fenced;
            continue;
        }
        if t.is_empty() {
            close(&mut open, &mut out);
            if out.last().is_some_and(|r| r.kind != Kind::Blank) {
                out.push(Row {
                    kind: Kind::Blank,
                    text: String::new(),
                });
            }
            continue;
        }
        if fenced {
            close(&mut open, &mut out);
            open = Some((Kind::Text, l));
            close(&mut open, &mut out);
            continue;
        }
        let head = t.trim_start_matches('#');
        if head.len() < t.len() && head.starts_with(' ') {
            close(&mut open, &mut out);
            open = Some((Kind::Title, plain(head.trim())));
            close(&mut open, &mut out);
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            close(&mut open, &mut out);
            open = Some((Kind::Bullet, plain(b)));
        } else if t.starts_with('|') || t.starts_with("---") || t.starts_with("===") {
            close(&mut open, &mut out);
            open = Some((Kind::Text, plain(t)));
            close(&mut open, &mut out);
        } else {
            let t = plain(t.trim_start_matches("> "));
            match &mut open {
                // two spaces at the end of the line above, or a numbered point, start a new line
                Some((_, text)) if !numbered(&t) => {
                    text.push(' ');
                    text.push_str(&t);
                }
                _ => {
                    close(&mut open, &mut out);
                    open = Some((Kind::Text, t));
                }
            }
            if raw.ends_with("  ") {
                close(&mut open, &mut out);
            }
        }
    }
    close(&mut open, &mut out);
    while out.last().is_some_and(|r| r.kind == Kind::Blank) {
        out.pop();
    }
    out
}

fn numbered(t: &str) -> bool {
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && t[digits..].starts_with(['.', ')'])
}

fn wrap(
    kind: Kind,
    text: &str,
    width: f32,
    char_width: &mut impl FnMut(Kind, char) -> f32,
    out: &mut Vec<Row>,
) {
    let mut line = String::new();
    let mut used = 0.0;
    let mut first = true;
    let mut push = |line: &mut String| {
        let kind = if kind == Kind::Bullet && !first {
            Kind::Text
        } else {
            kind
        };
        first = false;
        let mut text = std::mem::take(line);
        text.truncate(text.trim_end().len());
        out.push(Row { kind, text });
    };
    for word in text.split_inclusive(' ') {
        let w: f32 = word.chars().map(|c| char_width(kind, c)).sum();
        let bare: f32 = word.trim_end().chars().map(|c| char_width(kind, c)).sum();
        if used + bare > width && !line.is_empty() {
            push(&mut line);
            used = 0.0;
        }
        if bare > width {
            // a long address: break it anywhere
            for c in word.chars() {
                let cw = char_width(kind, c);
                if used + cw > width && !line.is_empty() {
                    push(&mut line);
                    used = 0.0;
                }
                line.push(c);
                used += cw;
            }
        } else {
            line.push_str(word);
            used += w;
        }
    }
    if !line.trim().is_empty() {
        push(&mut line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_and_reversing_characters_are_removed() {
        assert_eq!(
            clean("Send\u{202e} it\u{0} to\nAna\t?\u{200b}", 99),
            "Send it to Ana ?"
        );
        assert_eq!(clean("  a \n\n b  ", 99), "a b");
        assert_eq!(
            clean("Kumusta, Niño — ₱5,000 👍", 99),
            "Kumusta, Niño — ₱5,000 👍"
        );
        assert_eq!(clean("abcdef", 3), "abc…");
        assert_eq!(clean("abc", 3), "abc");
        assert_eq!(clean("<b>**x**</b> [a](b)", 99), "<b>**x**</b> [a](b)");
        assert_eq!(clean("", 9), "");
    }

    #[test]
    fn only_whole_https_addresses_are_accepted() {
        assert_eq!(
            https_url(" HTTPS://Mcp.example.com/a?b=1 ").unwrap(),
            "https://Mcp.example.com/a?b=1"
        );
        assert!(https_url("https://mcp.example.com:8443/x").is_ok());
        for bad in [
            "",
            "http://example.com",
            "example.com",
            "https://",
            "https://localhost",
            "https://a b.com",
            "https://me:pw@example.com",
            "https://.com",
            "javascript:alert(1)",
            "https://exam\nple.com",
            "ééééééééé",
        ] {
            assert!(https_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(312_400_000), "312 MB");
        assert_eq!(size(1_250_000_000), "1.2 GB");
        assert_eq!(size(4_500_000), "4.5 MB");
    }

    fn texts(doc: &str, w: f32) -> Vec<(Kind, String)> {
        rows(doc, w, |_, _| 1.0)
            .into_iter()
            .map(|r| (r.kind, r.text))
            .collect()
    }

    #[test]
    fn documents_become_rows_that_fit() {
        use Kind::*;
        let got = texts(
            "# Terms\n\nOne two\nthree **four**.\n- a `b` c d\n- [site](https://x.y)\n",
            9.0,
        );
        let want = [
            (Title, "Terms"),
            (Blank, ""),
            (Text, "One two"),
            (Text, "three"),
            (Text, "four."),
            (Bullet, "a b c d"),
            (Bullet, "site"),
            (Text, "(https://"),
            (Text, "x.y)"),
        ];
        assert_eq!(got, want.map(|(k, t)| (k, t.to_string())));
        for r in rows(include_str!("../../assets/fonts/OFL.txt"), 60.0, |_, _| 1.0) {
            assert!(r.text.chars().count() <= 60, "{}", r.text);
        }
    }

    #[test]
    fn code_blocks_keep_their_marks() {
        let got = texts("```\n# not a title\n**raw**\n```\nend", 99.0);
        assert_eq!(got[0], (Kind::Text, "# not a title".into()));
        assert_eq!(got[1], (Kind::Text, "**raw**".into()));
        assert_eq!(got[2], (Kind::Text, "end".into()));
    }
}
