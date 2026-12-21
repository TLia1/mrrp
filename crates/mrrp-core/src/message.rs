//! What Mrrp's processes say to each other (docs/design/architecture.md,
//! "Messages").
//!
//! Each value is one datagram, encoded with `postcard`. The daemon is in the
//! middle of two conversations, and a third goes past it: a password
//! travels from the greeter to the worker on a socket that the daemon has
//! given away.
//!
//! More messages come with the milestones that need them. Adding a variant
//! at the end of an enum keeps the others as they are; any other change
//! needs a new [`VERSION`].
//!
//! Some may not change at all. A session goes on when the daemon is replaced
//! by a newer one, and its worker is as old as the session. What the two say
//! to each other then is [`ToWorker::WhoAreYou`], [`ToWorker::Release`] and
//! [`ToWorker::KillGreeter`] one way, and [`FromWorker::Here`],
//! [`FromWorker::Ended`] and [`FromWorker::Log`] the other. A test below
//! knows them byte by byte.

use std::fmt;

use serde::Deserialize;
// For those who send and receive, so that they need no `serde` of their own.
pub use serde::{Serialize, de::DeserializeOwned};
pub use zeroize::Zeroizing;

use crate::config::{Environment, Method, PowerAction};
use crate::session::SessionId;
use crate::state::State;

/// The first message on a socket carries it.
pub const VERSION: u32 = 6;

/// The longest encoded message.
pub const MAX_LEN: usize = 4096;

/// Room for one encoded message. It may be a password, so it is wiped.
pub type Buffer = Zeroizing<[u8; MAX_LEN]>;

pub fn buffer() -> Buffer {
    Zeroizing::new([0; MAX_LEN])
}

/// Encodes `message` into `buffer`, and returns the part that was used.
pub fn encode<'a, T: Serialize>(message: &T, buffer: &'a mut Buffer) -> Result<&'a [u8], Malformed> {
    postcard::to_slice(message, &mut buffer[..]).map(|used| &*used).map_err(|_| Malformed)
}

/// Decodes one message, which must be all of `bytes`.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Malformed> {
    match postcard::take_from_bytes(bytes) {
        Ok((message, [])) => Ok(message),
        _ => Err(Malformed),
    }
}

/// The message is too long, or is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("malformed message")
    }
}

impl std::error::Error for Malformed {}

/// Greeter to daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromGreeter {
    /// The login screen can be seen and used, on every monitor there is.
    FirstFrame,
    /// Open a PAM conversation. Ends the one before. `attempt` is different
    /// each time, and comes back in [`ToGreeter::Conversation`]. `clean`
    /// starts the session without what the user's shell would set: that may
    /// be what ended the last one.
    Begin { attempt: u32, user: String, session: SessionId, clean: bool },
    /// End the conversation, or stop a login without a password. The daemon
    /// kills that worker.
    Cancel,
    /// The last frame is on screen: the session may take over.
    FarewellShown,
    /// The answer to [`ToGreeter::Ping`].
    Alive,
    /// After [`Self::FarewellShown`]: the session has drawn its first frame
    /// over the last one of the login screen.
    Covered,
    /// Do this with the computer. `mrrp.toml` says whether it may.
    Power(PowerAction),
    /// End this login screen, and start one with the default theme.
    DefaultTheme,
    /// As [`Self::Begin`], from a login screen that Mrrp has not written. It
    /// says what to start after the password, see [`Prompt::Program`].
    BeginForeign { attempt: u32, user: String },
}

