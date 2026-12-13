//! `mrrpd text-greeter`: a name and a password on a plain console.
//!
//! The first greeter, and later the one that still works when the graphical
//! one does not. It uses ASCII only: a console font may have nothing else.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};

use mrrp_core::config::{Config, Problem, Severity};
use mrrp_core::message::{Answer, FromGreeter, Prompt, ToGreeter, VERSION, Zeroizing};
use mrrp_core::offer::{Offer, Person};
use mrrp_core::session::{self, Locale, Session};
use mrrp_core::state::State;
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::socket::Socket;
use mrrp_sys::user::User;
use mrrp_sys::{process, terminal};

use crate::During;
use crate::channel::{Channel, Received};
use crate::keys::{Decoder, Key};

/// PAM takes answers of up to 511 bytes.
const LONGEST_ANSWER: usize = 511;

/// What the poller knows the descriptors by.
const KEYBOARD: u64 = 0;
const DAEMON: u64 = 1;
const WORKER: u64 = 2;

pub fn run() -> io::Result<()> {
    let daemon: Channel<FromGreeter, ToGreeter> = process::inherited_socket()?.into();
    process::forbid_core_dumps().during("forbidding core dumps")?;
    let remembered = match daemon.receive()? {
        Some((ToGreeter::Hello { version: VERSION, remembered }, _)) => remembered,
        Some((ToGreeter::Hello { version, .. }, _)) => {
            return Err(io::Error::other(format!("the daemon speaks version {version}, this is {VERSION}")));
        }
        Some(_) => return Err(io::Error::other("the first message is no greeting")),
        None => return Ok(()),
    };
    let (config, problems) = Config::load();
    let keyboard = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    terminal::read_keys(&keyboard).during("setting up the terminal")?;
    let poller = Poller::new()?;
    poller.add(&keyboard, Interest::Read, KEYBOARD)?;
    poller.add(&daemon, Interest::Read, DAEMON)?;

    let mut greeter = Greeter {
        daemon,
        worker: None,
        attempt: 0,
        poller,
        offer: offer(&config, remembered),
        chosen: None,
        clean: false,
        screen: Screen::new(io::stdout()),
        dialogue: Dialogue::new(),
    };
    greeter.welcome(&problems)?;
    // What it says first, such as why the last session ended.
    if !greeter.daemon_messages()? {
        return Ok(());
    }
    if greeter.dialogue.stage == Stage::Name && !greeter.screen.in_prompt {
        greeter.ask_name()?;
    }
    greeter.daemon.send(&FromGreeter::FirstFrame)?;
    let mut decoder = Decoder::default();
    loop {
        for source in greeter.poller.wait(None)? {
            match source {
                KEYBOARD => {
                    let mut bytes = Zeroizing::new([0; 256]);
                    let len = (&keyboard).read(&mut bytes[..])?;
                    if len == 0 {
                        return Err(io::Error::other("the terminal is gone"));
                    }
                    // One by one, so that a password is in no list on the way.
                    let mut result = Ok(());
                    decoder.feed(&bytes[..len], |key| {
                        if result.is_ok() {
                            result = greeter.key(key);
                        }
                    });
                    result?;
                }
                DAEMON => {
                    if !greeter.daemon_messages()? {
                        return Ok(());
                    }
                }
                _ => greeter.worker_message()?,
            }
        }
    }
}

/// Looks up who and what there is.
fn offer(config: &Config, remembered: State) -> Offer {
    let people = User::all().unwrap_or_else(|e| {
        log!("listing the users: {e}");
        Vec::new()
    });
    let people = people
        .into_iter()
        .filter(|user| config.users.includes(&user.name, user.uid, &user.shell))
        .map(|user| Person { name: user.name, full_name: user.full_name })
        .collect();
    let (installed, broken) = session::installed(&Locale::system());
    for (file, why) in broken {
        log!("{}: {why}", file.display());
    }
    Offer::new(config, remembered, people, installed)
}

