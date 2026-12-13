//! What Mrrp's processes say to each other (docs/DESIGN.md, "Messages").
//!
//! Each value is one datagram, encoded with `postcard`. The daemon is in the
//! middle of two conversations, and a third goes past it: a password
//! travels from the greeter to the worker on a socket that the daemon has
//! given away.
//!
//! More messages come with the milestones that need them. Adding a variant
//! at the end of an enum keeps the others as they are; any other change
//! needs a new [`VERSION`].

use std::fmt;

use serde::Deserialize;
// For those who send and receive, so that they need no `serde` of their own.
pub use serde::{Serialize, de::DeserializeOwned};
pub use zeroize::Zeroizing;

/// The first message on a socket carries it.
pub const VERSION: u32 = 1;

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
    /// The login screen can be seen and used.
    FirstFrame,
    /// Open a PAM conversation. Ends the one before. `attempt` is different
    /// each time, and comes back in [`ToGreeter::Conversation`].
    Begin { attempt: u32, user: String, session: SessionId },
    /// End the conversation. The daemon kills that worker.
    Cancel,
    /// The last frame is on screen: the session may take over.
    FarewellShown,
}

/// Daemon to greeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToGreeter {
    /// The first message.
    Hello { version: u32 },
    /// Carries the socket to the worker: [`Prompt`]s in, [`Answer`]s out.
    /// It may belong to an attempt that has been cancelled since.
    Conversation { attempt: u32 },
    /// Accepted: say goodbye, then [`FromGreeter::FarewellShown`].
    Starting { session: String },
    /// The session did not start, or died at once.
    Failed { reason: String, log: Vec<String> },
    /// The work is done.
    Exit,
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
}

/// Greeter to worker, after a [`Prompt`] that wants one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer(pub Secret);

/// Daemon to worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToWorker {
    /// The first message. Carries a socket: for a login the one to the
    /// greeter, for a greeter the one to the daemon.
    Start { version: u32, job: Job },
    /// After [`FromWorker::Accepted`]: open the session on this VT.
    OpenSession { vt: u32 },
    /// The VT is in front: start the desktop.
    Go,
    /// The VT is in the background, or never came to the front: put it
    /// back, close the session and end.
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Job {
    /// Ask for a password, then run the user's session.
    Login { user: String, session: SessionId },
    /// Run the login screen on this VT.
    Greeter { vt: u32 },
}

/// Worker to daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromWorker {
    /// Wrong name or password. Sent before the greeter hears of it, so that
    /// the daemon knows about the delay when the greeter tries again.
    Denied { retry_after_ms: u32 },
    /// This user may log in.
    Accepted { user: String },
    /// logind knows the session, and its VT is ready to come to the front.
    SessionOpen,
    /// The session could not be opened. The worker ends by itself.
    Failed { reason: String },
    /// The desktop, or the login screen, has ended or did not start.
    Ended { how: String },
    /// After `Ended`, if the session was short: the last lines it wrote.
    Log(Vec<String>),
}

/// Names an installed session: never a command, and never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(String);

impl SessionId {
    const MAX_LEN: usize = 128;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SessionId {
    type Error = Malformed;

    fn try_from(id: String) -> Result<Self, Malformed> {
        let allowed = |c: char| c != '/' && !c.is_control();
        if id.is_empty() || id.len() > Self::MAX_LEN || id.starts_with('.') || !id.chars().all(allowed) {
            return Err(Malformed);
        }
        Ok(Self(id))
    }
}

impl From<SessionId> for String {
    fn from(id: SessionId) -> Self {
        id.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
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
        there_and_back(&FromGreeter::Begin { attempt: 1, user: "älice".into(), session: session("x11:plasma") });
        there_and_back(&ToGreeter::Hello { version: VERSION });
        there_and_back(&ToGreeter::Failed { reason: "no".into(), log: vec!["a".into(), String::new()] });
        there_and_back(&Prompt::Denied { retry_after_ms: 2000 });
        there_and_back(&Answer(Zeroizing::new("pass word".to_owned()).into()));
        there_and_back(&ToWorker::Start { version: VERSION, job: Job::Greeter { vt: 1 } });
        there_and_back(&FromWorker::Ended { how: "exit status 0".into() });
    }

    #[test]
    fn a_session_is_never_a_path() {
        let mut buffer = buffer();
        for id in ["", "../mango", "a/b", ".hidden", "new\nline", &"a".repeat(200)] {
            assert!(SessionId::try_from(id.to_owned()).is_err(), "{id:?}");
            // What a greeter that was taken over could send.
            let bytes = encode(&(1u8, 1u32, "alice", id), &mut buffer).unwrap();
            assert_eq!(decode::<FromGreeter>(bytes), Err(Malformed), "{id:?}");
        }
        let bytes = encode(&(1u8, 1u32, "alice", "mango"), &mut buffer).unwrap();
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
