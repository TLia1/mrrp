//! Translates greetd's protocol into Mrrp's, for greeters written for greetd.
//!
//! Does nothing until M5 (docs/DESIGN.md, Implementation steps).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mrrp-greetd: not written yet, it comes with M5 (docs/DESIGN.md)");
    ExitCode::FAILURE
}