/// The worst of what is wrong with the configuration, in one line.
fn summary(problems: &[Problem]) -> Option<String> {
    let worst = problems.iter().find(|problem| problem.severity == Severity::Error).or(problems.first())?;
    Some(match problems.len() - 1 {
        0 => worst.to_string(),
        more => format!("{worst} (and {more} more, see \"mrrp check\")"),
    })
}

/// What is going on between the person and the worker.
#[derive(Debug, Default, PartialEq, Eq)]
enum Stage {
    /// Typing the name.
    #[default]
    Name,
    /// The worker thinks, or the daemon waits before the next attempt.
    Waiting,
    /// The worker has asked something.
    Asked { secret: bool },
    /// Accepted: nothing more to type.
    Leaving,
}

struct Greeter {
    daemon: Channel<FromGreeter, ToGreeter>,
    worker: Option<Channel<Answer, Prompt>>,
    /// Counts the attempts, to tell the one that matters from one that was
    /// cancelled while its answer was on the way.
    attempt: u32,
    poller: Poller,
    offer: Offer,
    /// Which of the sessions was chosen, if any was.
    chosen: Option<usize>,
    /// The next session does without what the user's shell sets.
    clean: bool,
    screen: Screen<io::Stdout>,
    dialogue: Dialogue,
}

/// The part of the greeter's state that does not involve other processes.
struct Dialogue {
    stage: Stage,
    /// Who is logging in.
    user: String,
    /// What has been typed at the prompt that is shown, or while waiting
    /// for the next one: nobody waits for a worker to start before typing
    /// the password.
    line: Line,
    /// Enter was pressed while waiting.
    ahead: bool,
    /// The worker has explained itself, so "wrong password" would mislead.
    explained: bool,
}

/// What a key leads to.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    None,
    /// Show the character that was typed.
    Echo(char),
    /// Take back this many characters from the screen.
    Erase(usize),
    /// The line is complete.
    Submit,
    /// Back to the name.
    Cancel,
    /// Choose the next session.
    Session,
    /// With or without the shell's settings.
    Clean,
}

impl Dialogue {
    fn new() -> Self {
        Self { stage: Stage::Name, user: String::new(), line: Line::new(), ahead: false, explained: false }
    }

    fn key(&mut self, key: Key) -> Step {
        let visible = matches!(self.stage, Stage::Name | Stage::Asked { secret: false });
        match (&self.stage, key) {
            (Stage::Leaving, _) => Step::None,
            (Stage::Name, Key::Escape) => self.erase(true),
            (_, Key::Escape) => Step::Cancel,
            (Stage::Waiting, Key::Enter) => {
                self.ahead = true;
                Step::None
            }
            // Enter ends what was typed ahead. The rest has no prompt to go to.
            (Stage::Waiting, _) if self.ahead => Step::None,
            (_, Key::Enter) => Step::Submit,
            (_, Key::Char(c)) if self.line.push(c) && visible => Step::Echo(c),
            (_, Key::Char(_)) => Step::None,
            (_, Key::Backspace) if self.line.pop() && visible => Step::Erase(1),
            (_, Key::Backspace) => Step::None,
            (_, Key::Clear) => self.erase(visible),
            (Stage::Name, Key::Tab) => Step::Session,
            (Stage::Name, Key::Clean) => Step::Clean,
            // The worker has been told already.
            (_, Key::Tab | Key::Clean) => Step::None,
        }
    }

    fn erase(&mut self, visible: bool) -> Step {
        let count = self.line.text.chars().count();
        self.line = Line::new();
        if visible { Step::Erase(count) } else { Step::None }
    }

    /// The worker asks. Returns whether the answer is already there.
    fn asked(&mut self, secret: bool) -> bool {
        self.stage = Stage::Asked { secret };
        let ahead = std::mem::take(&mut self.ahead);
        // What was typed ahead was meant to stay unseen.
        if !secret {
            self.line = Line::new();
        }
        secret && ahead
    }

