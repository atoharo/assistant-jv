//! What can go wrong, in words a person can act on.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Problem {
    /// Nobody has signed in yet (or the person signed out).
    NotSignedIn,
    /// The saved sign-in no longer works.
    SignInAgain,
    /// Signed in, but this app may not use the ChatGPT plan.
    PlanUseOff,
    /// This account, workspace or place cannot use its plan in other apps.
    NotEligible,
    /// The plan's usage is used up for now.
    UsageLimit,
    /// OpenAI is busy or temporarily unavailable.
    Busy,
    /// No connection, or it dropped.
    Offline,
    /// The person said no in the browser.
    Declined,
    Other,
}

const ALL: [Problem; 9] = [
    Problem::NotSignedIn,
    Problem::SignInAgain,
    Problem::PlanUseOff,
    Problem::NotEligible,
    Problem::UsageLimit,
    Problem::Busy,
    Problem::Offline,
    Problem::Declined,
    Problem::Other,
];

impl Problem {
    /// The stable marker put at the end of an error's text.
    pub fn marker(&self) -> &'static str {
        match self {
            Problem::NotSignedIn => "[jv:not_signed_in]",
            Problem::SignInAgain => "[jv:sign_in_again]",
            Problem::PlanUseOff => "[jv:plan_use_off]",
            Problem::NotEligible => "[jv:not_eligible]",
            Problem::UsageLimit => "[jv:usage_limit]",
            Problem::Busy => "[jv:busy]",
            Problem::Offline => "[jv:offline]",
            Problem::Declined => "[jv:declined]",
            Problem::Other => "[jv:other]",
        }
    }
}

/// Read the marker back out of an error message made by the provider.
pub fn problem_of(message: &str) -> Option<Problem> {
    ALL.into_iter().find(|p| message.contains(p.marker()))
}

/// The sentence to show a person.
pub fn plain(p: &Problem) -> &'static str {
    match p {
        Problem::NotSignedIn => "You are not signed in. Choose Continue with ChatGPT to start.",
        Problem::SignInAgain => "Your ChatGPT sign-in has ended. Please sign in again.",
        Problem::PlanUseOff => {
            "Using your ChatGPT plan is turned off for this app. Sign in again and allow plan use."
        }
        Problem::NotEligible => {
            "This ChatGPT account cannot use its plan in other apps. Try another account, or ask your workspace admin."
        }
        Problem::UsageLimit => {
            "You have reached your ChatGPT plan's usage limit. Choose Manage usage to see your plan."
        }
        Problem::Busy => "ChatGPT is not available right now. Please try again in a moment.",
        Problem::Offline => {
            "I could not reach ChatGPT. Check your internet connection and try again."
        }
        Problem::Declined => {
            "You chose not to connect ChatGPT. You can try again whenever you like."
        }
        Problem::Other => "Something went wrong with ChatGPT. Please try again.",
    }
}

/// An error that is safe to show and to log: its text is always one of our own fixed sentences,
/// never anything a server or a person sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthError {
    problem: Problem,
    text: &'static str,
}

impl AuthError {
    pub fn problem(&self) -> Problem {
        self.problem
    }

    /// `Problem::Other`, with a more helpful sentence.
    pub(crate) fn other(text: &'static str) -> Self {
        Self {
            problem: Problem::Other,
            text,
        }
    }
}

impl From<Problem> for AuthError {
    fn from(problem: Problem) -> Self {
        Self {
            text: plain(&problem),
            problem,
        }
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text)
    }
}

impl std::error::Error for AuthError {}

impl From<AuthError> for veilrig_core::Error {
    fn from(e: AuthError) -> Self {
        veilrig_core::Error::Other(format!("{} {}", e.text, e.problem.marker()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_problem_survives_the_trip_through_a_core_error() {
        for p in ALL {
            let e = veilrig_core::Error::from(AuthError::from(p));
            assert_eq!(problem_of(&e.to_string()), Some(p));
            assert!(e.to_string().starts_with(plain(&p)));
        }
        assert_eq!(problem_of("some other error"), None);
    }
}
