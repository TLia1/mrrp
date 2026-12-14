//! Two people at one computer: each has a desktop, and only they and root
//! may put it on the screen.

use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, ensure};
use mrrp_sys::socket::Socket;

use crate::keyboard::{ALT, CTRL, F2, M, SUPER};
use crate::logout::log_in_and_settle;
use crate::seat::{
    LOGIN_VT, PASSWORD, Seat, Session, USER, configure, configure_desktop, greeters, has_login_screen, processes,
    run as command, sessions, wait_for, wait_for_some, wait_longer, workers,
};

const MRRP: &str = "/share/bin/mrrp";
const SECOND: &str = "second";

/// Where Mrrp listens.
const SOCKET: &str = "/run/mrrp/control.sock";

/// More than the daemon has room for.
const CROWD: u32 = 100;

/// How long a login screen stays that nobody needs, in seconds.
const IDLE_EXIT: u32 = 2;

pub fn run() -> Result<()> {
    configure_desktop()?;
    configure(&format!("[greeter]\nidle_exit = {IDLE_EXIT}\n"))?;
    command("useradd", &["--create-home", "--shell", "/usr/bin/bash", SECOND])?;
    command("sh", &["-c", &format!("echo '{SECOND}:{PASSWORD}' | chpasswd --crypt-method SHA512")])?;
    let seat = Seat::start()?;

    let first = log_in_and_settle(&seat)?;
    ensure!(first.vt()? == 2, "this scenario goes back there with Ctrl+Alt+F2, not to VT {}", first.vt()?);
    expect_refusal(SECOND, &["switch"])?;
    ask(USER, &["switch"])?;
    seat.wait_for_front(LOGIN_VT)?;
    wait_for("the login screen asks for a name", has_login_screen)?;
    println!("ok: `mrrp switch` shows the login screen, but not to somebody who is not there");

    seat.keyboard.type_text(&format!("{SECOND}\n{PASSWORD}\n"))?;
    let second = wait_for_some("the second user is logged in", || active_session_of(SECOND))?;
    ensure!(second.vt()? != first.vt()?, "both are on VT {}", first.vt()?);
    wait_for("the login screen is gone", || Ok(greeters()?.is_empty() && workers()?.len() == 2))?;
    ensure!(processes(&["mango"])?.len() == 2, "there are not two desktops");
    println!("ok: there are two desktops, on VT {} and VT {}", first.vt()?, second.vt()?);

    let of_first = format!("{USER}: mango, session {}", first.id());
    let of_second = format!("{SECOND}: mango, session {}", second.id());
    for (who, sees_first, sees_second) in [("root", true, true), (USER, true, false), (SECOND, false, true)] {
        let status = ask(who, &["status"])?;
        let is_right = status.contains(&of_first) == sees_first && status.contains(&of_second) == sees_second;
        ensure!(is_right, "{who} is told:\n{status}");
    }
    println!("ok: `mrrp status` shows everybody their own session, and root all of them");
    let silent = (0..CROWD).map(|_| Socket::connect(Path::new(SOCKET))).collect::<io::Result<Vec<_>>>()?;
    ensure!(ask("root", &["status"])?.contains(&of_first), "nobody is told anything any more");
    drop(silent);
    println!("ok: {CROWD} who connect and ask nothing are in nobody's way");

    expect_refusal(SECOND, &["switch", first.id()])?;
    expect_refusal(USER, &["reload"])?;
    ask(USER, &["switch", first.id()])?;
    seat.wait_for_front(first.vt()?)?;
    ask("root", &["switch", second.id()])?;
    seat.wait_for_front(second.vt()?)?;
    ask("root", &["switch", first.id()])?;
    seat.wait_for_front(first.vt()?)?;
    ensure!(greeters()?.is_empty(), "nobody needs a login screen for that");
    println!("ok: `mrrp switch` goes to a session, for its user and for root");

    // Somebody only has a look.
    ask(USER, &["switch"])?;
    wait_for("the login screen asks for a name", has_login_screen)?;
    std::thread::sleep(Duration::from_secs(u64::from(IDLE_EXIT) + 1));
    ensure!(has_login_screen()?, "it has left while somebody looked at it");
    seat.keyboard.press(&[CTRL, ALT, F2])?;
    seat.wait_for_front(first.vt()?)?;
    let took = wait_longer(Duration::from_secs(u64::from(IDLE_EXIT) * 2), "the login screen leaves", || {
        Ok(greeters()?.is_empty())
    })?;
    ensure!(took.as_secs_f32() > 1.0, "it has left after {} ms", took.as_millis());
    println!("ok: a login screen that nobody needs leaves after {:.1} s", took.as_secs_f32());

    seat.keyboard.press(&[SUPER, M])?;
    seat.wait_for_front(LOGIN_VT)?;
    wait_for("the login screen asks for a name", has_login_screen)?;
    wait_for("the first session is closed", || Ok(session_of(USER)?.is_none()))?;
    ensure!(session_of(SECOND)?.is_some(), "the second one has ended with it");
    println!("ok: a logout ends one of them, and leads to the login screen");

    let log = ask("root", &["log"])?;
    let timeline = [" 0  mrrpd[", "PAM has an answer", "second is logging in to mango on VT ", "the session on VT "];
    for part in timeline {
        ensure!(log.contains(part), "{part:?} is not in what `mrrp log` prints:\n{log}");
    }
    ensure!(!log.contains(&format!("{USER} is logging in")), "that is more than the last login:\n{log}");
    println!("ok: `mrrp log` shows the last login");
    Ok(())
}

/// Runs `mrrp` as this user, and returns what it prints.
fn ask(who: &str, arguments: &[&str]) -> Result<String> {
    command("runuser", &[&["-u", who, "--", MRRP], arguments].concat())
}

fn expect_refusal(who: &str, arguments: &[&str]) -> Result<()> {
    let output = Command::new("runuser").args(["-u", who, "--", MRRP]).args(arguments).output()?;
    let why = String::from_utf8_lossy(&output.stderr);
    // And not because something else has gone wrong.
    let is_refused = !output.status.success() && ["only root", "not yours"].iter().any(|text| why.contains(text));
    ensure!(is_refused, "`mrrp {}` as {who} ended with {}: {why}", arguments.join(" "), output.status);
    Ok(())
}

/// Not counting what logind lists as closing.
fn session_of(user: &str) -> Result<Option<Session>> {
    let is_theirs = |session: &Session| {
        session.get("Name") == user && session.get("Seat") == "seat0" && session.get("State") != "closing"
    };
    Ok(sessions()?.into_iter().find(is_theirs))
}

fn active_session_of(user: &str) -> Result<Option<Session>> {
    Ok(session_of(user)?.filter(|session| session.get("Active") == "yes"))
}