    /// Waits for the worker, with nothing typed yet.
    fn wait(&mut self) {
        self.stage = Stage::Waiting;
        self.line = Line::new();
        self.ahead = false;
    }

    fn name(&mut self) {
        self.wait();
        self.stage = Stage::Name;
    }
}

impl Greeter {
    fn welcome(&mut self, problems: &[Problem]) -> io::Result<()> {
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        self.screen.line(&format!("Mrrp on {}", host.trim()))?;
        if let Some(summary) = summary(problems) {
            self.screen.line(&summary)?;
        }
        let names: Vec<String> = self.offer.people.iter().map(described).collect();
        if !names.is_empty() {
            self.screen.line(&format!("Users: {}", names.join(", ")))?;
        }
        match &self.offer.sessions[..] {
            [] => self.screen.line(NO_SESSION)?,
            [_] => {}
            _ => self.screen.line("Tab chooses another session.")?,
        }
        self.screen.line("Esc goes back to the name.")?;
        self.screen.line("")
    }

    fn ask_name(&mut self) -> io::Result<()> {
        self.dialogue.name();
        self.prompt_for_name()
    }

    /// Asks for the name, with what has been typed of it so far.
    fn prompt_for_name(&mut self) -> io::Result<()> {
        match &self.offer.preselected {
            Some(user) => self.screen.prompt(&format!("Name [{user}]:"))?,
            None => self.screen.prompt("Name:")?,
        }
        self.dialogue.line.text.chars().try_for_each(|c| self.screen.echo(c))
    }

    /// Who logs in if Enter is pressed now.
    fn user(&self) -> Option<&str> {
        match self.dialogue.line.text.trim() {
            "" => self.offer.preselected.as_deref(),
            typed => Some(typed),
        }
    }

    /// What starts if that user logs in.
    fn session_of(&self, user: &str) -> Option<(usize, &Session)> {
        let at = self.chosen.or_else(|| self.offer.session_of(user))?;
        Some((at, self.offer.sessions.get(at)?))
    }

    fn choose_next_session(&mut self) -> io::Result<()> {
        let Some((at, _)) = self.session_of(self.user().unwrap_or_default()) else { return Ok(()) };
        let at = (at + 1) % self.offer.sessions.len();
        self.chosen = Some(at);
        let line = format!("Session: {}", self.offer.sessions[at].label);
        self.screen.line(&line)?;
        self.prompt_for_name()
    }

    fn toggle_clean(&mut self) -> io::Result<()> {
        self.clean = !self.clean;
        let how = if self.clean { "without" } else { "with" };
        self.screen.line(&format!("The session starts {how} your shell's settings."))?;
        self.prompt_for_name()
    }

    fn key(&mut self, key: Key) -> io::Result<()> {
        match self.dialogue.key(key) {
            Step::None => Ok(()),
            Step::Echo(c) => self.screen.echo(c),
            Step::Erase(count) => self.screen.erase(count),
            Step::Submit => self.submit(),
            Step::Cancel => {
                self.daemon.send(&FromGreeter::Cancel)?;
                self.hang_up()?;
                self.screen.end_prompt()?;
                // It may be someone else's turn.
                self.chosen = None;
                self.clean = false;
                self.ask_name()
            }
            Step::Session => self.choose_next_session(),
            Step::Clean => self.toggle_clean(),
        }
    }

    fn submit(&mut self) -> io::Result<()> {
        if self.dialogue.stage == Stage::Name {
            let Some(user) = self.user().map(str::to_owned) else { return Ok(()) };
            if self.offer.sessions.len() > 1
                && let Some((_, session)) = self.session_of(&user)
            {
                let line = format!("Session: {}", session.label);
                self.screen.line(&line)?;
            }
            self.screen.end_prompt()?;
            self.dialogue.user = user;
            return self.begin();
        }
        let answer = std::mem::replace(&mut self.dialogue.line, Line::new()).text;
        self.dialogue.wait();
        self.screen.end_prompt()?;
        if let Some(worker) = &self.worker {
            // If it has just gone, the daemon is about to say so.
            let _ = worker.send(&Answer(answer.into()));
        }
        Ok(())
    }

