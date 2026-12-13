//! The daemon, and with `worker` or `text-greeter` the programs it starts
//! (docs/DESIGN.md, "Processes").

#![forbid(unsafe_code)]

/// Writes one line to the journal.
///
/// In one piece, unlike `eprintln!`: the daemon and its workers share a
/// stream, and journald ends a line where the next process goes on.
macro_rules! log {
    ($($text:tt)*) => {
        $crate::write_line(format!($($text)*))
    };
}

mod channel;
mod daemon;
mod greeter;
mod keys;
mod worker;

use std::io::{self, Write};
use std::process::ExitCode;

const USAGE: &str = "usage: mrrpd [--vt N]";

/// What the program is asked to be.
#[derive(Debug, PartialEq, Eq)]
enum Role {
    /// With the VT of the login screen.
    Daemon(u32),
    Worker,
    TextGreeter,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(role) = role(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let _ = mrrp_sys::process::set_name("mrrpd");
    let (name, result) = match role {
        Role::Daemon(vt) => ("daemon", daemon::run(vt)),
        Role::Worker => ("worker", worker::run()),
        Role::TextGreeter => ("text greeter", greeter::run()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("{name}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What [`log!`] does. If nobody listens, there is nobody to tell.
fn write_line(mut line: String) {
    line.push('\n');
    let _ = io::stderr().write_all(line.as_bytes());
}

fn role(args: &[&str]) -> Option<Role> {
    match args {
        [] => Some(Role::Daemon(1)),
        // The kernel has 63 of them.
        ["--vt", vt] => vt.parse().ok().filter(|vt| (1..=63).contains(vt)).map(Role::Daemon),
        ["worker"] => Some(Role::Worker),
        ["text-greeter"] => Some(Role::TextGreeter),
        _ => None,
    }
}

/// Says what was being done when an operation failed.
trait During<T> {
    fn during(self, what: &str) -> io::Result<T>;
}

impl<T> During<T> for io::Result<T> {
    fn during(self, what: &str) -> io::Result<T> {
        self.map_err(|e| io::Error::new(e.kind(), format!("{what}: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles() {
        assert_eq!(role(&[]), Some(Role::Daemon(1)));
        assert_eq!(role(&["--vt", "8"]), Some(Role::Daemon(8)));
        for wrong in [&["--vt"][..], &["--vt", "0"], &["--vt", "64"], &["--vt", "x"], &["worker", "x"], &["--help"]] {
            assert_eq!(role(wrong), None, "{wrong:?}");
        }
    }
}
