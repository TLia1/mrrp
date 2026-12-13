//! Runs inside the desktop, started by it and as the user, and reports what
//! the session is like from there. Not a scenario, but a part of several.

use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};

use anyhow::{Result, ensure};

use crate::seat::{PASSWORD, USER};

pub const NAME: &str = "inside-session";

/// Appears when the report is complete.
pub const REPORT: &str = "/home/tester/inside-session";

/// An action that polkit allows to whoever sits at the computer, and to
/// nobody else without a password.
pub const POLKIT_ACTION: &str = "org.freedesktop.login1.power-off";

pub fn run() -> Result<()> {
    let report = match check() {
        Ok(()) => "ok\n".to_owned(),
        Err(e) => format!("{e:#}\n"),
    };
    let unfinished = format!("{REPORT}.part");
    fs::write(&unfinished, report)?;
    fs::rename(unfinished, REPORT)?;
    Ok(())
}

/// Reads the report, once it is there.
pub fn expect_ok() -> Result<()> {
    let report = fs::read_to_string(REPORT)?;
    ensure!(report == "ok\n", "inside the session: {report}");
    Ok(())
}

fn check() -> Result<()> {
    ensure!(fs::metadata("/proc/self")?.uid() == 1000, "the session does not run as {USER}");

    let mut sudo = Command::new("sudo")
        .args(["--stdin", "--reset-timestamp", "id", "--user"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = sudo.stdin.take() {
        writeln!(stdin, "{PASSWORD}")?;
    }
    let sudo = sudo.wait_with_output()?;
    ensure!(sudo.stdout == b"0\n", "sudo does not work: {}", String::from_utf8_lossy(&sudo.stderr).trim());

    ensure!(polkit_allows()?, "polkit does not take this for an active local session");
    Ok(())
}

/// Whether polkit lets this process power the computer off.
pub fn polkit_allows() -> Result<bool> {
    let id = std::process::id().to_string();
    let output = Command::new("pkcheck").args(["--action-id", POLKIT_ACTION, "--process", &id]).output()?;
    Ok(output.status.success())
}
