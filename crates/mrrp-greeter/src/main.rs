//! The graphical login screen (docs/DESIGN.md, "Rendering stack").
//!
//! An unprivileged program that the daemon starts on the login VT. It draws
//! the theme, and passes what is typed on to the worker that asks for it.

// All but `seat`, which takes devices from libseat.
#![deny(unsafe_code)]

mod app;
mod avatars;
mod cards;
mod cover;
mod cursor;
mod display;
mod input;
mod keyboard;
mod layouts;
mod login;
mod output;
mod pixels;
mod power;
mod sandbox;
mod screens;
mod seat;

use std::process::ExitCode;
use std::time::Instant;

use mrrp_sys::log;

/// The only argument: the theme from `mrrp.toml` has failed, or somebody
/// wants another one.
const DEFAULT_THEME: &str = "--default-theme";

fn main() -> ExitCode {
    let started = Instant::now();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let with_default_theme = match &arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => false,
        [DEFAULT_THEME] => true,
        _ => {
            eprintln!("mrrp-greeter takes no arguments such as {arguments:?}: mrrpd starts it");
            return ExitCode::FAILURE;
        }
    };
    match app::run(started, with_default_theme) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("{e}");
            ExitCode::FAILURE
        }
    }
}
