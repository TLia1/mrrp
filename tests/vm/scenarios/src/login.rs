//! A name and a password lead to Mango, in a session that logind, sudo and
//! polkit take for what it is.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Instant;

use anyhow::{Result, bail, ensure};
use mrrp_sys::vt::{Display, Vt};

use crate::picture::{DESKTOP, GREETER, Monitor};
use crate::seat::{LOGIN_VT, USER, configure_desktop, processes, sessions, wait_for, workers};
use crate::{graphical, inside};

pub fn run() -> Result<()> {
    configure_desktop()?;
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    the_login_screen_has_few_rights()?;
    ensure!(monitor.now()?.is_by(GREETER), "the login screen is not what can be seen: {}", monitor.now()?);

    let start = Instant::now();
    let session = graphical::log_in(&seat)?;
    session.expect(&[
        ("Active", "yes"),
        ("State", "active"),
        ("Seat", "seat0"),
        ("Class", "user"),
        ("Type", "wayland"),
        ("Desktop", "mango"),
        ("Service", "mrrp"),
        ("Remote", "no"),
    ])?;
    ensure!(seat.active.get()? == session.vt()?, "the session's VT is not in front");
    println!("ok: session {} of {USER} is active on VT {}", session.id(), session.vt()?);

    let desktops = processes(&["mango"])?;
    let [desktop] = desktops[..] else { bail!("Mango is not running once: {desktops:?}") };
    the_environment_is_complete(desktop)?;

    inside::expect_ok()?;
    ensure!(!polkit_allows_outside()?, "polkit allows the same outside the session: the check means nothing");
    println!("ok: sudo and polkit work inside it");

    let logs = crate::seat::run("journalctl", &["--boot", "--output=cat", "--identifier=mrrp-session", "_UID=1000"])?;
    ensure!(!logs.trim().is_empty(), "what Mango says is not in the journal as the user's");
    println!("ok: its output is in the journal");

    let journal = crate::seat::run("journalctl", &["--boot", "--output=cat"])?;
    let secret = format!("password={}", crate::seat::PASSWORD);
    ensure!(!journal.contains(&secret), "the password is in the journal");

    wait_for("the login screen is gone", graphical::is_gone)?;
    wait_for("its worker is gone", || Ok(workers()?.len() == 1))?;
    ensure!(seat.active.get()? == session.vt()?, "it has taken the front with it");
    wait_for("its session is closed", || Ok(sessions()?.iter().all(|session| session.get("Name") != "mrrp")))?;
    // Whoever goes there has to wait for one, and is not to see a console.
    std::thread::sleep(graphical::REACTION);
    let vt = Vt::open(LOGIN_VT)?;
    ensure!(vt.display()? == Display::Graphics && !vt.switches_by_itself()?, "VT {LOGIN_VT} is a console again");
    println!("ok: the login screen is gone, and Mrrp holds its VT");

    ensure!(monitor.now()?.is_by(DESKTOP), "the desktop is not what can be seen: {}", monitor.now()?);
    monitor.expect_no_gap(start)?;
    println!("ok: from the password to the desktop, there was always a picture");
    Ok(())
}

/// It runs as a user of its own, with no service manager beside it.
fn the_login_screen_has_few_rights() -> Result<()> {
    let sessions = sessions()?;
    let [greeter] = &sessions[..] else { bail!("expected only the login screen's session: {sessions:?}") };
    greeter.expect(&[("Name", "mrrp"), ("Class", "user-light"), ("Seat", "seat0"), ("Active", "yes")])?;
    let units = crate::seat::run("systemctl", &["list-units", "--no-legend", "--plain", "user@*.service"])?;
    ensure!(units.trim().is_empty(), "a service manager was started for the login screen: {units}");
    for id in graphical::greeters()? {
        let status = std::fs::read_to_string(format!("/proc/{id}/status"))?;
        let uids = status.lines().find_map(|line| line.strip_prefix("Uid:")).unwrap_or_default();
        ensure!(uids.split_whitespace().all(|uid| uid != "0"), "the greeter has root's rights: {uids}");
    }
    println!("ok: the login screen runs as mrrp, in a light session");
    Ok(())
}

/// What the desktop was started with. It changes some of it for its own children.
fn the_environment_is_complete(desktop: u32) -> Result<()> {
    let environment = std::fs::read(format!("/proc/{desktop}/environ"))?;
    let environment = String::from_utf8(environment)?;
    let environment: BTreeMap<&str, &str> =
        environment.split('\0').filter_map(|variable| variable.split_once('=')).collect();
    for (name, value) in [
        ("USER", USER),
        ("LOGNAME", USER),
        ("HOME", "/home/tester"),
        ("SHELL", "/usr/bin/bash"),
        ("XDG_SEAT", "seat0"),
        ("XDG_SESSION_TYPE", "wayland"),
        ("XDG_SESSION_CLASS", "user"),
        ("XDG_SESSION_DESKTOP", "mango"),
        ("XDG_CURRENT_DESKTOP", "mango:wlroots"),
        ("DESKTOP_SESSION", "mango"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
    ] {
        let found = environment.get(name);
        ensure!(found == Some(&value), "{name} is {found:?}, not {value:?}");
    }
    for name in ["XDG_SESSION_ID", "XDG_VTNR", "PATH"] {
        ensure!(environment.contains_key(name), "{name} is not set");
    }
    // The daemon's own, and traces of how the environment was built.
    for name in ["NOTIFY_SOCKET", "INVOCATION_ID", "JOURNAL_STREAM", "MRRP_SESSION", "SHLVL"] {
        ensure!(!environment.contains_key(name), "{name} is set");
    }
    println!("ok: the desktop has the environment of a session, and nothing of the service's");
    Ok(())
}

fn polkit_allows_outside() -> Result<bool> {
    let check = format!("exec pkcheck --action-id {} --process $$", inside::POLKIT_ACTION);
    let output = Command::new("runuser").args(["-u", USER, "--", "sh", "-c", &check]).output()?;
    Ok(output.status.success())
}