    /// Asks the daemon for an attempt. It may take its time.
    fn begin(&mut self) -> io::Result<()> {
        self.hang_up()?;
        let user = self.dialogue.user.clone();
        let Some((_, session)) = self.session_of(&user) else {
            self.screen.line(NO_SESSION)?;
            return self.ask_name();
        };
        let session = session.id.clone();
        self.dialogue.wait();
        self.dialogue.explained = false;
        self.attempt = self.attempt.wrapping_add(1);
        self.daemon.send(&FromGreeter::Begin { attempt: self.attempt, user, session, clean: self.clean })
    }

    /// Hears all that the daemon has said. False when the greeter's work is done.
    fn daemon_messages(&mut self) -> io::Result<bool> {
        loop {
            match self.daemon.try_receive()? {
                Received::Message(ToGreeter::Exit, _) | Received::Closed => return Ok(false),
                Received::Message(message, descriptor) => self.daemon_message(message, descriptor)?,
                Received::Nothing => return Ok(true),
            }
        }
    }

    fn daemon_message(&mut self, message: ToGreeter, descriptor: Option<OwnedFd>) -> io::Result<()> {
        match message {
            ToGreeter::Hello { .. } | ToGreeter::Exit => {}
            ToGreeter::Conversation { attempt } => {
                if let Some(descriptor) = descriptor
                    && attempt == self.attempt
                    && self.dialogue.stage == Stage::Waiting
                {
                    self.hang_up()?;
                    let worker = Channel::from(Socket::from(descriptor));
                    self.poller.add(&worker, Interest::Read, WORKER)?;
                    self.worker = Some(worker);
                }
            }
            ToGreeter::Starting { session } => {
                self.hang_up()?;
                self.dialogue.wait();
                self.dialogue.stage = Stage::Leaving;
                let known = self.offer.sessions.iter().find(|known| known.id.as_str() == session);
                let label = known.map_or(&session, |known| &known.label);
                let line = format!("Starting {label}...");
                self.screen.line(&line)?;
                self.daemon.send(&FromGreeter::FarewellShown)?;
            }
            ToGreeter::Autologin { user } => {
                self.hang_up()?;
                self.dialogue.wait();
                self.screen.line(&format!("Logging {user} in, Esc stops it..."))?;
                self.dialogue.user = user;
            }
            ToGreeter::Failed { reason, log } => {
                self.hang_up()?;
                let session_failed = self.dialogue.stage == Stage::Leaving;
                self.screen.end_prompt()?;
                self.screen.line(&reason)?;
                for line in &log {
                    self.screen.line(&format!("  {line}"))?;
                }
                if session_failed {
                    // What a shell reads may be what has broken it.
                    self.screen.line("Ctrl+E tries it without your shell's settings.")?;
                    // Probably the same person, and the same session.
                    if self.offer.preselected.is_some() {
                        self.offer.preselected = Some(self.dialogue.user.clone());
                    }
                }
                self.clean = false;
                self.screen.line("")?;
                self.ask_name()?;
            }
        }
        Ok(())
    }

    fn worker_message(&mut self) -> io::Result<()> {
        // It may have hung up since the poller saw something.
        let Some(worker) = &self.worker else { return Ok(()) };
        match worker.try_receive() {
            Ok(Received::Message(Prompt::Secret(text), _)) => self.asked(&text, true),
            Ok(Received::Message(Prompt::Visible(text), _)) => self.asked(&text, false),
            Ok(Received::Message(Prompt::Info(text), _)) => self.screen.line(&text),
            Ok(Received::Message(Prompt::Error(text), _)) => {
                self.dialogue.explained = true;
                self.screen.line(&text)
            }
            Ok(Received::Message(Prompt::Denied { .. }, _)) => {
                if !self.dialogue.explained {
                    self.screen.line("Wrong name or password.")?;
                }
                // The same user again: the daemon applies the delay.
                self.begin()
            }
            Ok(Received::Nothing) => Ok(()),
            // What happens next is the daemon's to say.
            Ok(Received::Closed) | Err(_) => self.hang_up(),
        }
    }

