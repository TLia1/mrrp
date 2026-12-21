//! Who has asked what, and what that is in the other language. Nothing here
//! reads or writes anything.
//!
//! greetd's greeters ask, and wait for the answer. Mrrp's processes say what
//! there is to say whenever they like, so that waits here until somebody
//! has asked.

use std::collections::VecDeque;

use greetd_ipc::{AuthMessageType, ErrorType, Request, Response};
use mrrp_core::message::{FromGreeter, MAX_LEN, Program, Prompt, ToGreeter, Zeroizing};

/// A connection to the greeter, which may have several.
pub type Client = u64;

/// The longest name, answer or command that fits into a message of Mrrp's.
const LONGEST: usize = MAX_LEN - 32;

/// Something to do, in the order given.
#[derive(Debug)]
pub enum Effect {
    Reply(Client, Response),
    /// Tell the daemon.
    Tell(FromGreeter),
    /// Tell the worker that has asked.
    Answer(Zeroizing<String>),
    /// The greeter has done its work. Either it has just been told so, or
    /// nobody has used it.
    Leave {
        has_been_told: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Nobody is logging in.
    Idle,
    /// The worker has something to do, or has said something that the
    /// greeter has not asked for yet.
    Busy,
    /// The greeter has heard what the worker has said, which may want an
    /// answer.
    Told { wants_answer: bool },
    /// The password was right, and nobody has said what to start.
    Accepted,
    /// A session starts. The greeter hears of it when that can be seen:
    /// it would leave at once, and take its picture along.
    Starting,
}

/// Between a greeter that speaks greetd's language, and Mrrp.
#[derive(Debug)]
pub struct Bridge {
    attempt: u32,
    stage: Stage,
    /// Whoever has asked something and not heard the answer yet.
    waiting: Option<Client>,
    /// What the worker has said, and nobody has asked for yet.
    unheard: VecDeque<Prompt>,
    effects: Vec<Effect>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self { attempt: 0, stage: Stage::Idle, waiting: None, unheard: VecDeque::new(), effects: Vec::new() }
    }
}

impl Bridge {
    /// Whether somebody is logging in, and this is their conversation.
    pub fn expects(&self, attempt: u32) -> bool {
        self.stage != Stage::Idle && self.attempt == attempt
    }

    /// Whether a session starts. Then it does not matter that the greeter has
    /// left.
    pub fn is_starting(&self) -> bool {
        self.stage == Stage::Starting
    }

    /// The greeter asks for something.
    pub fn request(&mut self, client: Client, request: Request) -> Vec<Effect> {
        match (request, self.stage) {
            (_, Stage::Starting) => self.refuse(client, "a session is starting already"),
            (Request::CreateSession { username }, _) if username.len() > LONGEST => {
                self.refuse(client, "this name is too long");
            }
            (Request::PostAuthMessageResponse { response: Some(text) }, Stage::Told { .. }) if text.len() > LONGEST => {
                self.refuse(client, "this answer is too long");
            }
            (Request::CreateSession { username }, _) => {
                self.forget();
                self.attempt = self.attempt.wrapping_add(1);
                (self.stage, self.waiting) = (Stage::Busy, Some(client));
                // It ends the one before.
                self.tell(FromGreeter::BeginForeign { attempt: self.attempt, user: username });
            }
            (Request::PostAuthMessageResponse { response }, Stage::Told { wants_answer }) => {
                if wants_answer {
                    self.effects.push(Effect::Answer(Zeroizing::new(response.unwrap_or_default())));
                }
                (self.stage, self.waiting) = (Stage::Busy, Some(client));
                self.pass_on();
            }
            (Request::PostAuthMessageResponse { .. }, _) => self.refuse(client, "nothing has been asked"),
            (Request::StartSession { cmd, env }, Stage::Accepted) => match program(&cmd, env) {
                Some(text) => {
                    (self.stage, self.waiting) = (Stage::Starting, Some(client));
                    self.effects.push(Effect::Answer(text));
                }
                None => self.refuse(client, "the command or its environment is empty, too long or malformed"),
            },
            (Request::StartSession { .. }, _) => self.refuse(client, "nobody is logged in"),
            (Request::CancelSession, stage) => {
                self.forget();
                if stage != Stage::Idle {
                    self.tell(FromGreeter::Cancel);
                }
                self.reply(client, Response::Success);
            }
        }
        std::mem::take(&mut self.effects)
    }

