//! The only things the user interface knows about the rest of the app. The UI draws a [`View`]
//! and sends [`Action`]s; it never touches the engine, the network or the disk itself.

/// What the hologram is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Idle,
    Listening,
    /// ChatGPT is deciding, or the app is loading.
    Thinking,
    /// Clicking and typing.
    Working,
    Speaking,
    /// Waiting for a yes or no.
    Asking,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Waiting,
    Now,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub text: String,
    pub state: StepState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TodayItem {
    /// "8:30 PM", "Late", "Today".
    pub when: String,
    pub what: String,
    pub urgent: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Permission {
    /// Not needed on this system, or allowed.
    #[default]
    Allowed,
    Missing,
    /// Cannot be checked before it is used (some microphone cases).
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Download {
    #[default]
    Needed,
    Running {
        /// Bytes received and expected, over every file together.
        done: u64,
        total: u64,
        label: String,
    },
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Account {
    #[default]
    SignedOut,
    /// The browser is open and we are waiting.
    SigningIn,
    SignedIn {
        email: String,
        /// False when the person signed in but did not allow plan use.
        plan_enabled: bool,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub url: String,
    pub connected: bool,
    pub busy: bool,
    pub problem: Option<String>,
    /// It is at Google, and the person has not given their own key yet.
    pub needs_google_key: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    pub id: String,
    pub name: String,
}

/// Saved settings the person can change.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What the person calls the assistant; also the word that wakes it. Default "JV".
    pub assistant_name: String,
    /// What the assistant calls the person.
    pub user_name: String,
    /// The version of the terms that was accepted, empty = not accepted.
    pub terms_accepted: String,
    pub setup_done: bool,
    pub greet_on_start: bool,
    pub start_small: bool,
    /// 0.8 ..= 1.4, 1.0 = the approved pace.
    pub voice_speed: f32,
    pub voice_volume: f32,
    /// 0.0 (dark) ..= 1.0 (clear).
    pub glass: f32,
    /// Answer the learned voice without the assistant's name. Does nothing before one is learned.
    pub name_free: bool,
    /// "auto" (English, Tagalog, Taglish), "en" or "tl".
    pub language: String,
    /// Empty = the first model ChatGPT offers.
    pub model: String,
    /// Window titles the assistant must never see or use.
    pub blocked: Vec<String>,
    /// Do not ask before closing windows and before buttons whose name cannot be read.
    pub full_control: bool,
    /// Check GitHub for a new version at start.
    pub check_updates: bool,
    /// The microphone was turned off by the person, and stays off after a restart or an update.
    pub muted: bool,
    /// Where the small hologram sits; None = bottom right.
    pub small_pos: Option<(f32, f32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            assistant_name: "JV".into(),
            user_name: String::new(),
            terms_accepted: String::new(),
            setup_done: false,
            greet_on_start: true,
            start_small: false,
            voice_speed: 1.0,
            voice_volume: 1.0,
            glass: 0.5,
            name_free: true,
            language: "auto".into(),
            model: String::new(),
            blocked: [
                "1Password",
                "Bitwarden",
                "LastPass",
                "Dashlane",
                "KeePass",
                "Keychain Access",
                "Passwords",
                "GCash",
                "Maya",
                "BPI",
                "BDO",
                "Metrobank",
                "UnionBank",
                "PayPal",
                "Wise",
            ]
            .map(String::from)
            .to_vec(),
            full_control: false,
            check_updates: true,
            muted: false,
            small_pos: None,
        }
    }
}

/// A question that waits for yes or no.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub text: String,
    /// Label of the yes button, such as "Yes, send it".
    pub yes: String,
}

/// Looking for a newer version, and putting it in place.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Updating {
    #[default]
    No,
    Checking,
    /// Nothing newer was found.
    Newest,
    /// 0.0 to 1.0.
    Downloading(f32),
    Installing,
    /// The new version is in place: close, and it opens by itself.
    Restart,
    Failed(String),
}

/// Learning the person's voice, so that they can leave out the name.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum KnownVoice {
    #[default]
    No,
    /// Getting ready: a small download the first time.
    Preparing,
    /// Read this aloud; `done` of `of` are finished. `again`: the last one was not clear.
    Reading {
        sentence: &'static str,
        done: usize,
        of: usize,
        again: bool,
    },
    Yes,
    Failed(String),
}

/// Everything the UI needs for one frame. Cheap to clone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    pub mode: Mode,
    /// How loud the voice (speaking) or the microphone (listening) is now, 0.0 ..= 1.0.
    pub level: f32,
    /// The big line ("Good evening.") and the smaller one under it.
    pub line: String,
    pub sub: String,
    pub side_title: String,
    pub side: Vec<Step>,
    pub today: Vec<TodayItem>,
    pub question: Option<Question>,
    /// A problem in plain words with what to do about it.
    pub problem: Option<String>,
    /// Show "Manage usage" (opens chatgpt.com/settings/usage) with the problem.
    pub usage_limit: bool,
    pub muted: bool,
    pub running: bool,

    pub settings: Settings,
    pub account: Account,
    pub models: Vec<ModelChoice>,
    pub microphone: Permission,
    pub screen: Permission,
    pub control: Permission,
    /// Voice and speech downloads (one combined progress).
    pub speech: Download,
    /// How big that download is, in bytes, so the person knows before starting it. 0 = not known.
    pub speech_bytes: u64,
    pub known_voice: KnownVoice,
    pub connections: Vec<Connection>,
    /// A newer version, if there is one.
    pub update: Option<String>,
    /// Show the pop-up about it now. False after "Later", for a day.
    pub update_due: bool,
    pub updating: Updating,
    /// How long the parts of the last answer took, in plain words, for the settings page. Empty = none yet.
    pub pace: String,
    /// Newest last: what was done, for the activity page.
    pub activity: Vec<(String, String)>,
    /// What the person asked to be remembered: (id, text).
    pub memories: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    AcceptTerms,
    /// Ask the system for a permission / open its settings page.
    AskMicrophone,
    AskScreen,
    AskControl,
    DownloadSpeech,
    LearnVoice,
    CancelLearnVoice,
    ForgetVoice,
    SignIn,
    CancelSignIn,
    SignOut,
    /// Forget this installation's registration too, and sign in with another account.
    SwitchAccount,
    FinishSetup,
    Save(Settings),
    Mute(bool),
    Stop,
    Answer(bool),
    /// Typed instead of spoken.
    Ask(String),
    Hello,
    Connect(String),
    Disconnect(String),
    AddConnection {
        name: String,
        url: String,
    },
    RemoveConnection(String),
    /// The key the person made at Google for their own account; then sign in.
    GoogleKey {
        id: String,
        secret: String,
    },
    Forget(String),
    ClearActivity,
    /// Delete every local file of the app (sign-in, memory, activity, settings).
    DeleteMyData,
    OpenUrl(String),
    DismissProblem,
    CheckUpdate,
    /// Close and open again: macOS gives some permissions only to a fresh start.
    Restart,
    /// Download the newer version, put it in place and open it.
    InstallUpdate,
    /// Close the pop-up about the newer version for now.
    LaterUpdate,
    /// The download page, when that does not work.
    OpenUpdate,
    /// The UI became small / large (the engine hides or shows its own overlays).
    Quit,
}

/// Bumped whenever TERMS.md or PRIVACY.md changes in substance: people are asked again.
pub const TERMS_VERSION: &str = "2026-12-27.2";

pub trait Backend: Send + Sync {
    fn view(&self) -> View;
    fn act(&self, action: Action);
    /// Give the backend a way to wake the UI after a change.
    fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>);
}
