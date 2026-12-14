//! The people, sessions and questions that a preview shows, and what becomes
//! of an answer. Nothing of it is real.

use std::fs::{self, File};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use clap::ValueEnum;
use mrrp_core::config::PowerAction;
use mrrp_theme::{Layout, Phase, Request, Session, User, View, Words};
use serde::Deserialize;

const DEFAULT: &str = include_str!("../made-up.toml");

/// This answer is refused, every other one is right.
const WRONG: &str = "wrong";

/// How long it takes to check an answer, and how long the session is there
/// before everything starts again.
const CHECK: Duration = Duration::from_millis(700);
const SESSION: Duration = Duration::from_millis(1800);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MadeUp {
    time: String,
    date: String,
    hostname: String,
    layouts: Vec<String>,
    power: Vec<Button>,
    notice: String,
    error: String,
    users: Vec<Person>,
    sessions: Vec<Desktop>,
    prompts: Vec<Question>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Button {
    Suspend,
    Hibernate,
    Restart,
    PowerOff,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    name: String,
    label: Option<String>,
    avatar: Option<String>,
    #[serde(default)]
    logged_in: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Desktop {
    id: String,
    label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    text: String,
    #[serde(default = "yes")]
    secret: bool,
    #[serde(default)]
    message: String,
}

fn yes() -> bool {
    true
}

impl Default for MadeUp {
    fn default() -> Self {
        Self {
            time: "12:34".to_owned(),
            date: "Monday 14 December".to_owned(),
            hostname: "wonderland".to_owned(),
            layouts: Vec::new(),
            power: Vec::new(),
            notice: "Something is wrong with the configuration.".to_owned(),
            error: "Wrong name or password.".to_owned(),
            users: Vec::new(),
            sessions: Vec::new(),
            prompts: vec![Question { text: "Password".to_owned(), secret: true, message: String::new() }],
        }
    }
}

/// What a login screen can be in the middle of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Moment {
    Idle,
    Busy,
    Prompt,
    Starting,
    Failed,
}

impl Moment {
    fn phase(self) -> Phase {
        match self {
            Self::Idle => Phase::Idle,
            Self::Busy => Phase::Busy,
            Self::Prompt => Phase::Prompt,
            Self::Starting => Phase::Starting,
            Self::Failed => Phase::Failed,
        }
    }
}

impl MadeUp {
    /// Reads `file`, or what is built in.
    pub fn load(file: Option<&Path>) -> Result<Self, String> {
        let text = match file {
            Some(file) => fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?,
            None => DEFAULT.to_owned(),
        };
        let name = file.unwrap_or(Path::new("made-up.toml"));
        let mut read: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", name.display()))?;
        let folder = name.parent().unwrap_or(Path::new(""));
        for path in read.users.iter_mut().filter_map(|user| user.avatar.as_mut()) {
            *path = folder.join(&path).to_string_lossy().into_owned();
        }
        if read.prompts.is_empty() {
            read.prompts = Self::default().prompts;
        }
        Ok(read)
    }
}

/// A login that is being played.
#[derive(Debug)]
pub struct Play {
    data: MadeUp,
    words: Rc<Words>,
    view: View,
    question: usize,
    /// What happens next, and how long from now.
    pub next: Option<(Duration, Moment)>,
}

impl Play {
    pub fn new(data: MadeUp, words: Rc<Words>) -> Self {
        let avatar = |path: &String| {
            File::open(path).map(Into::into).inspect_err(|e| eprintln!("mrrp-preview: {path}: {e}")).ok()
        };
        let user = |user: &Person| User {
            name: user.name.clone(),
            label: user.label.clone().unwrap_or_else(|| user.name.clone()),
            avatar: user.avatar.as_ref().and_then(avatar),
            is_logged_in: user.logged_in,
        };
        let session = |session: &Desktop| Session {
            id: session.id.clone(),
            label: session.label.clone().unwrap_or_else(|| session.id.clone()),
            kind: "wayland".to_owned(),
        };
        let power = |power: &Button| match power {
            Button::Suspend => PowerAction::Suspend,
            Button::Hibernate => PowerAction::Hibernate,
            Button::Restart => PowerAction::Restart,
            Button::PowerOff => PowerAction::PowerOff,
        };
        let view = View {
            users: data.users.iter().map(user).collect(),
            sessions: data.sessions.iter().map(session).collect(),
            layouts: data.layouts.iter().map(|id| Layout { id: id.clone(), label: id.clone() }).collect(),
            power: data.power.iter().map(power).collect(),
            time: data.time.clone(),
            date: data.date.clone(),
            host_name: data.hostname.clone(),
            ..View::default()
        };
        let mut play = Self { data, words, view, question: 0, next: None };
        play.go_to(Moment::Prompt);
        play
    }

    pub fn words(&self) -> Rc<Words> {
        self.words.clone()
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut View {
        &mut self.view
    }

    pub fn go_to(&mut self, moment: Moment) {
        self.next = None;
        let question = &self.data.prompts[self.question];
        self.view.phase = moment.phase();
        self.view.prompt = self.words.message(&question.text);
        self.view.prompt_secret = question.secret;
        self.view.can_start_clean = moment == Moment::Failed;
        self.view.message = match moment {
            Moment::Failed => self.words.message(&self.data.error),
            Moment::Prompt => self.words.message(&question.message),
            _ => String::new(),
        };
    }

    pub fn next_question(&mut self) {
        self.question = (self.question + 1) % self.data.prompts.len();
        self.go_to(Moment::Prompt);
    }

    pub fn toggle_notice(&mut self) {
        self.view.notice = if self.view.notice.is_empty() { self.data.notice.clone() } else { String::new() };
    }

    /// What has been waited for is there.
    pub fn go_on(&mut self) {
        let Some((_, moment)) = self.next.take() else { return };
        if self.view.phase == Phase::Starting {
            self.question = 0;
        }
        self.go_to(moment);
        if moment == Moment::Starting {
            self.next = Some((SESSION, Moment::Prompt));
        }
    }

    /// Does what a theme asks for, as far as that can be done here. Returns
    /// what would have happened otherwise.
    pub fn on(&mut self, request: Request) -> Option<String> {
        match request {
            Request::Submit(answer) => {
                self.go_to(Moment::Busy);
                let next = match answer.as_str() {
                    WRONG => Moment::Failed,
                    _ => Moment::Starting,
                };
                self.next = Some((CHECK, next));
            }
            Request::Cancel => self.go_to(Moment::Prompt),
            Request::SelectUser(index) if index < self.view.users.len() => {
                self.view.choices.user = index;
                self.go_to(Moment::Prompt);
            }
            Request::SelectUser(index) => return Some(format!("selects user {index}, and there is none")),
            Request::NextLayout => {
                self.view.layout = (self.view.layout + 1) % self.view.layouts.len().max(1);
            }
            Request::Power(action) => return Some(format!("wants to {action:?} the computer")),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_played() {
        let mut play = Play::new(MadeUp::load(None).unwrap(), Rc::default());
        assert_eq!((play.view().users.len(), play.view().prompt.as_str()), (2, "Password"));
        assert_eq!(play.on(Request::Submit(WRONG.into())), None);
        assert_eq!(play.view().phase, Phase::Busy);
        play.go_on();
        assert_eq!((play.view().phase, play.view().message.is_empty()), (Phase::Failed, false));
        play.on(Request::Submit("right".into()));
        play.go_on();
        assert_eq!(play.view().phase, Phase::Starting);
        play.go_on();
        assert_eq!((play.view().phase, play.next), (Phase::Prompt, None));
        assert!(play.on(Request::Power(PowerAction::Suspend)).is_some());
    }

    #[test]
    fn mistakes_in_the_data_have_a_line() {
        let file = std::env::temp_dir().join(format!("mrrp-made-up-{}.toml", std::process::id()));
        fs::write(&file, "time = \"x\"\nuser = 1\n").unwrap();
        let error = MadeUp::load(Some(&file)).unwrap_err();
        assert!(error.contains("line 2"), "{error}");
        fs::write(&file, "").unwrap();
        assert_eq!(Play::new(MadeUp::load(Some(&file)).unwrap(), Rc::default()).view().prompt, "Password");
        fs::remove_file(file).unwrap();
    }
}