    /// A connection is closed. The login goes on, perhaps on another one.
    pub fn close(&mut self, client: Client) {
        self.waiting = self.waiting.filter(|waiting| *waiting != client);
    }

    /// The worker asks, or tells something.
    pub fn prompt(&mut self, prompt: Prompt) -> Vec<Effect> {
        self.unheard.push_back(prompt);
        self.pass_on();
        std::mem::take(&mut self.effects)
    }

    /// The daemon tells something.
    pub fn daemon(&mut self, message: ToGreeter) -> Vec<Effect> {
        match message {
            ToGreeter::Ping => self.tell(FromGreeter::Alive),
            // Its last picture stays until the session has one.
            ToGreeter::Starting { .. } => self.tell(FromGreeter::FarewellShown),
            ToGreeter::Failed { reason, .. } => {
                self.unheard.clear();
                self.stage = Stage::Idle;
                if let Some(client) = self.waiting.take() {
                    self.reply(client, Response::Error { error_type: ErrorType::Error, description: reason });
                }
            }
            ToGreeter::Exit => {
                let told = self.waiting.take().filter(|_| self.stage == Stage::Starting);
                if let Some(client) = told {
                    self.reply(client, Response::Success);
                }
                self.stage = Stage::Idle;
                self.effects.push(Effect::Leave { has_been_told: told.is_some() });
            }
            // greetd has no words for these, and its greeters no need for them.
            ToGreeter::Hello { .. }
            | ToGreeter::Conversation { .. }
            | ToGreeter::Beside { .. }
            | ToGreeter::Autologin { .. }
            | ToGreeter::LoggedIn(_)
            | ToGreeter::Notice(_)
            | ToGreeter::Splash { .. } => {}
        }
        std::mem::take(&mut self.effects)
    }

    /// Passes on what the worker has said, if the greeter waits for that.
    fn pass_on(&mut self) {
        if self.stage != Stage::Busy || self.waiting.is_none() {
            return;
        }
        let Some(prompt) = self.unheard.pop_front() else { return };
        let message = |auth_message_type, auth_message| Response::AuthMessage { auth_message_type, auth_message };
        let (stage, response) = match prompt {
            Prompt::Secret(text) => (Stage::Told { wants_answer: true }, message(AuthMessageType::Secret, text)),
            Prompt::Visible(text) => (Stage::Told { wants_answer: true }, message(AuthMessageType::Visible, text)),
            Prompt::Info(text) => (Stage::Told { wants_answer: false }, message(AuthMessageType::Info, text)),
            Prompt::Error(text) => (Stage::Told { wants_answer: false }, message(AuthMessageType::Error, text)),
            Prompt::Denied { .. } => {
                let description = "wrong name or password".to_owned();
                (Stage::Idle, Response::Error { error_type: ErrorType::AuthError, description })
            }
            Prompt::Program => (Stage::Accepted, Response::Success),
        };
        self.stage = stage;
        if let Some(client) = self.waiting.take() {
            self.reply(client, response);
        }
    }

    /// The attempt is over, also for whoever still waits for something.
    fn forget(&mut self) {
        self.unheard.clear();
        self.stage = Stage::Idle;
        if let Some(client) = self.waiting.take() {
            self.refuse(client, "the login was cancelled");
        }
    }

    fn refuse(&mut self, client: Client, why: &str) {
        self.reply(client, Response::Error { error_type: ErrorType::Error, description: why.to_owned() });
    }

    fn reply(&mut self, client: Client, response: Response) {
        self.effects.push(Effect::Reply(client, response));
    }

    fn tell(&mut self, message: FromGreeter) {
        self.effects.push(Effect::Tell(message));
    }
}

/// What to start, as the worker wants to hear it. greetd, too, makes one line
/// for the shell out of it.
fn program(command: &[String], variables: Vec<String>) -> Option<Zeroizing<String>> {
    let split = |text: &String| text.split_once('=').map(|(name, value)| (name.to_owned(), value.to_owned()));
    let variables = variables.iter().map(split).collect::<Option<_>>()?;
    let text = Program { command: command.join(" "), variables }.to_text()?;
    (text.len() <= LONGEST).then(|| Zeroizing::new(text))
}

#[cfg(test)]
mod tests {
    use mrrp_core::message::VERSION;

    use super::*;

    /// One line for each effect.
    fn said(effects: Vec<Effect>) -> Vec<String> {
        let line = |effect| match effect {
            Effect::Reply(client, response) => format!("{client}: {}", serde_json::to_string(&response).unwrap()),
            Effect::Tell(message) => format!("{message:?}"),
            Effect::Answer(text) => format!("answer {:?}", text.as_str()),
            Effect::Leave { has_been_told } => format!("leave, {has_been_told}"),
        };
        effects.into_iter().map(line).collect()
    }

