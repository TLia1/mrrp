//! What is going on between the person, the daemon and the worker: what has
//! been asked, what has been answered, and what the theme shows of it.
//!
//! Nothing here knows of sockets or screens. Events go in, and [`Step`]s come
//! out.

use std::collections::HashMap;
use std::rc::Rc;

use mrrp_core::message::{Prompt, ToGreeter, Zeroizing};
use mrrp_core::offer::Offer;
use mrrp_core::session::{Kind, SessionId};
use mrrp_theme::{Choices, Phase, Picture, Request, Session, User, View, Words};

/// PAM takes answers of up to 511 bytes.
const LONGEST_ANSWER: usize = 511;

/// What is shown before PAM has asked: it nearly always asks for this.
const PASSWORD: &str = "Password";

/// What to say if nobody can log in here.
const NO_SESSION: &str = "No session is installed. Ctrl+Alt+F3 may have a text login.";

/// Something for the greeter to do, in the order given.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Ask the daemon for an attempt. It may take its time.
    Begin { attempt: u32, user: String, session: SessionId, clean: bool },
    /// Tell the daemon that the attempt is over.
    Cancel,
    /// Forget the worker.
    HangUp,
    /// Answer the worker's question.
    Answer(Zeroizing<String>),
    /// Tell the daemon as soon as what is shown now is on every screen.
    SayGoodbye,
}

/// Someone to choose from.
#[derive(Debug)]
struct Entry {
    /// None: whoever types their name.
    name: Option<String>,
    label: String,
    avatar: Option<Picture>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// There is nothing to log in to.
    Idle,
    /// Asks for a name, without the worker's help.
    Name,
    /// The worker is about to ask. Nobody waits for that before typing the
    /// password.
    Begun,
    /// The worker has asked something.
    Asked,
    /// The worker has its answer.
    Checking,
    /// Somebody is logged in without a password, unless that is stopped.
    Autologin,
    /// Accepted: nothing more to type. The session is on its way to this VT.
    Leaving(u32),
}

/// The conversation of one login screen.
#[derive(Debug)]
pub struct Login {
    words: Rc<Words>,
    offer: Offer,
    entries: Vec<Entry>,
    choices: Choices,
    stage: Stage,
    /// The name that was typed, if the chosen entry asks for one.
    typed: Option<String>,
    /// Counts the attempts, to tell the one that matters from one that was
    /// given up while its socket was on the way.
    attempt: u32,
    /// Typed before it was asked for.
    ahead: Option<Zeroizing<String>>,
    prompt: String,
    secret: bool,
    message: String,
    /// What could be done instead of answering, such as touching a reader.
    /// Shown while there is no message.
    hint: String,
    /// The message is bad news. It stays until the next answer.
    failed: bool,
    /// The worker has explained itself, so "wrong password" would mislead.
    explained: bool,
    can_start_clean: bool,
    /// Who has a session already.
    logged_in: Vec<String>,
    steps: Vec<Step>,
}

impl Login {
    /// `others` is whether people may log in whom the list leaves out.
    pub fn new(offer: Offer, others: bool, mut avatars: HashMap<String, Picture>, words: Rc<Words>) -> Self {
        let mut entry = |name: &str, label: &str| {
            let avatar = avatars.remove(name);
            Entry { name: Some(name.to_owned()), label: label.to_owned(), avatar }
        };
        let mut entries: Vec<Entry> = offer
            .people
            .iter()
            .map(|person| entry(&person.name, person.full_name.as_ref().unwrap_or(&person.name)))
            .collect();
        let nobody_is_listed = entries.is_empty();
        if nobody_is_listed {
            entries.extend(offer.preselected.iter().map(|name| entry(name, name)));
        }
        if nobody_is_listed || others {
            entries.push(Entry { name: None, label: words.text("Other…"), avatar: None });
        }
        let is_preselected = |entry: &Entry| entry.name.is_some() && entry.name == offer.preselected;
        let user = entries.iter().position(is_preselected).unwrap_or(0);
        let prompt = words.text(PASSWORD);
        Self {
            words,
            offer,
            entries,
            choices: Choices { user, session: 0, clean: false },
            stage: Stage::Idle,
            typed: None,
            attempt: 0,
            ahead: None,
            prompt,
            secret: true,
            message: String::new(),
            hint: String::new(),
            failed: false,
            explained: false,
            can_start_clean: false,
            logged_in: Vec::new(),
            steps: Vec::new(),
        }
    }

