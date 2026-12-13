//! Builds the user's login environment, then becomes the session.
//!
//! Does nothing until M2 (docs/DESIGN.md, Implementation steps).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mrrp-exec: not written yet, it comes with M2 (docs/DESIGN.md)");
    ExitCode::FAILURE
}
