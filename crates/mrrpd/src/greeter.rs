//! `mrrpd text-greeter`: a name and a password on a plain console.
//!
//! The first greeter, and later the one that still works when the graphical
//! one does not. It uses ASCII only: a console font may have nothing else.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;

use mrrp_core::message::{Answer, FromGreeter, Prompt, SessionId, ToGreeter, VERSION, Zeroizing};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::socket::Socket;
use mrrp_sys::{process, terminal};

use crate::During;
use crate::channel::{Channel, Received};
use crate::keys::{Decoder, Key};

/// The session that is started. M2 reads which ones there are.
const SESSION: &str = "mango";

/// PAM takes answers of up to 511 bytes.
const LONGEST_ANSWER: usize = 511;

/// What the poller knows the descriptors by.
const KEYBOARD: u64 = 0;
const DAEMON: u64 = 1;
const WORKER: u64 = 2;

pub fn run() -> io::Result<()> {
    let daemon = Channel::from(process::inherited_socket()?);
    process::forbid_core_dumps().during("forbidding core dumps")?;
    let keyboard = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    terminal::read_keys(&keyboard).during("setting up the terminal")?;
    let poller = Poller::new()?;
    poller.add(&keyboard, Interest::Read, KEYBOARD)?;
    poller.add(&daemon, Interest::Read, DAEMON)?;

    let session = SessionId::try_from(SESSION.to_owned()).map_err(io::Error::other)?;
    let screen = Screen::new(io::stdout());
    let mut greeter = Greeter { daemon, worker: None, attempt: 0, poller, session, screen, dialogue: Dialogue::new() };
    greeter.welcome()?;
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
                    if !greeter.daemon_message()? {
                        return Ok(());
                    }
                }
                _ => greeter.worker_message()?,
            }
        }
    }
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
    session: SessionId,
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
    fn welcome(&mut self) -> io::Result<()> {
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        self.screen.line(&format!("Mrrp on {}", host.trim()))?;
        self.screen.line("Esc goes back to the name.")?;
        self.screen.line("")?;
        self.ask_name()
    }

    fn ask_name(&mut self) -> io::Result<()> {
        self.dialogue.name();
        self.screen.prompt("Name: ")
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
                self.ask_name()
            }
        }
    }

    fn submit(&mut self) -> io::Result<()> {
        if self.dialogue.stage == Stage::Name {
            let user = self.dialogue.line.text.trim().to_owned();
            if user.is_empty() {
                return Ok(());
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
        self.dialogue.wait();
        self.dialogue.explained = false;
        self.attempt = self.attempt.wrapping_add(1);
        let (user, session) = (self.dialogue.user.clone(), self.session.clone());
        self.daemon.send(&FromGreeter::Begin { attempt: self.attempt, user, session })
    }

    /// False when the greeter's work is done.
    fn daemon_message(&mut self) -> io::Result<bool> {
        let (message, descriptor) = match self.daemon.try_receive()? {
            Received::Message(message, descriptor) => (message, descriptor),
            Received::Nothing => return Ok(true),
            Received::Closed => return Ok(false),
        };
        match message {
            ToGreeter::Hello { version } if version != VERSION => {
                return Err(io::Error::other(format!("the daemon speaks version {version}, this is {VERSION}")));
            }
            ToGreeter::Hello { .. } => {}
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
                self.screen.line(&format!("Starting {session}..."))?;
                self.daemon.send(&FromGreeter::FarewellShown)?;
            }
            ToGreeter::Failed { reason, log } => {
                self.hang_up()?;
                self.screen.end_prompt()?;
                self.screen.line(&reason)?;
                for line in &log {
                    self.screen.line(&format!("  {line}"))?;
                }
                self.screen.line("")?;
                self.ask_name()?;
            }
            ToGreeter::Exit => return Ok(false),
        }
        Ok(true)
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