    /// What has to be done since the last call.
    pub fn steps(&mut self) -> Vec<Step> {
        std::mem::take(&mut self.steps)
    }

    /// Begins, unless the daemon's first words have decided what happens.
    pub fn start(&mut self) {
        if self.stage == Stage::Idle {
            self.choose(self.choices.user);
        }
    }

    /// Whether the person can still change their mind.
    fn is_open(&self) -> bool {
        matches!(self.stage, Stage::Name | Stage::Begun | Stage::Asked)
    }

    /// The VT of the session that is starting.
    pub fn destination(&self) -> Option<u32> {
        if let Stage::Leaving(vt) = self.stage { Some(vt) } else { None }
    }

    /// Whether all goes on without anybody's help, as far as is known.
    pub fn needs_nobody(&self) -> bool {
        matches!(self.stage, Stage::Autologin | Stage::Leaving(_))
    }

    // What the person does

    pub fn request(&mut self, request: Request) {
        match request {
            Request::SelectUser(user) => self.select(Choices { user, ..self.choices }),
            Request::Submit(answer) => self.submit(Zeroizing::new(answer.to_string())),
            Request::Cancel => self.cancel(),
            // The keyboard's business, and the daemon's.
            Request::NextLayout | Request::Power(_) => {}
        }
    }

    /// The theme has changed something. If it is too late for that, the next
    /// [`Self::show`] takes it back.
    pub fn select(&mut self, choices: Choices) {
        if !self.is_open() || choices == self.choices {
            return;
        }
        if choices.user != self.choices.user {
            if choices.user < self.entries.len() {
                self.message.clear();
                self.failed = false;
                self.choose(choices.user);
            }
            return;
        }
        if choices.session < self.offer.sessions.len() {
            self.choices = choices;
        }
        // The worker has been told something else.
        if self.stage != Stage::Name {
            self.begin();
        }
    }

    /// Starts over with one of the entries, and what it had last.
    fn choose(&mut self, user: usize) {
        self.typed = None;
        self.can_start_clean = false;
        let session = self.user_at(user).map_or(Some(0), |name| self.offer.session_of(name));
        self.choices = Choices { user, session: session.unwrap_or(0), clean: false };
        if self.offer.sessions.is_empty() {
            self.stage = Stage::Idle;
            self.fail(self.words.text(NO_SESSION));
        } else if self.user().is_some() {
            self.begin();
        } else {
            self.ask_name();
        }
    }

    fn ask_name(&mut self) {
        self.hang_up();
        self.ahead = None;
        self.stage = Stage::Name;
        self.prompt = self.words.text("Name");
        self.secret = false;
    }

    fn user_at(&self, index: usize) -> Option<&str> {
        self.entries.get(index)?.name.as_deref()
    }

    /// Who logs in.
    fn user(&self) -> Option<&str> {
        self.typed.as_deref().or_else(|| self.user_at(self.choices.user))
    }

    fn submit(&mut self, answer: Zeroizing<String>) {
        if answer.len() > LONGEST_ANSWER {
            return self.fail(self.words.text("That is too long."));
        }
        match self.stage {
            Stage::Idle | Stage::Autologin | Stage::Leaving(_) => {}
            Stage::Name => {
                let name = answer.trim();
                if !name.is_empty() {
                    self.typed = Some(name.to_owned());
                    self.choices.session = self.offer.session_of(name).unwrap_or(0);
                    self.message.clear();
                    self.failed = false;
                    self.begin();
                }
            }
            // Enter alone is no password that somebody has typed ahead.
            Stage::Begun | Stage::Checking if answer.is_empty() => {}
            Stage::Begun | Stage::Checking => self.ahead = Some(answer),
            Stage::Asked => self.answer(answer),
        }
        if self.ahead.is_some() {
            self.failed = false;
            self.message.clear();
        }
    }

