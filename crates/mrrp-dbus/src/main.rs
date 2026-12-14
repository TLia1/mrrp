//! Answers `org.freedesktop.DisplayManager` for desktops that use it.
//!
//! Does nothing until M8 (docs/development/roadmap.md).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mrrp-dbus: not written yet, it comes with M8 (docs/development/roadmap.md)");
    ExitCode::FAILURE
}
