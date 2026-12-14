//! The programs `cargo xtask test` runs in the VM, as root, one per boot.
//! What a scenario prints ends up on the host's terminal.

// Only `keyboard` needs any: the kernel has no other interface for that.
#![deny(unsafe_code)]

mod abandon;
mod autologin;
mod broken_config;
mod broken_service;
mod choose_session;
mod crash_late;
mod dbus;
mod distributions;
mod exit_at_once;
mod fingerprint;
mod foreign;
mod graphical;
mod hundred_logins;
mod inside;
#[allow(unsafe_code)]
mod keyboard;
mod keyring;
mod lasting;
mod log_in_again;
mod login;
mod logout;
mod lost_switch;
mod memory;
mod no_picture;
mod package;
mod picture;
mod plymouth;
mod root;
mod seat;
mod shells;
mod stall;
mod switch_user;
mod themes;
mod wrong_password;
mod x11;

use std::process::ExitCode;

use anyhow::{Result, bail};

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    match run(&name).and_then(|()| nothing_was_refused(&name)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            // Whoever is still there, for the reader to wonder why.
            if let Ok(sessions) = seat::run("systemctl", &["status", "--no-pager", "--lines=0", "session-*.scope"]) {
                eprintln!("{sessions}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Whatever the login screen did, its list of system calls had it
/// (`crates/mrrp-greeter/src/sandbox.rs`). The kernel notes what it had not.
fn nothing_was_refused(name: &str) -> Result<()> {
    if [inside::NAME, x11::DESKTOP, foreign::GREETER].contains(&name) {
        return Ok(());
    }
    let journal = seat::run("journalctl", &["--boot", "--output=cat"])?;
    let refused = |line: &&str| line.contains("comm=\"mrrp-greeter\"") && line.contains(" syscall=");
    match journal.lines().find(refused) {
        Some(line) => bail!("the login screen was refused a system call: {line}"),
        None => Ok(()),
    }
}

/// `ALL` and `MEMORY` in `xtask/src/scenarios.rs` list the same names.
fn run(name: &str) -> Result<()> {
    match name {
        "lost-switch" => lost_switch::run(),
        "package" => package::run(),
        "login" => login::run(),
        "shells" => shells::run(),
        "choose-session" => choose_session::run(),
        "x11-session" => x11::run(),
        "wrong-password" => wrong_password::run(),
        "fingerprint" => fingerprint::run(),
        "dbus" => dbus::run_it(),
        "distributions" => distributions::run(),
        "keyring" => keyring::run(),
        "abandon" => abandon::run(),
        "exit-at-once" => exit_at_once::run(),
        "logout" => logout::run(),
        "switch-user" => switch_user::run(),
        "log-in-again" => log_in_again::run(),
        "autologin" => autologin::run(),
        "broken-config" => broken_config::run(),
        "root" => root::run(),
        "broken-service" => broken_service::run(),
        "graphical-login" => graphical::login(),
        "accent" => graphical::accent(),
        "vt-switches" => graphical::vt_switches(),
        "hotplug" => graphical::hotplug(),
        "suspend" => graphical::suspend(),
        "hanging-greeter" => graphical::hanging(),
        "crashing-greeter" => graphical::crashing(),
        "crash-late" => crash_late::run(),
        "no-picture" => no_picture::run(),
        "plymouth" => plymouth::login_screen(),
        "plymouth-autologin" => plymouth::autologin(),
        "plymouth-failure" => plymouth::failure(),
        "plymouth-text" => plymouth::text(),
        "plymouth-hanging" => plymouth::hanging(),
        "plymouth-early" => plymouth::early(),
        "themes" => themes::themes(),
        "broken-theme" => themes::broken(),
        "frozen-theme" => themes::frozen(),
        "no-fonts" => themes::no_fonts(),
        "language" => themes::language(),
        "power" => themes::power(),
        "greeter-command" => foreign::run(),
        "daemon-kill" => lasting::daemon_kill(),
        "daemon-restart" => lasting::daemon_restart(),
        "daemon-stop-start" => lasting::daemon_stop_start(),
        "worker-kill" => lasting::worker_kill(),
        "stall" => stall::run(),
        "hundred-logins" => hundred_logins::run(),
        "memory" => memory::budget(),
        "memory-growth" => memory::growth(),
        // What the desktop starts in those that have one.
        inside::NAME => inside::run(),
        // What the X11 session of `x11-session` is.
        x11::DESKTOP => x11::desktop(),
        // And what `greeter-command` has for a login screen.
        foreign::GREETER => foreign::greeter(),
        _ => bail!("no scenario is called {name:?}"),
    }
}