    fn answer(&mut self, answer: Zeroizing<String>) {
        self.stage = Stage::Checking;
        self.failed = false;
        self.message.clear();
        self.steps.push(Step::Answer(answer));
    }

    /// Back to the beginning. It may be someone else's turn.
    fn cancel(&mut self) {
        if self.destination().is_some() {
            return;
        }
        if self.stage != Stage::Idle && self.stage != Stage::Name {
            self.steps.push(Step::Cancel);
        }
        self.message.clear();
        self.failed = false;
        self.choose(self.choices.user);
    }

    // What the daemon and the worker say

    fn begin(&mut self) {
        self.hang_up();
        let (Some(user), Some(session)) = (self.user(), self.offer.sessions.get(self.choices.session)) else { return };
        let (user, session, clean) = (user.to_owned(), session.id.clone(), self.choices.clean);
        self.attempt = self.attempt.wrapping_add(1);
        self.stage = Stage::Begun;
        self.explained = false;
        self.prompt = self.words.text(PASSWORD);
        self.secret = true;
        self.steps.push(Step::Begin { attempt: self.attempt, user, session, clean });
    }

    fn hang_up(&mut self) {
        self.hint.clear();
        self.steps.push(Step::HangUp);
    }

    /// Whether the worker that comes with this attempt is the right one.
    pub fn expects(&self, attempt: u32) -> bool {
        self.stage == Stage::Begun && attempt == self.attempt
    }

    /// The same for one that tries another method. It may come late, and
    /// again.
    pub fn expects_beside(&self, attempt: u32) -> bool {
        matches!(self.stage, Stage::Begun | Stage::Asked | Stage::Checking) && attempt == self.attempt
    }

    pub fn daemon(&mut self, message: ToGreeter) {
        match message {
            ToGreeter::Starting { session, vt } => {
                self.hang_up();
                self.ahead = None;
                self.stage = Stage::Leaving(vt);
                let known = self.offer.sessions.iter().find(|known| known.id.as_str() == session);
                let label = known.map_or(&session, |known| &known.label);
                self.message = self.words.with("Starting {}…", &[label]);
                self.failed = false;
                self.steps.push(Step::SayGoodbye);
            }
            ToGreeter::Autologin { user, .. } => {
                self.hang_up();
                self.ahead = None;
                if let Some(index) = self.entries.iter().position(|entry| entry.name.as_ref() == Some(&user)) {
                    self.choices.user = index;
                }
                self.stage = Stage::Autologin;
                self.message = self.words.with("Logging {} in. Esc stops it.", &[&user]);
                self.failed = false;
            }
            ToGreeter::Failed { reason, log } => self.on_failed(&reason, &log),
            ToGreeter::LoggedIn(users) => self.logged_in = users,
            ToGreeter::Hello { .. }
            | ToGreeter::Conversation { .. }
            | ToGreeter::Beside { .. }
            | ToGreeter::Exit
            | ToGreeter::Ping
            | ToGreeter::Notice(_)
            | ToGreeter::Splash { .. } => {}
        }
    }

    /// No session, so the login screen goes on. Probably the same person
    /// tries again, and the same session.
    fn on_failed(&mut self, reason: &str, log: &[String]) {
        let session_failed = self.destination().is_some() || !log.is_empty();
        self.ahead = None;
        self.choices.clean = false;
        if self.offer.sessions.is_empty() {
            self.stage = Stage::Idle;
        } else if self.user().is_some() {
            self.begin();
        } else {
            self.ask_name();
        }
        self.can_start_clean = session_failed;
        let reason = self.words.message(reason);
        let lines: Vec<String> =
            std::iter::once(reason.as_str()).chain(log.iter().map(String::as_str)).map(printable).collect();
        self.fail(lines.join("\n"));
    }

