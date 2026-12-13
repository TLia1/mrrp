//! The daemon, and with `worker` or `text-greeter` the programs it starts.
//!
//! Does nothing until M1 (docs/DESIGN.md, Implementation steps).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mrrpd: not written yet, it comes with M1 (docs/DESIGN.md)");
    ExitCode::FAILURE
}
