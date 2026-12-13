//! The login screen offers what is installed and what the configuration does
//! not hide, and remembers what was chosen.

use std::fs;

use anyhow::{Result, ensure};

use crate::keyboard::TAB;
use crate::seat::{
    PASSWORD, Seat, USER, configure, configure_desktop, console_text, greeters, install_sessions, last_line,
    restart_mrrp, user_session, wait_for, wait_for_some, write_script,
};

const STATE: &str = "/var/lib/mrrp/state.toml";

pub fn run() -> Result<()> {
    configure_desktop()?;
    // Long enough to count as a session that works.
    write_script("/run/probe", "#!/bin/bash\ntouch ~/probe\nexec sleep 4\n")?;
    let session = |name: &str, more: &str| format!("[Desktop Entry]\nName={name}\nExec=/run/probe\n{more}");
    install_sessions(&[
        ("probe", &session("Probe", "")),
        ("not-listed", &session("Not listed", "NoDisplay=true\n")),
        ("not-installed", &session("Not installed", "TryExec=no-such-program\n")),
        ("not-wanted", &session("Not wanted", "")),
    ])?;
    configure("[sessions]\nhide = [\"not-wanted\"]\n")?;
    let seat = Seat::start()?;
    let text = console_text()?;
    ensure!(text.contains("Users: tester (Test User)"), "the user is not listed:\n{text}");
    ensure!(last_line()? == "Name [tester]:", "the only user is not preselected:\n{text}");

    // Mango, Probe, and round again.
    for name in ["Probe", "Mango", "Probe"] {
        seat.keyboard.press(&[TAB])?;
        wait_for(&format!("{name} is chosen"), || Ok(session_shown()?.as_deref() == Some(name)))?;
    }
    ensure!(!console_text()?.contains("Not"), "a hidden session is offered:\n{}", console_text()?);
    println!("ok: Tab goes through the sessions that are offered");

    let greeter = greeters()?;
    seat.keyboard.type_text(&format!("\n{PASSWORD}\n"))?;
    let session = wait_for_some("the user is logged in", user_session)?;
    session.expect(&[("Desktop", "probe")])?;
    ensure!(session.get("Name") == USER);
    println!("ok: Enter alone takes the user who is offered");

    wait_for("the session counts as working", || Ok(greeters()? != greeter && fs::exists(STATE)?))?;
    let state = fs::read_to_string(STATE)?;
    ensure!(state.contains("last_user = \"tester\"") && state.contains("\"tester\" = \"probe\""), "it says:\n{state}");
    wait_for("the session is over", || Ok(user_session()?.is_none()))?;
    restart_mrrp()?;
    seat.keyboard.type_text("\n")?;
    wait_for("the last session is chosen", || Ok(session_shown()?.as_deref() == Some("Probe")))?;
    println!("ok: user and session are remembered");
    Ok(())
}

/// The session that the login screen named last.
fn session_shown() -> Result<Option<String>> {
    Ok(console_text()?.lines().filter_map(|line| line.strip_prefix("Session: ")).next_back().map(str::to_owned))
}