    fn fail(&mut self, message: String) {
        self.message = message;
        self.failed = true;
    }

    pub fn prompt(&mut self, prompt: Prompt) {
        match prompt {
            Prompt::Secret(text) => {
                self.ask(&text, true);
                if let Some(ahead) = self.ahead.take() {
                    self.answer(ahead);
                }
            }
            Prompt::Visible(text) => {
                // What was typed ahead was meant to stay unseen.
                self.ahead = None;
                self.ask(&text, false);
            }
            Prompt::Info(text) => {
                self.message = self.words.message(&printable(&text));
                self.failed = false;
            }
            Prompt::Error(text) => {
                self.explained = true;
                self.fail(self.words.message(&printable(&text)));
            }
            Prompt::Denied { .. } => {
                let explained = self.explained;
                // The same user again: the daemon applies the delay.
                self.begin();
                // Whoever has corrected themselves already needs no telling.
                if !explained && self.ahead.is_none() {
                    self.fail(self.words.text("Wrong name or password."));
                }
            }
            // Only for a login screen that has not said what it wants.
            Prompt::Program => {}
        }
    }

    /// From a worker that tries another method. Nobody can answer it here: if
    /// it is content, the daemon says so.
    pub fn beside(&mut self, prompt: Prompt) {
        match prompt {
            Prompt::Info(text) => self.hint = printable(&text),
            Prompt::Error(text) => self.fail(printable(&text)),
            Prompt::Denied { .. } | Prompt::Secret(_) | Prompt::Visible(_) | Prompt::Program => {}
        }
    }

    /// What it wanted is of no use any more.
    pub fn beside_is_gone(&mut self) {
        self.hint.clear();
    }

    fn ask(&mut self, text: &str, secret: bool) {
        self.stage = Stage::Asked;
        self.secret = secret;
        self.prompt = self.words.message(&printable(text.trim_end().trim_end_matches(':')));
    }

    // What there is to see

    /// Fills in all that concerns the conversation.
    pub fn show(&self, view: &mut View) {
        view.users = self.entries.iter().enumerate().map(|(index, entry)| self.described(index, entry)).collect();
        let nobody_is_named = self.entries.iter().all(|entry| entry.name.is_none());
        if nobody_is_named && self.typed.is_none() {
            view.users.clear();
        }
        view.choices = self.choices;
        view.phase = match self.stage {
            Stage::Leaving(_) => Phase::Starting,
            Stage::Checking | Stage::Autologin => Phase::Busy,
            // It is on its way.
            Stage::Begun if self.ahead.is_some() => Phase::Busy,
            Stage::Idle if !self.failed => Phase::Idle,
            _ if self.failed => Phase::Failed,
            _ => Phase::Prompt,
        };
        view.prompt.clone_from(&self.prompt);
        view.prompt_secret = self.secret;
        view.message.clone_from(if self.message.is_empty() { &self.hint } else { &self.message });
        view.can_start_clean = self.can_start_clean;
    }

    fn described(&self, index: usize, entry: &Entry) -> User {
        let typed = self.typed.as_ref().filter(|_| index == self.choices.user);
        let label = typed.unwrap_or(&entry.label).clone();
        let name = entry.name.clone().unwrap_or_default();
        let is_logged_in = self.logged_in.contains(typed.unwrap_or(&name));
        User { name, label, avatar: entry.avatar.clone().filter(|_| typed.is_none()), is_logged_in }
    }

    /// The sessions there are, which never change.
    pub fn sessions(&self) -> Vec<Session> {
        let describe = |session: &mrrp_core::session::Session| Session {
            id: session.id.to_string(),
            label: session.label.clone(),
            kind: if session.id.kind() == Kind::X11 { "x11" } else { "wayland" }.to_owned(),
        };
        self.offer.sessions.iter().map(describe).collect()
    }
}

