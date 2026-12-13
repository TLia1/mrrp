//! The graphical login screen (docs/DESIGN.md, "Rendering stack").
//!
//! An unprivileged program that the daemon starts on the login VT. It draws
//! the theme, and passes what is typed on to the worker that asks for it.

// All but `seat`, which takes devices from libseat.
#![deny(unsafe_code)]

mod app;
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
mod screens;
mod seat;

use std::process::ExitCode;
use std::time::Instant;

use mrrp_sys::log;

fn main() -> ExitCode {
    let started = Instant::now();
    if let Some(argument) = std::env::args().nth(1) {
        eprintln!("mrrp-greeter takes no arguments such as \"{argument}\": mrrpd starts it");
        return ExitCode::FAILURE;
    }
    match app::run(started) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("{e}");
            ExitCode::FAILURE
        }
    }
}
