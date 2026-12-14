//! What the `mrrp` command asks the daemon, on a socket that everybody can
//! connect to (docs/design/state-and-control.md, "Control socket").
//!
//! One request, one answer, and the daemon hangs up. Both are encoded like
//! every other message, see [`crate::message`]. After an update, a new `mrrp`
//! meets the daemon that still runs: add variants at the end, and fields
//! nowhere.

use serde::{Deserialize, Serialize};

use crate::session::SessionId;

/// Where the daemon listens.
pub const SOCKET: &str = "/run/mrrp/control.sock";

/// Belongs to the user that `mrrp-dbus` runs as, which asks in the name of
/// others. systemd makes it when the program starts, and only root can make
/// folders there.
pub const FRONT_END: &str = "/run/mrrp-dbus";

/// Where desktops find the seat on D-Bus, and the variable that tells them.
pub const SEAT_PATH: &str = "/org/freedesktop/DisplayManager/Seat0";
pub const SEAT_PATH_VARIABLE: &str = "XDG_SEAT_PATH";

/// More sessions than this are left out of a [`Status`], which has to fit in
/// one message.
pub const MOST_SESSIONS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Who is logged in, and what Mrrp costs. Wants [`Answer::Status`].
    Status,
    /// Go to the session that logind calls this, or to the login screen.
    Switch(Option<String>),
    /// Read the configuration again.
    Reload,
    /// Begin anew with the login screen, also if somebody is looking at it.
    RestartGreeter,
    /// Go to the login screen if this user could ask for that. Only the
    /// program behind [`FRONT_END`] is believed when it says who asks.
    LoginScreenFor { uid: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Done,
    /// Not done, and why.
    Refused(String),
    Status(Status),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The VT in front.
    pub front: u32,
    /// The login screen's VT.
    pub login_vt: u32,
    /// Those that this daemon looks after, and that concern who asks.
    pub sessions: Vec<Session>,
    pub processes: Vec<Process>,
}

/// Somebody is logged in here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// What logind calls it.
    pub id: Option<String>,
    pub user: String,
    pub desktop: Option<SessionId>,
    pub vt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    pub role: Role,
    pub id: u32,
    pub memory: Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Daemon,
    /// Draws the login screen.
    Greeter,
    GreetersWorker,
    /// Of the session on this VT.
    Worker {
        vt: u32,
    },
}

/// How much memory a process has, in kB.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    /// What belongs to it alone and cannot be dropped.
    pub private: u64,
    /// That, and its share of the files that it has in memory.
    pub pss: u64,
    /// All that it can see.
    pub rss: u64,
}

impl Memory {
    /// Reads `/proc/PID/smaps_rollup`. None if that is not what it is.
    pub fn parse(text: &str) -> Option<Self> {
        let get = |name: &str| {
            let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
            line.trim().strip_suffix("kB")?.trim_end().parse().ok()
        };
        Some(Self { private: get("Anonymous")?, pss: get("Pss")?, rss: get("Rss")? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{buffer, decode, encode};

    #[test]
    fn memory_is_read_from_what_the_kernel_writes() {
        let text = "5583cad7a000-7ffd2ff69000 ---p 00000000 00:00 0      [rollup]\n\
                    Rss:                2692 kB\nPss:                 449 kB\nPss_Dirty:           164 kB\n\
                    Anonymous:           164 kB\nKSM:                   0 kB\nAnonHugePages:         0 kB\n";
        assert_eq!(Memory::parse(text), Some(Memory { private: 164, pss: 449, rss: 2692 }));
        assert_eq!(Memory::parse(&text.replace("Anonymous:", "Other:")), None);
        assert_eq!(Memory::parse(""), None);
    }

    #[test]
    fn the_longest_status_fits_in_a_message() {
        let memory = Memory { private: u64::from(u32::MAX), pss: u64::from(u32::MAX), rss: u64::from(u32::MAX) };
        let session = |vt| Session {
            // As long as useradd(8) and Mrrp allow.
            id: Some("c1234567890".to_owned()),
            user: "u".repeat(32),
            desktop: SessionId::try_from("d".repeat(128)).ok(),
            vt,
        };
        let vts = 48..48 + u32::try_from(MOST_SESSIONS).unwrap();
        let workers = vts.clone().map(|vt| Role::Worker { vt });
        let roles = [Role::Daemon, Role::Greeter, Role::GreetersWorker].into_iter().chain(workers);
        let status = Status {
            front: 63,
            login_vt: 1,
            sessions: vts.map(session).collect(),
            processes: roles.map(|role| Process { role, id: 4_194_304, memory }).collect(),
        };
        let mut buffer = buffer();
        let bytes = encode(&Answer::Status(status.clone()), &mut buffer).unwrap();
        assert_eq!(decode(bytes), Ok(Answer::Status(status)));
    }

    /// Those of an old `mrrp` still mean the same.
    #[test]
    fn requests_never_change() {
        let bytes = |request: &Request| encode(request, &mut buffer()).unwrap().to_vec();
        assert_eq!(bytes(&Request::Status), [0]);
        assert_eq!(bytes(&Request::Switch(None)), [1, 0]);
        assert_eq!(bytes(&Request::Switch(Some("c2".into()))), [1, 1, 2, b'c', b'2']);
        assert_eq!(bytes(&Request::Reload), [2]);
        assert_eq!(bytes(&Request::RestartGreeter), [3]);
    }
}