/// Text from a PAM module or a session's log can hold anything.
fn printable(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() && c != '\n' { ' ' } else { c }).collect();
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mrrp_core::config::Config;
    use mrrp_core::offer::Person;
    use mrrp_core::session::{Locale, Session as Installed};
    use mrrp_core::state::State;

    use super::*;

    fn id(name: &str) -> SessionId {
        SessionId::try_from(name.to_owned()).unwrap()
    }

    fn offer(people: &[&str], sessions: &[&str]) -> Offer {
        let mut remembered = State::default();
        remembered.remember("alice", Some(&id("sway")));
        remembered.remember("bob", None);
        let people = people
            .iter()
            .map(|name| Person { name: (*name).to_owned(), full_name: None, home: PathBuf::new() })
            .collect();
        let installed = |name: &&str| Installed {
            id: id(name),
            label: name.to_uppercase(),
            program: "/bin/true".to_owned(),
            args: Vec::new(),
            desktop_names: Vec::new(),
            listed: true,
        };
        Offer::new(&Config::default(), remembered, people, sessions.iter().map(installed).collect())
    }

    /// Remembers bob as the last user, and sway as alice's last session.
    fn login() -> Login {
        let mut login = Login::new(offer(&["alice", "bob"], &["mango", "sway"]), false, HashMap::new(), Rc::default());
        login.start();
        login
    }

    fn begin(attempt: u32, user: &str, session: &str, clean: bool) -> Vec<Step> {
        vec![Step::HangUp, Step::Begin { attempt, user: user.to_owned(), session: id(session), clean }]
    }

    fn answer(text: &str) -> Vec<Step> {
        vec![Step::Answer(Zeroizing::new(text.to_owned()))]
    }

    fn submit(login: &mut Login, text: &str) {
        login.request(Request::Submit(text.into()));
    }

    fn view(login: &Login) -> View {
        let mut view = View::default();
        login.show(&mut view);
        view
    }

    fn phase(login: &Login) -> (Phase, String) {
        let view = view(login);
        (view.phase, view.message)
    }

    fn ask(login: &mut Login) {
        login.prompt(Prompt::Secret("Password: ".to_owned()));
    }

    const DENIED: Prompt = Prompt::Denied { retry_after_ms: 2000 };

    #[test]
    fn a_password_is_asked_for_and_checked() {
        let mut login = login();
        assert_eq!(login.steps(), begin(1, "bob", "mango", false));
        assert!(login.expects(1) && !login.expects(0));
        ask(&mut login);
        assert_eq!((view(&login).prompt.as_str(), view(&login).prompt_secret), ("Password", true));
        assert_eq!(phase(&login), (Phase::Prompt, String::new()));
        submit(&mut login, "pêw");
        assert_eq!(login.steps(), answer("pêw"));
        assert_eq!(phase(&login).0, Phase::Busy);
        login.daemon(ToGreeter::Starting { session: "mango".to_owned(), vt: 2 });
        assert_eq!(login.steps(), [Step::HangUp, Step::SayGoodbye]);
        assert_eq!(phase(&login), (Phase::Starting, "Starting MANGO…".to_owned()));
        assert_eq!((login.destination(), login.needs_nobody()), (Some(2), true));
        // It is too late for anything else.
        login.request(Request::Cancel);
        submit(&mut login, "x");
        login.select(Choices { user: 0, session: 1, clean: true });
        assert_eq!(login.steps(), []);
    }

    #[test]
    fn it_speaks_the_language_of_the_system() {
        let words = Rc::new(Words::find(&Locale::from_name("fr_FR.UTF-8"), None));
        let mut login = Login::new(offer(&["alice"], &["mango"]), true, HashMap::new(), words);
        login.start();
        assert_eq!(
            (view(&login).prompt.as_str(), view(&login).users[1].label.as_str()),
            ("Mot de passe", "Autre utilisateur…")
        );
        ask(&mut login);
        assert_eq!(view(&login).prompt, "Mot de passe");
        login.prompt(DENIED);
        assert_eq!(phase(&login).1, "Nom ou mot de passe incorrect.");
        login.prompt(Prompt::Error("root cannot log in here".to_owned()));
        assert_eq!(phase(&login).1, "root ne peut pas se connecter ici");
        // Nobody has translated what comes from elsewhere.
        login.prompt(Prompt::Secret("Verification code: ".to_owned()));
        assert_eq!(view(&login).prompt, "Verification code");
        let reason = "The session has shown nothing for 30 s. It is still running. Log in again to return to it.";
        login.daemon(ToGreeter::Failed { reason: reason.to_owned(), log: vec!["no GPU".to_owned()] });
        let said = phase(&login).1;
        assert!(
            said.starts_with("La session n’a rien affiché depuis 30 s. ") && said.ends_with("revenir.\nno GPU"),
            "{said}"
        );
        login.daemon(ToGreeter::Starting { session: "mango".to_owned(), vt: 2 });
        assert_eq!(phase(&login).1, "Démarrage de MANGO…");
    }

    #[test]
    fn a_wrong_password_is_asked_for_again() {
        let mut login = login();
        ask(&mut login);
        submit(&mut login, "wrong");
        login.steps();
        login.prompt(DENIED);
        assert_eq!(login.steps(), begin(2, "bob", "mango", false));
        assert_eq!(phase(&login), (Phase::Failed, "Wrong name or password.".to_owned()));
        ask(&mut login);
        assert_eq!(phase(&login).0, Phase::Failed, "nobody has had the time to read it");
        submit(&mut login, "right");
        assert_eq!(phase(&login), (Phase::Busy, String::new()));
        assert_eq!(login.steps(), answer("right"));
    }

    #[test]
    fn the_worker_knows_better_why() {
        let mut login = login();
        ask(&mut login);
        submit(&mut login, "pw");
        login.prompt(Prompt::Error("Your account has expired\x07".to_owned()));
        login.prompt(DENIED);
        assert_eq!(phase(&login), (Phase::Failed, "Your account has expired".to_owned()));
        login.prompt(DENIED);
        assert_eq!(phase(&login).1, "Wrong name or password.");
    }

    #[test]
    fn a_fingerprint_reader_only_has_something_to_say() {
        let mut login = login();
        assert!(login.expects_beside(1) && !login.expects_beside(2));
        ask(&mut login);
        assert!(login.expects_beside(1), "it may be started again");
        login.beside(Prompt::Info("Touch the reader".to_owned()));
        assert_eq!(phase(&login), (Phase::Prompt, "Touch the reader".to_owned()));
        login.beside(Prompt::Error("Another finger".to_owned()));
        assert_eq!(phase(&login), (Phase::Failed, "Another finger".to_owned()));
        login.beside(DENIED);
        assert_eq!(login.steps(), begin(1, "bob", "mango", false), "the password is no longer asked for");
        // Bad news about the password comes first, and the hint stays.
        submit(&mut login, "pw");
        assert_eq!(phase(&login), (Phase::Busy, "Touch the reader".to_owned()));
        login.beside_is_gone();
        assert_eq!(phase(&login), (Phase::Busy, String::new()));
        assert_eq!(login.steps(), answer("pw"));
        // Whatever it wanted ends with the attempt.
        login.beside(Prompt::Info("Touch the reader".to_owned()));
        login.prompt(DENIED);
        assert_eq!(phase(&login).1, "Wrong name or password.");
        submit(&mut login, "pw");
        assert_eq!(phase(&login).1, "");
    }

    #[test]
    fn a_password_can_be_typed_before_it_is_asked_for() {
        let mut login = login();
        login.steps();
        submit(&mut login, "");
        assert_eq!(phase(&login).0, Phase::Prompt);
        submit(&mut login, "pw");
        assert_eq!((login.steps(), phase(&login).0), (vec![], Phase::Busy));
        ask(&mut login);
        assert_eq!(login.steps(), answer("pw"));
        // Also the next one, while this one is being checked.
        submit(&mut login, "pw2");
        login.prompt(DENIED);
        assert_eq!(login.steps(), begin(2, "bob", "mango", false));
        ask(&mut login);
        assert_eq!(login.steps(), answer("pw2"));
        assert_eq!(phase(&login), (Phase::Busy, String::new()));
    }

    #[test]
    fn what_was_typed_ahead_is_never_shown() {
        let mut login = login();
        submit(&mut login, "pw");
        login.steps();
        login.prompt(Prompt::Visible("One-time code: ".to_owned()));
        assert_eq!(login.steps(), []);
        assert_eq!((view(&login).prompt.as_str(), view(&login).prompt_secret), ("One-time code", false));
        assert_eq!(phase(&login).0, Phase::Prompt);
        submit(&mut login, "123456");
        assert_eq!(login.steps(), answer("123456"));
    }

    #[test]
    fn another_user_brings_their_last_session() {
        let mut login = login();
        login.steps();
        login.request(Request::SelectUser(0));
        assert_eq!(login.steps(), begin(2, "alice", "sway", false));
        assert_eq!(view(&login).choices, Choices { user: 0, session: 1, clean: false });
        login.request(Request::SelectUser(7));
        login.request(Request::SelectUser(0));
        assert_eq!(login.steps(), []);
        // The theme may also change the number itself.
        login.select(Choices { user: 1, session: 1, clean: false });
        assert_eq!(login.steps(), begin(3, "bob", "mango", false));
    }

    #[test]
    fn the_worker_hears_of_another_session() {
        let mut login = login();
        login.steps();
        ask(&mut login);
        login.select(Choices { user: 1, session: 1, clean: false });
        assert_eq!(login.steps(), begin(2, "bob", "sway", false));
        // Not while it is checking the password.
        ask(&mut login);
        submit(&mut login, "pw");
        login.steps();
        login.select(Choices { user: 1, session: 0, clean: false });
        assert_eq!((login.steps(), view(&login).choices.session), (vec![], 1));
    }

    #[test]
    fn escape_goes_back_to_the_beginning() {
        let mut login = login();
        login.select(Choices { user: 1, session: 1, clean: false });
        ask(&mut login);
        submit(&mut login, "pw");
        login.steps();
        login.request(Request::Cancel);
        let mut steps = vec![Step::Cancel];
        steps.extend(begin(3, "bob", "mango", false));
        assert_eq!(login.steps(), steps);
        assert_eq!(phase(&login), (Phase::Prompt, String::new()));
    }

    #[test]
    fn a_name_can_be_typed() {
        // Nobody is named, and two people have been here.
        let mut login = Login::new(offer(&["alice"; 20], &["mango", "sway"]), false, HashMap::new(), Rc::default());
        login.start();
        let offered: Vec<String> = view(&login).users.into_iter().map(|user| user.label).collect();
        assert_eq!(offered, ["Other…"; 0]);
        assert_eq!((view(&login).prompt.as_str(), view(&login).prompt_secret), ("Name", false));
        submit(&mut login, " ");
        assert_eq!(login.steps(), [Step::HangUp]);
        submit(&mut login, " alice ");
        assert_eq!(login.steps(), begin(1, "alice", "sway", false));
        assert_eq!(view(&login).users[0].label, "alice");
        ask(&mut login);
        submit(&mut login, "pw");
        login.prompt(DENIED);
        login.steps();
        assert_eq!(view(&login).prompt, "Password", "the name was not the problem");
        login.request(Request::Cancel);
        assert_eq!(login.steps(), [Step::Cancel, Step::HangUp]);
        assert_eq!((view(&login).prompt.as_str(), view(&login).users.len()), ("Name", 0));
    }

    #[test]
    fn those_who_are_not_listed_type_their_name() {
        let mut login = Login::new(offer(&["alice", "bob"], &["mango"]), true, HashMap::new(), Rc::default());
        login.start();
        assert_eq!(view(&login).users.len(), 3);
        login.steps();
        login.request(Request::SelectUser(2));
        assert_eq!(login.steps(), [Step::HangUp]);
        assert_eq!(view(&login).prompt, "Name");
        submit(&mut login, "root");
        assert_eq!(login.steps(), begin(2, "root", "mango", false));
    }

    #[test]
    fn a_session_that_fails_can_be_tried_without_the_shell() {
        let mut login = login();
        ask(&mut login);
        submit(&mut login, "pw");
        login.daemon(ToGreeter::Starting { session: "mango".to_owned(), vt: 2 });
        login.steps();
        assert!(!view(&login).can_start_clean);
        login.daemon(ToGreeter::Failed { reason: "It ended.".to_owned(), log: vec!["no\tGPU".to_owned()] });
        assert_eq!(login.steps(), begin(2, "bob", "mango", false));
        assert_eq!(phase(&login), (Phase::Failed, "It ended.\nno GPU".to_owned()));
        assert!(view(&login).can_start_clean);
        assert_eq!((login.destination(), login.needs_nobody()), (None, false));
        login.select(Choices { user: 1, session: 0, clean: true });
        assert_eq!(login.steps(), begin(3, "bob", "mango", true));
        assert_eq!(phase(&login).0, Phase::Failed);
        // It is for that one person.
        login.request(Request::SelectUser(0));
        assert!(!view(&login).can_start_clean && !view(&login).choices.clean);
    }

    #[test]
    fn what_the_daemon_says_first_comes_before_the_first_attempt() {
        let mut login = Login::new(offer(&["alice", "bob"], &["mango"]), false, HashMap::new(), Rc::default());
        login.daemon(ToGreeter::Autologin { user: "alice".to_owned(), splash: true });
        login.start();
        assert_eq!(login.steps(), [Step::HangUp]);
        assert_eq!((phase(&login).0, view(&login).choices.user), (Phase::Busy, 0));
        assert!(login.needs_nobody());
        // Nothing can be typed for it, but it can be stopped.
        submit(&mut login, "pw");
        assert_eq!(login.steps(), []);
        login.request(Request::Cancel);
        let mut steps = vec![Step::Cancel];
        steps.extend(begin(1, "alice", "mango", false));
        assert_eq!(login.steps(), steps);
        assert!(!login.needs_nobody());

        let mut login = Login::new(offer(&["alice", "bob"], &["mango"]), false, HashMap::new(), Rc::default());
        login.daemon(ToGreeter::Failed { reason: "It ended.".to_owned(), log: Vec::new() });
        login.start();
        assert_eq!(login.steps(), begin(1, "bob", "mango", false));
        assert_eq!(phase(&login).1, "It ended.");
    }

    #[test]
    fn who_is_logged_in_has_a_mark() {
        let mut login = login();
        login.daemon(ToGreeter::LoggedIn(vec!["bob".to_owned(), "root".to_owned()]));
        let marks: Vec<bool> = view(&login).users.iter().map(|user| user.is_logged_in).collect();
        assert_eq!(marks, [false, true]);
        login.daemon(ToGreeter::LoggedIn(Vec::new()));
        assert!(!view(&login).users[1].is_logged_in);
    }

    #[test]
    fn without_a_session_there_is_nothing_to_ask() {
        let mut login = Login::new(offer(&["alice"], &[]), false, HashMap::new(), Rc::default());
        login.start();
        submit(&mut login, "pw");
        login.request(Request::Cancel);
        login.select(Choices { user: 0, session: 3, clean: true });
        assert_eq!(login.steps(), []);
        assert_eq!(phase(&login), (Phase::Failed, NO_SESSION.to_owned()));
        assert!(login.sessions().is_empty());
    }

    #[test]
    fn an_answer_that_pam_would_cut_is_not_sent() {
        let mut login = login();
        ask(&mut login);
        login.steps();
        submit(&mut login, &"x".repeat(LONGEST_ANSWER + 1));
        assert_eq!((login.steps(), phase(&login).0), (vec![], Phase::Failed));
        submit(&mut login, &"x".repeat(LONGEST_ANSWER));
        assert_eq!(login.steps(), answer(&"x".repeat(LONGEST_ANSWER)));
    }
}
