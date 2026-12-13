//! The programs `cargo xtask test` runs in the VM, as root, one per boot.
//! What a scenario prints ends up on the host's terminal.

// Only `keyboard` needs any: the kernel has no other interface for that.
#![deny(unsafe_code)]

mod abandon;
mod autologin;
mod broken_config;
mod broken_service;
mod choose_session;
mod exit_at_once;
mod graphical;
mod inside;
#[allow(unsafe_code)]
mod keyboard;
mod log_in_again;
mod login;
mod logout;
mod lost_switch;
mod root;
mod seat;
mod shells;
mod wrong_password;

use std::process::ExitCode;

use anyhow::{Result, bail};

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    match run(&name) {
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

/// `ALL` in `xtask/src/scenarios.rs` lists the same names.
fn run(name: &str) -> Result<()> {
    match name {
        "lost-switch" => lost_switch::run(),
        "login" => login::run(),
        "shells" => shells::run(),
        "choose-session" => choose_session::run(),
        "wrong-password" => wrong_password::run(),
        "abandon" => abandon::run(),
        "exit-at-once" => exit_at_once::run(),
        "logout" => logout::run(),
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
        // What the desktop starts in those that have one.
        inside::NAME => inside::run(),
        _ => bail!("no scenario is called {name:?}"),
    }
}
