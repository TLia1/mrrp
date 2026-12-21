//! The daemon, and with `worker` or `text-greeter` the programs it starts
//! (docs/design/architecture.md, "Processes").

#![forbid(unsafe_code)]

mod daemon;
mod greeter;
mod keys;
mod ownership;
mod splash;
mod worker;

use std::process::ExitCode;

use mrrp_sys::log;

const USAGE: &str = "usage: mrrpd [--vt N] [--text]";

/// What the program is asked to be.
#[derive(Debug, PartialEq, Eq)]
enum Role {
    /// With the VT of the login screen, and whether that is only text.
    Daemon(u32, bool),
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
        Role::Daemon(vt, text) => ("daemon", daemon::run(vt, text)),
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

fn role(args: &[&str]) -> Option<Role> {
    match args {
        ["worker"] => return Some(Role::Worker),
        ["text-greeter"] => return Some(Role::TextGreeter),
        _ => {}
    }
    let (mut vt, mut text) = (1, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            // The kernel has 63 of them.
            "--vt" => vt = args.next()?.parse().ok().filter(|vt| (1..=63).contains(vt))?,
            "--text" => text = true,
            _ => return None,
        }
    }
    Some(Role::Daemon(vt, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles() {
        assert_eq!(role(&[]), Some(Role::Daemon(1, false)));
        assert_eq!(role(&["--vt", "8"]), Some(Role::Daemon(8, false)));
        assert_eq!(role(&["--vt", "8", "--text"]), Some(Role::Daemon(8, true)));
        assert_eq!(role(&["worker"]), Some(Role::Worker));
        for wrong in [&["--vt"][..], &["--vt", "0"], &["--vt", "64"], &["--vt", "x"], &["worker", "x"], &["--help"]] {
            assert_eq!(role(wrong), None, "{wrong:?}");
        }
    }
}