/// Daemon to greeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToGreeter {
    /// The first message. `remembered` is empty if nothing should be
    /// preselected.
    Hello { version: u32, remembered: State },
    /// Carries the socket to the worker: [`Prompt`]s in, [`Answer`]s out.
    /// It may belong to an attempt that has been cancelled since.
    Conversation { attempt: u32 },
    /// Accepted: say goodbye, then [`FromGreeter::FarewellShown`]. When this
    /// VT is in front, watch for the session's first frame and say
    /// [`FromGreeter::Covered`].
    Starting { session: String, vt: u32 },
    /// The session did not start, or died at once.
    Failed { reason: String, log: Vec<String> },
    /// The work is done.
    Exit,
    /// This user is being logged in without a password. [`Self::Starting`]
    /// or [`Self::Failed`] follows, unless [`FromGreeter::Cancel`] is faster.
    /// With `splash`, the boot splash is on the screen and may stay there
    /// until the session draws.
    Autologin { user: String, splash: bool },
    /// Wants [`FromGreeter::Alive`]. A greeter that hangs also keeps the
    /// keys that switch VTs to itself, so it is not left alone with them.
    Ping,
    /// Who has a session that this daemon has started. Nobody, until this
    /// says otherwise.
    LoggedIn(Vec<String>),
    /// Why the login screen is not the one that was expected.
    Notice(String),
    /// Carries the socket to another worker for the same attempt, such as one
    /// that waits for a finger. It has things to say, and takes no
    /// [`Answer`].
    Beside { attempt: u32 },
    /// Carries a file with the boot splash's last picture on the monitor
    /// `output`: `width` by `height` pixels of raw `XRGB8888`, for the
    /// theme's `Mrrp.splash` ([`crate::splash`]). Only right after
    /// [`Self::Hello`], one for each monitor, while the splash holds its
    /// picture.
    Splash { output: String, width: u32, height: u32 },
}

/// Worker to greeter, on their own socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Prompt {
    /// Wants an [`Answer`] that must not be shown.
    Secret(String),
    /// Wants an [`Answer`].
    Visible(String),
    Info(String),
    Error(String),
    /// The attempt has failed. The daemon begins no other before the time is over.
    Denied {
        retry_after_ms: u32,
    },
    /// PAM is content, and after [`FromGreeter::BeginForeign`] nobody has said
    /// yet what to start. Wants an [`Answer`] with a [`Program`] in it.
    Program,
}

/// What a login screen starts that has its own idea of sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// For `sh`.
    pub command: String,
    /// Names and values that the session gets besides its usual ones.
    pub variables: Vec<(String, String)>,
}

impl Program {
    /// As an [`Answer`]. None if there is something in it that no command
    /// and no variable can have.
    pub fn to_text(&self) -> Option<String> {
        let variables = self.variables.iter().map(|(name, value)| format!("{name}={value}"));
        let text = std::iter::once(self.command.clone()).chain(variables).collect::<Vec<_>>().join("\0");
        (Self::from_text(&text).as_ref() == Some(self)).then_some(text)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let mut parts = text.split('\0');
        let command = parts.next().filter(|command| !command.trim().is_empty())?.to_owned();
        let is_name = |name: &str| {
            !name.starts_with(|c: char| c.is_ascii_digit())
                && !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let variable = |part: &str| {
            let (name, value) = part.split_once('=').filter(|(name, _)| is_name(name))?;
            Some((name.to_owned(), value.to_owned()))
        };
        Some(Self { command, variables: parts.map(variable).collect::<Option<_>>()? })
    }

    pub fn variable(&self, name: &str) -> Option<&str> {
        self.variables.iter().rev().find(|(other, _)| other == name).map(|(_, value)| value.as_str())
    }
}

/// Greeter to worker, after a [`Prompt`] that wants one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer(pub Secret);

/// Daemon to worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToWorker {
    /// The first message. Carries a socket: for a login the one to the
    /// greeter, for a greeter the one to the daemon. An autologin has nobody
    /// to talk to, and so none.
    Start { version: u32, job: Job },
    /// After [`FromWorker::Accepted`]: open the session on this VT.
    OpenSession { vt: u32 },
    /// The VT is in front: start the desktop.
    Go,
    /// The VT is in the background, or never came to the front: put it
    /// back, close the session and end. Instead of [`Self::OpenSession`]:
    /// no other session is needed. With `explain`, the session has ended too
    /// soon, and [`FromWorker::Log`] is wanted.
    Release { explain: bool },
    /// The login screen does not answer, or does not go: kill it.
    KillGreeter,
    /// From a daemon that has not started this worker, but has taken it over
    /// from the one before. Wants [`FromWorker::Here`].
    WhoAreYou,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Job {
    /// Ask for a password, then run the user's session.
    Login(Login),
    /// Run the login screen on this VT.
    Greeter { vt: u32, kind: GreeterKind },
    /// Run the user's session without asking for a password.
    Autologin(Login),
    /// As [`Self::Login`], with another method than the password.
    Beside { method: Method, login: Login },
}

/// Which login screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GreeterKind {
    /// `mrrp-greeter`, which draws a theme.
    Graphical,
    /// `mrrpd text-greeter`, which needs no more than a console.
    Text,
    /// `mrrp-greeter`, with the theme that is built in.
    DefaultTheme,
    /// The program in `greeter.command`, by way of `mrrp-greetd`.
    Foreign,
}