    fn asked(&mut self, text: &str, secret: bool) -> io::Result<()> {
        let answered = self.dialogue.asked(secret);
        self.screen.prompt(text)?;
        if answered { self.submit() } else { Ok(()) }
    }

    fn hang_up(&mut self) -> io::Result<()> {
        match self.worker.take() {
            Some(worker) => self.poller.remove(&worker),
            None => Ok(()),
        }
    }
}

/// What to say if nobody can log in here.
const NO_SESSION: &str = "No session is installed. Ctrl+Alt+F3 may have a text login.";

/// `alice (Alice Example)`.
fn described(person: &Person) -> String {
    match &person.full_name {
        Some(full_name) if *full_name != person.name => format!("{} ({full_name})", person.name),
        _ => person.name.clone(),
    }
}

/// A line being typed. It may be a password, so it never moves to a larger
/// piece of memory, and is wiped at the end.
struct Line {
    text: Zeroizing<String>,
}

impl Line {
    fn new() -> Self {
        Self { text: Zeroizing::new(String::with_capacity(LONGEST_ANSWER)) }
    }

    /// False when the line is full.
    fn push(&mut self, c: char) -> bool {
        let fits = self.text.len() + c.len_utf8() <= LONGEST_ANSWER;
        if fits {
            self.text.push(c);
        }
        fits
    }

    fn pop(&mut self) -> bool {
        self.text.pop().is_some()
    }
}

/// Writes to the console.
struct Screen<W> {
    out: W,
    /// A prompt is waiting at the end of the last line.
    in_prompt: bool,
}

impl<W: Write> Screen<W> {
    fn new(out: W) -> Self {
        Self { out, in_prompt: false }
    }

    fn line(&mut self, text: &str) -> io::Result<()> {
        self.end_prompt()?;
        for line in text.lines().chain(text.is_empty().then_some("")) {
            writeln!(self.out, "{}", printable(line))?;
        }
        self.out.flush()
    }

    /// Shows a question, with the cursor behind it.
    fn prompt(&mut self, text: &str) -> io::Result<()> {
        self.end_prompt()?;
        self.in_prompt = true;
        write!(self.out, "{} ", printable(text).trim_end())?;
        self.out.flush()
    }

    fn end_prompt(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.in_prompt) {
            writeln!(self.out)?;
            self.out.flush()?;
        }
        Ok(())
    }

    fn echo(&mut self, c: char) -> io::Result<()> {
        write!(self.out, "{c}")?;
        self.out.flush()
    }

    fn erase(&mut self, count: usize) -> io::Result<()> {
        for _ in 0..count {
            self.out.write_all(b"\x08 \x08")?;
        }
        self.out.flush()
    }
}

