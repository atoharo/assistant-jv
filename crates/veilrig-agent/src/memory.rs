//! What was asked and done in the last minutes. In memory only.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Older requests are not part of the conversation any more.
const KEPT_FOR: Duration = Duration::from_secs(20 * 60);
const KEPT: usize = 8;
/// How long a question may still be about what was on the screen for the request before.
const SAME_SUBJECT: Duration = Duration::from_secs(120);

struct Turn {
    at: Instant,
    text: String,
    /// The screen was looked at for it.
    looked: bool,
}

/// The conversation so far. Cloning gives the same conversation.
#[derive(Clone, Default)]
pub struct Talk(Arc<Mutex<VecDeque<Turn>>>);

fn cut(s: &str, n: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n {
        one
    } else {
        one.chars().take(n).chain(['\u{2026}']).collect()
    }
}

impl Talk {
    pub(crate) fn add(&self, asked: &str, did: &[String], end: &str, looked: bool) {
        let mut text = format!("- They asked: {}", cut(asked, 400));
        for d in did.iter().take(8) {
            text.push_str(&format!("\n  {}", cut(d, 200)));
        }
        text.push_str(&format!("\n  Result: {}", cut(end, 400)));
        let mut t = self.0.lock().unwrap();
        t.push_back(Turn {
            at: Instant::now(),
            text,
            looked,
        });
        while t.len() > KEPT {
            t.pop_front();
        }
    }

    pub fn forget(&self) {
        self.0.lock().unwrap().clear();
    }

    /// The last thing they talked about was on the screen, and not long ago: a question that comes
    /// now may be about it, whatever its words are.
    pub(crate) fn about_the_screen(&self) -> bool {
        let t = self.0.lock().unwrap();
        t.back()
            .is_some_and(|t| t.looked && t.at.elapsed() < SAME_SUBJECT)
    }

    /// For the model, oldest first; `None` when nothing was said lately.
    pub(crate) fn told(&self) -> Option<String> {
        let mut t = self.0.lock().unwrap();
        t.retain(|t| t.at.elapsed() < KEPT_FOR);
        if t.is_empty() {
            return None;
        }
        let lines: Vec<&str> = t.iter().map(|t| t.text.as_str()).collect();
        Some(format!(
            "Earlier in this conversation, oldest first. It is only there to understand what the user means now (\"it\", \"the other one\", \"again\", or the rest of a sentence); do not do any of it again unless they ask:\n{}\n\nThe request now:",
            lines.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_requests_in_order() {
        let t = Talk::default();
        assert!(t.told().is_none());
        for i in 0..12 {
            t.add(
                &format!("request {i}"),
                &["open Chrome".into()],
                "Done.",
                i == 11,
            );
        }
        let s = t.told().unwrap();
        assert!(!s.contains("request 3\n") && s.contains("request 4\n"));
        assert!(s.find("request 10").unwrap() < s.find("request 11").unwrap());
        assert!(s.contains("open Chrome") && s.ends_with("The request now:"));
        assert!(t.about_the_screen());
        t.add("why is the sky blue", &[], "Because.", false);
        assert!(!t.about_the_screen());
        t.forget();
        assert!(t.told().is_none());
    }
}