impl GreeterKind {
    /// Whether it is `mrrp-greeter`: that draws on the bare screen, and can
    /// tell when a session does.
    pub fn is_ours_to_see(self) -> bool {
        matches!(self, Self::Graphical | Self::DefaultTheme)
    }
}

/// Who wants in, and what the configuration says about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub user: String,
    pub session: Wanted,
    pub environment: Environment,
    pub allow_root: bool,
}

/// What starts after a login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wanted {
    /// The first one that is installed.
    Any,
    This(SessionId),
    /// The login screen says so later, see [`Prompt::Program`].
    Program,
}

/// Worker to daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromWorker {
    /// Wrong name or password. Sent before the greeter hears of it, so that
    /// the daemon knows about the delay when the greeter tries again.
    Denied { retry_after_ms: u32 },
    /// This user may log in. Modules may have changed the name, and the
    /// session is the one that will be started: none if it is a [`Program`].
    Accepted { user: String, uid: u32, session: Option<SessionId>, running: Option<Running> },
    /// logind knows the session, by this name, and its VT is ready to come to
    /// the front.
    SessionOpen { id: Option<String> },
    /// The session could not be opened. The worker ends by itself.
    Failed { reason: String },
    /// The desktop, or the login screen, has ended or did not start.
    Ended { how: String },
    /// After [`ToWorker::Release`], if that wants to know why the session has
    /// ended: the last lines it wrote.
    Log(Vec<String>),
    /// The desktop, or the login screen, runs. Carries a pidfd of its first
    /// process: that tells the daemon about its end when the worker cannot.
    Started,
    /// The answer to [`ToWorker::WhoAreYou`]. Carries the same pidfd as
    /// [`Self::Started`], if that process still runs.
    Here(Here),
}

/// A session, as its worker describes it to a daemon that has not seen it
/// begin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Here {
    /// What the worker speaks, for the journal. All that is said from here on
    /// is the same in every version.
    pub version: u32,
    /// The worker's own process.
    pub process: u32,
    pub user: String,
    pub uid: u32,
    pub session: Option<SessionId>,
    /// What logind calls it.
    pub id: Option<String>,
    pub vt: u32,
    pub state: SessionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    /// It is open, but its desktop has never been started.
    Waiting,
    Running,
    /// The desktop has ended, and the worker answers for its VT.
    Ended,
}

/// A graphical session that a user already has on this seat, whoever has
/// started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// What logind calls it.
    pub id: String,
    pub vt: u32,
}

/// A password, or whatever else was asked for. Wiped when it is dropped,
/// and never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn into_inner(self) -> Zeroizing<String> {
        self.0
    }
}