    fn create(user: &str) -> Request {
        Request::CreateSession { username: user.to_owned() }
    }

    fn post(response: Option<&str>) -> Request {
        Request::PostAuthMessageResponse { response: response.map(str::to_owned) }
    }

    fn start(command: &[&str], variables: &[&str]) -> Request {
        let owned = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
        Request::StartSession { cmd: owned(command), env: owned(variables) }
    }

    const SUCCESS: &str = r#"{"type":"success"}"#;

    fn message(kind: &str, text: &str) -> String {
        format!(r#"{{"type":"auth_message","auth_message_type":"{kind}","auth_message":"{text}"}}"#)
    }

    /// Of a kind that says what happened.
    fn is_error(text: &str, kind: &str) -> bool {
        text.contains(&format!(r#"{{"type":"error","error_type":"{kind}""#))
    }

    fn accepted() -> Bridge {
        let mut bridge = Bridge::default();
        bridge.request(1, create("alice"));
        bridge.prompt(Prompt::Secret("Password:".into()));
        bridge.request(1, post(Some("pw")));
        assert_eq!(said(bridge.prompt(Prompt::Program)), [format!("1: {SUCCESS}")]);
        bridge
    }

    #[test]
    fn a_login_from_the_first_question_to_the_desktop() {
        let mut bridge = Bridge::default();
        assert!(bridge.daemon(ToGreeter::Hello { version: VERSION, remembered: Default::default() }).is_empty());
        let begin = said(bridge.request(1, create("alice")));
        assert_eq!(begin, [r#"BeginForeign { attempt: 1, user: "alice" }"#]);
        assert!(bridge.expects(1) && !bridge.expects(2));
        let question = said(bridge.prompt(Prompt::Secret("Password:".into())));
        assert_eq!(question, [format!("1: {}", message("secret", "Password:"))]);
        assert_eq!(said(bridge.request(1, post(Some("pw")))), [r#"answer "pw""#]);
        assert_eq!(said(bridge.prompt(Prompt::Program)), [format!("1: {SUCCESS}")]);

        let answer = said(bridge.request(1, start(&["sway", "--debug"], &["XDG_SESSION_TYPE=wayland", "A=b=c"])));
        assert_eq!(answer, [r#"answer "sway --debug\0XDG_SESSION_TYPE=wayland\0A=b=c""#]);
        assert!(bridge.is_starting());
        // It would leave as soon as it hears that all went well.
        assert_eq!(said(bridge.daemon(ToGreeter::Starting { session: String::new(), vt: 2 })), ["FarewellShown"]);
        assert_eq!(said(bridge.daemon(ToGreeter::Ping)), ["Alive"]);
        assert_eq!(said(bridge.daemon(ToGreeter::Exit)), [format!("1: {SUCCESS}"), "leave, true".to_owned()]);
    }

    #[test]
    fn a_greeter_that_nobody_has_used_leaves_too() {
        assert_eq!(said(Bridge::default().daemon(ToGreeter::Exit)), ["leave, false"]);
        // A question without an answer is no reason to say that all went well.
        let mut bridge = Bridge::default();
        bridge.request(1, create("alice"));
        assert_eq!(said(bridge.daemon(ToGreeter::Exit)), ["leave, false"]);
    }

    #[test]
    fn one_question_at_a_time() {
        let mut bridge = Bridge::default();
        bridge.request(1, create("alice"));
        // All at once, and the greeter has asked only once.
        assert_eq!(said(bridge.prompt(Prompt::Info("Hello".into()))), [format!("1: {}", message("info", "Hello"))]);
        assert!(bridge.prompt(Prompt::Error("Oh".into())).is_empty());
        assert!(bridge.prompt(Prompt::Visible("Code".into())).is_empty());
        // Nobody has asked for these answers, so nobody gets them.
        assert_eq!(said(bridge.request(1, post(None))), [format!("1: {}", message("error", "Oh"))]);
        assert_eq!(said(bridge.request(1, post(Some("x")))), [format!("1: {}", message("visible", "Code"))]);
        assert_eq!(said(bridge.request(1, post(Some("123")))), [r#"answer "123""#]);
        let denied = said(bridge.prompt(Prompt::Denied { retry_after_ms: 2000 }));
        assert!(denied.len() == 1 && is_error(&denied[0], "auth_error"), "{denied:?}");
        assert!(!bridge.expects(1));
        assert_eq!(said(bridge.request(1, create("bob"))), [r#"BeginForeign { attempt: 2, user: "bob" }"#]);
    }

    #[test]
    fn a_login_can_be_cancelled_at_any_time() {
        let mut bridge = Bridge::default();
        assert_eq!(said(bridge.request(1, Request::CancelSession)), [format!("1: {SUCCESS}")]);
        bridge.request(1, create("alice"));
        // On another connection: this one waits for its answer.
        let cancelled = said(bridge.request(2, Request::CancelSession));
        assert!(is_error(&cancelled[0], "error") && cancelled[0].starts_with("1: "), "{cancelled:?}");
        assert_eq!(cancelled[1..], ["Cancel".to_owned(), format!("2: {SUCCESS}")]);
        assert!(!bridge.expects(1));

        let mut bridge = accepted();
        assert_eq!(said(bridge.request(1, Request::CancelSession)), ["Cancel".to_owned(), format!("1: {SUCCESS}")]);
        // Not a session that is about to be seen.
        let mut bridge = accepted();
        bridge.request(1, start(&["sway"], &[]));
        let refused = said(bridge.request(2, Request::CancelSession));
        assert!(refused.len() == 1 && is_error(&refused[0], "error"), "{refused:?}");
        assert!(bridge.is_starting());
    }

    #[test]
    fn what_comes_too_early_is_refused() {
        let mut bridge = Bridge::default();
        for request in [post(Some("pw")), start(&["sway"], &[])] {
            let refused = said(bridge.request(1, request));
            assert!(refused.len() == 1 && is_error(&refused[0], "error"), "{refused:?}");
        }
        bridge.request(1, create("alice"));
        bridge.prompt(Prompt::Secret("Password:".into()));
        let refused = said(bridge.request(1, start(&["sway"], &[])));
        assert!(refused.len() == 1 && is_error(&refused[0], "error"), "a session without a password: {refused:?}");
    }

    #[test]
    fn what_is_too_long_is_refused_and_changes_nothing() {
        let long = "x".repeat(MAX_LEN);
        let mut bridge = Bridge::default();
        let refused = said(bridge.request(1, create(&long)));
        assert!(refused.len() == 1 && is_error(&refused[0], "error"), "{refused:?}");
        bridge.request(1, create("alice"));
        bridge.prompt(Prompt::Secret("Password:".into()));
        let refused = said(bridge.request(1, post(Some(&long))));
        assert!(refused.len() == 1 && is_error(&refused[0], "error"), "{refused:?}");
        assert_eq!(said(bridge.request(1, post(Some("pw")))), [r#"answer "pw""#]);
    }

    #[test]
    fn a_command_that_is_none_is_refused() {
        let long = "x".repeat(MAX_LEN);
        let wrong: [(&[&str], &[&str]); 5] =
            [(&[], &[]), (&[" "], &[]), (&["a\0b"], &[]), (&["sway"], &["A"]), (&["sway", &long], &[])];
        for (command, variables) in wrong {
            let mut bridge = accepted();
            let refused = said(bridge.request(1, start(command, variables)));
            assert!(refused.len() == 1 && is_error(&refused[0], "error"), "{refused:?}");
            // Another one may be better.
            assert_eq!(said(bridge.request(1, start(&["sway"], &[]))), [r#"answer "sway""#]);
        }
    }

    #[test]
    fn a_session_that_does_not_start_is_an_error() {
        let mut bridge = accepted();
        bridge.request(1, start(&["swya"], &[]));
        let failed = said(bridge.daemon(ToGreeter::Failed { reason: "It ended.".into(), log: Vec::new() }));
        assert!(failed.len() == 1 && is_error(&failed[0], "error") && failed[0].contains("It ended."), "{failed:?}");
        assert_eq!(said(bridge.request(1, create("alice"))).len(), 1);
    }

    #[test]
    fn a_greeter_may_connect_again() {
        let mut bridge = Bridge::default();
        bridge.request(1, create("alice"));
        bridge.close(1);
        assert!(bridge.prompt(Prompt::Secret("Password:".into())).is_empty());
        assert_eq!(said(bridge.request(2, create("alice"))), [r#"BeginForeign { attempt: 2, user: "alice" }"#]);
        // What was said to the first one is not for the second.
        assert_eq!(said(bridge.prompt(Prompt::Visible("Code".into()))), [format!("2: {}", message("visible", "Code"))]);
    }
}
