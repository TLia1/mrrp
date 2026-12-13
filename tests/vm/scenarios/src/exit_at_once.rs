//! A desktop that ends at once leads back to the login screen, which says
//! why. The desktop's place is taken by a script, which also looks at what
//! a session's first process is given.

use std::fs;

use anyhow::{Context, Result, ensure};
use mrrp_sys::vt::{Display, Vt};

use crate::seat::{
    FakeDesktop, LOGIN_VT, PASSWORD, Seat, USER, configure_desktop, console_text, last_line, no_user_session, wait_for,
    workers,
};

const STATE: &str = "/home/tester/state";

/// Looks through the eyes of programs that the script starts. Bash itself
/// has descriptors and signal handling of its own, but does not pass them on.
const SCRIPT: &str = r#"#!/bin/bash
{
    echo fds: $(ls /proc/self/fd)
    grep -E '^(Uid|Gid|Groups|NoNewPrivs|SigBlk|SigIgn|CapEff):' /proc/self/status
    echo "VT: $XDG_VTNR"
} > ~/state
for i in 1 2 3 4 5 6; do echo "line $i"; done
echo "no display to open" >&2
exit 3
"#;

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;
    let fake = FakeDesktop::new(SCRIPT)?;

    seat.keyboard.type_text(&format!("{USER}\n{PASSWORD}\n"))?;
    wait_for("the login screen says why", || Ok(console_text()?.contains("The session ended after")))?;
    ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
    let text = console_text()?;
    ensure!(text.contains("exit status 3"), "the exit status is missing:\n{text}");
    ensure!(text.contains("  line 6\n  no display to open"), "the last lines of the log are missing:\n{text}");
    ensure!(!text.contains("line 1\n"), "the log is too long:\n{text}");
    ensure!(last_line()? == "Name:", "the login screen does not ask for a name:\n{text}");
    println!("ok: the login screen is back and says why");

    let state = fs::read_to_string(STATE).context("the script did not run")?;
    nothing_is_left_over(&state)?;
    let vt: u32 = field(&state, "VT")?.parse()?;
    wait_for("the session is closed", no_user_session)?;
    wait_for("its worker is gone", || Ok(workers()?.len() == 1))?;
    let vt = Vt::open(vt)?;
    ensure!(vt.display()? == Display::Text && vt.switches_by_itself()?, "the session's VT was not put back");
    println!("ok: the session is closed, and its VT is as it was");

    drop(fake);
    seat.log_in()?;
    println!("ok: the next login works");
    Ok(())
}

/// The session is the user's and nobody else's: none of root's rights, no
/// line to the daemon, no blocked signal.
fn nothing_is_left_over(state: &str) -> Result<()> {
    for (name, value) in [
        // 3 is the folder that `ls` is reading.
        ("fds", "0 1 2 3"),
        ("Uid", "1000 1000 1000 1000"),
        ("Gid", "1000 1000 1000 1000"),
        ("Groups", "998 1000"),
        ("NoNewPrivs", "0"),
        ("SigBlk", "0000000000000000"),
        ("SigIgn", "0000000000000000"),
        ("CapEff", "0000000000000000"),
    ] {
        let found = field(state, name)?;
        ensure!(found == value, "the session's {name} is {found:?}, not {value:?}");
    }
    println!("ok: the session gets nothing it should not have");
    Ok(())
}

/// The value in `Name: value`, with single spaces.
fn field(state: &str, name: &str) -> Result<String> {
    let line = state.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
    Ok(line.with_context(|| format!("no {name} in {state}"))?.split_whitespace().collect::<Vec<_>>().join(" "))
}
