//! What the daemon can be asked, on its control socket.

use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use mrrp_core::control::{Answer, Process, Request, Role, SOCKET, Session, Status};
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::socket::Socket;

/// Far longer than the daemon takes for anything.
const PATIENCE: Duration = Duration::from_secs(5);

/// For requests that are done, and need no more words.
pub fn tell(request: &Request) -> Result<String, String> {
    match ask(request)? {
        Answer::Done => Ok(String::new()),
        Answer::Refused(why) => Err(why),
        Answer::Status(status) => Ok(describe(&status)),
    }
}

fn ask(request: &Request) -> Result<Answer, String> {
    let answer = || {
        let channel: Channel<Request, Answer> = Socket::connect(Path::new(SOCKET))?.into();
        channel.send(request)?;
        let poller = Poller::new()?;
        poller.add(&channel, Interest::Read, 0)?;
        poller.wait(Some(Instant::now() + PATIENCE))?;
        channel.try_receive()
    };
    match answer() {
        Ok(Received::Message(answer, _)) => Ok(answer),
        Ok(Received::Nothing) => Err(format!("mrrpd has not answered for {} s", PATIENCE.as_secs())),
        Ok(Received::Closed) => Err("mrrpd has hung up".to_owned()),
        Err(e) => Err(format!("mrrpd cannot be reached: {SOCKET}: {e}")),
    }
}

/// What `mrrp status` prints: a line for each VT, and the memory.
fn describe(status: &Status) -> String {
    let Status { front, login_vt, sessions, processes } = status;
    let has_greeter = processes.iter().any(|process| process.role == Role::Greeter);
    let login_screen = if has_greeter { "the login screen" } else { "no login screen until somebody needs it" };
    let mut lines: Vec<(u32, String)> = vec![(*login_vt, login_screen.to_owned())];
    lines.extend(sessions.iter().map(|session| (session.vt, describe_session(session))));
    lines.sort();
    if !lines.iter().any(|(vt, _)| vt == front) {
        lines.push((*front, "nothing that Mrrp has started".to_owned()));
    }

    let mut text = String::new();
    for (vt, what) in lines {
        let mark = if vt == *front { "*" } else { " " };
        let _ = writeln!(text, "{mark} VT {vt:<3} {what}");
    }
    let _ = writeln!(text, "\n{:<26}{:>12}{:>12}{:>12}", "Memory in kB", "private", "PSS", "RSS");
    for Process { role, id, memory } in processes {
        let who = match role {
            Role::Daemon => "mrrpd".to_owned(),
            Role::Greeter => "login screen".to_owned(),
            Role::GreetersWorker => "its worker".to_owned(),
            Role::Worker { vt } => format!("worker of VT {vt}"),
        };
        let who = format!("{who} ({id})");
        let _ = writeln!(text, "{who:<26}{:>12}{:>12}{:>12}", memory.private, memory.pss, memory.rss);
    }
    text
}

fn describe_session(Session { id, user, desktop, .. }: &Session) -> String {
    let desktop = desktop.as_ref().map_or_else(|| "a desktop".to_owned(), ToString::to_string);
    let id = id.as_ref().map_or_else(|| "which logind does not know".to_owned(), |id| format!("session {id}"));
    format!("{user}: {desktop}, {id}")
}

#[cfg(test)]
mod tests {
    use mrrp_core::control::Memory;

    use super::*;

    #[test]
    fn a_status_can_be_read() {
        let process = |role, id, private| {
            let memory = Memory { private, pss: private * 2, rss: private * 10 };
            Process { role, id, memory }
        };
        let session = |id: &str, user: &str, vt| Session {
            id: Some(id.to_owned()),
            user: user.to_owned(),
            desktop: "mango".to_owned().try_into().ok(),
            vt,
        };
        let mut status = Status {
            front: 3,
            login_vt: 1,
            sessions: vec![session("5", "bob", 3), session("2", "alice", 2)],
            processes: vec![process(Role::Daemon, 700, 180), process(Role::Worker { vt: 3 }, 1234, 852)],
        };
        let expected = "  VT 1   no login screen until somebody needs it
  VT 2   alice: mango, session 2
* VT 3   bob: mango, session 5

Memory in kB                   private         PSS         RSS
mrrpd (700)                        180         360        1800
worker of VT 3 (1234)              852        1704        8520
";
        assert_eq!(describe(&status), expected);

        status.processes.push(process(Role::Greeter, 900, 15_000));
        status.front = 5;
        let text = describe(&status);
        assert!(text.contains("  VT 1   the login screen\n"), "{text}");
        assert!(text.contains("* VT 5   nothing that Mrrp has started\n"), "{text}");
    }
}