/// Text from a PAM module or a session's log can hold anything, also
/// sequences that would command the console.
fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn type_text(dialogue: &mut Dialogue, text: &str) -> Vec<Step> {
        text.chars().map(|c| dialogue.key(if c == '\n' { Key::Enter } else { Key::Char(c) })).collect()
    }

    #[test]
    fn a_name_is_shown_and_a_password_is_not() {
        let mut dialogue = Dialogue::new();
        assert_eq!(type_text(&mut dialogue, "al\n"), [Step::Echo('a'), Step::Echo('l'), Step::Submit]);
        dialogue.wait();
        assert!(!dialogue.asked(true));
        assert_eq!(type_text(&mut dialogue, "pw\n"), [Step::None, Step::None, Step::Submit]);
        assert_eq!(*dialogue.line.text, "pw");
    }

    #[test]
    fn a_password_can_be_typed_before_it_is_asked_for() {
        let mut dialogue = Dialogue::new();
        dialogue.wait();
        assert!(type_text(&mut dialogue, "pw\nmore").iter().all(|step| *step == Step::None));
        assert!(dialogue.asked(true));
        assert_eq!(*dialogue.line.text, "pw");
    }

    #[test]
    fn what_was_typed_ahead_is_never_shown() {
        let mut dialogue = Dialogue::new();
        dialogue.wait();
        type_text(&mut dialogue, "pw\n");
        assert!(!dialogue.asked(false));
        assert_eq!(*dialogue.line.text, "");
    }

    #[test]
    fn escape_goes_back_except_at_the_name_and_after_success() {
        let mut dialogue = Dialogue::new();
        type_text(&mut dialogue, "al");
        assert_eq!(dialogue.key(Key::Escape), Step::Erase(2));
        dialogue.wait();
        assert_eq!(dialogue.key(Key::Escape), Step::Cancel);
        dialogue.asked(true);
        assert_eq!(dialogue.key(Key::Escape), Step::Cancel);
        dialogue.stage = Stage::Leaving;
        assert_eq!(dialogue.key(Key::Escape), Step::None);
        assert_eq!(dialogue.key(Key::Char('x')), Step::None);
    }

    #[test]
    fn editing() {
        let mut dialogue = Dialogue::new();
        type_text(&mut dialogue, "aê");
        assert_eq!(dialogue.key(Key::Backspace), Step::Erase(1));
        assert_eq!(dialogue.key(Key::Clear), Step::Erase(1));
        assert_eq!(dialogue.key(Key::Backspace), Step::None);
        dialogue.asked(true);
        type_text(&mut dialogue, "secret");
        // How long a password is stays unseen.
        assert_eq!(dialogue.key(Key::Clear), Step::None);
        assert_eq!(*dialogue.line.text, "");
    }

    #[test]
    fn the_session_is_chosen_with_the_name() {
        let mut dialogue = Dialogue::new();
        type_text(&mut dialogue, "al");
        assert_eq!(dialogue.key(Key::Tab), Step::Session);
        assert_eq!(dialogue.key(Key::Clean), Step::Clean);
        dialogue.wait();
        assert_eq!(dialogue.key(Key::Tab), Step::None);
        dialogue.asked(true);
        assert_eq!(dialogue.key(Key::Clean), Step::None);
    }

    #[test]
    fn the_worst_problem_is_shown() {
        let mut config = Config::default();
        assert_eq!(summary(&[]), None);
        let problems = config.apply(Path::new("/etc/mrrp/mrrp.toml"), "[users]\nhidden = []\nmin_uid = \"x\"\n");
        let line = summary(&problems).unwrap();
        assert!(line.starts_with("mrrp.toml:3:11 ") && line.contains("and 1 more"), "{line}");
        assert!(!summary(&problems[..1]).unwrap().contains("more"));
    }

    #[test]
    fn people_are_described_once() {
        let person = |full_name: Option<&str>| Person { name: "al".into(), full_name: full_name.map(str::to_owned) };
        assert_eq!(described(&person(Some("Alice Example"))), "al (Alice Example)");
        assert_eq!(described(&person(Some("al"))), "al");
        assert_eq!(described(&person(None)), "al");
    }

    #[test]
    fn a_line_never_moves() {
        let mut line = Line::new();
        let place = line.text.as_ptr();
        for _ in 0..2000 {
            line.push('ê');
        }
        assert_eq!(line.text.len(), LONGEST_ANSWER - 1);
        assert_eq!(line.text.as_ptr(), place);
    }

    #[test]
    fn foreign_text_commands_nothing() {
        let mut screen = Screen::new(Vec::new());
        screen.prompt("Password:").unwrap();
        screen.line("a\x1b[2Jb\nc\x07").unwrap();
        screen.line("").unwrap();
        assert_eq!(String::from_utf8(screen.out).unwrap(), "Password: \na [2Jb\nc \n\n");
    }
}