impl From<Zeroizing<String>> for Secret {
    fn from(text: Zeroizing<String>) -> Self {
        Self(text)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `postcard` lends the text, so the only copy is the one that is kept.
        String::deserialize(deserializer).map(|text| Self(Zeroizing::new(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back<T: Serialize + DeserializeOwned + PartialEq + fmt::Debug>(message: &T) {
        let mut buffer = buffer();
        let bytes = encode(message, &mut buffer).unwrap();
        assert!(!bytes.is_empty(), "an empty datagram would look like the end of the connection");
        assert_eq!(&decode::<T>(bytes).unwrap(), message);
    }

    fn session(id: &str) -> SessionId {
        SessionId::try_from(id.to_owned()).unwrap()
    }

    #[test]
    fn messages_survive_the_trip() {
        there_and_back(&FromGreeter::FirstFrame);
        there_and_back(&FromGreeter::Covered);
        there_and_back(&ToGreeter::Starting { session: "mango".into(), vt: 2 });
        there_and_back(&FromGreeter::Begin {
            attempt: 1,
            user: "älice".into(),
            session: session("x11:plasma"),
            clean: true,
        });
        let mut remembered = State::default();
        remembered.remember("älice", Some(&session("mango")));
        there_and_back(&ToGreeter::Hello { version: VERSION, remembered });
        there_and_back(&ToGreeter::Failed { reason: "no".into(), log: vec!["a".into(), String::new()] });
        there_and_back(&Prompt::Denied { retry_after_ms: 2000 });
        there_and_back(&Answer(Zeroizing::new("pass word".to_owned()).into()));
        there_and_back(&ToWorker::Start { version: VERSION, job: Job::Greeter { vt: 1, kind: GreeterKind::Text } });
        there_and_back(&FromWorker::Ended { how: "exit status 0".into() });
        let running = Some(Running { id: "c2".into(), vt: 3 });
        there_and_back(&FromWorker::Accepted {
            user: "älice".into(),
            uid: 1000,
            session: Some(session("mango")),
            running,
        });
    }

    /// If this fails, a daemon that is updated loses the sessions that run:
    /// add a message instead of changing one.
    #[test]
    fn what_a_worker_of_another_version_says_and_hears_never_changes() {
        fn bytes<T: Serialize>(message: &T) -> Vec<u8> {
            encode(message, &mut buffer()).unwrap().to_vec()
        }
        assert_eq!(bytes(&ToWorker::Release { explain: true }), [3, 1]);
        assert_eq!(bytes(&ToWorker::KillGreeter), [4]);
        assert_eq!(bytes(&ToWorker::WhoAreYou), [5]);
        assert_eq!(bytes(&FromWorker::Ended { how: "x".into() }), [4, 1, b'x']);
        assert_eq!(bytes(&FromWorker::Log(vec!["a".into(), "b".into()])), [5, 2, 1, b'a', 1, b'b']);
        for (state, number) in [(SessionState::Waiting, 0), (SessionState::Running, 1), (SessionState::Ended, 2)] {
            let here = Here {
                version: 6,
                process: 9,
                user: "al".into(),
                uid: 1000,
                session: Some(session("sway")),
                id: Some("c2".into()),
                vt: 3,
                state,
            };
            let mut expected = vec![7, 6, 9, 2, b'a', b'l', 0xe8, 7, 1, 4, b's', b'w', b'a', b'y', 1, 2, b'c', b'2', 3];
            expected.push(number);
            assert_eq!(bytes(&FromWorker::Here(here)), expected);
        }
    }

    #[test]
    fn a_program_is_a_command_and_variables() {
        let variable = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let variables = vec![variable("A_1", "x=y z"), variable("B", "")];
        let program = Program { command: "sway --debug".into(), variables };
        let text = program.to_text().unwrap();
        assert_eq!(text, "sway --debug\0A_1=x=y z\0B=");
        assert_eq!(Program::from_text(&text), Some(program.clone()));
        assert_eq!((program.variable("A_1"), program.variable("C")), (Some("x=y z"), None));
        for wrong in ["", " ", "\0A=b", "sway\0", "sway\0A", "sway\0=b", "sway\x001A=b", "sway\0A B=c"] {
            assert_eq!(Program::from_text(wrong), None, "{wrong:?}");
        }
        for (command, name) in [("a\0b", "A"), ("a", "A=b"), ("a", "A\0B")] {
            let program = Program { command: command.into(), variables: vec![variable(name, "x")] };
            assert_eq!(program.to_text(), None, "{program:?}");
        }
    }

    #[test]
    fn a_session_is_never_a_path() {
        let mut buffer = buffer();
        for id in ["", "../mango", "a/b", ".hidden", "new\nline", &"a".repeat(200)] {
            assert!(SessionId::try_from(id.to_owned()).is_err(), "{id:?}");
            // What a greeter that was taken over could send.
            let bytes = encode(&(1u8, 1u32, "alice", id, false), &mut buffer).unwrap();
            assert_eq!(decode::<FromGreeter>(bytes), Err(Malformed), "{id:?}");
        }
        let bytes = encode(&(1u8, 1u32, "alice", "mango", false), &mut buffer).unwrap();
        assert!(decode::<FromGreeter>(bytes).is_ok());
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode::<FromGreeter>(&[]).is_err());
        assert!(decode::<FromGreeter>(&[200]).is_err());
        // Something after the end of a message.
        assert!(decode::<FromGreeter>(&[0, 0]).is_err());
        // A text that claims to be longer than the message.
        assert!(decode::<FromGreeter>(&[1, 1, 255, 255, 3, b'a']).is_err());
        let mut buffer = buffer();
        assert!(encode(&FromWorker::Failed { reason: "x".repeat(MAX_LEN) }, &mut buffer).is_err());
    }

    #[test]
    fn a_secret_is_not_printed() {
        let answer = Answer(Zeroizing::new("hunter2".to_owned()).into());
        assert_eq!(format!("{answer:?}"), "Answer(Secret)");
    }
}
