//! The graphical login screen. Draws on the display hardware and exits after login.
//!
//! Does nothing until M3 (docs/DESIGN.md, Implementation steps).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mrrp-greeter: not written yet, it comes with M3 (docs/DESIGN.md)");
    ExitCode::FAILURE
}
