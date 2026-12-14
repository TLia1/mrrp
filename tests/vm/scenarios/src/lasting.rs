//! A session outlives the daemon and its own worker, and its end is noticed
//! all the same.

use std::time::Duration;

use anyhow::{Result, bail, ensure};

use crate::graphical::{self, log_out, ready};
use crate::seat::{
    LOGIN_VT, PASSWORD, Seat, Session, configure_desktop, main_process, parent, processes, run, user_session, wait_for,
    workers,
};

const MRRP: &str = "/share/bin/mrrp";

/// Longer than a session has to last to count as one that works.
const SETTLED: Duration = Duration::from_secs(4);

pub fn daemon_kill() -> Result<()> {
    let seat = replace_the_daemon(kill_the_daemon)?;
    while_a_session_starts(&seat, kill_the_daemon)
}

fn kill_the_daemon() -> Result<()> {
    let before = main_process("mrrp.service")?;
    run("kill", &["-KILL", &before.to_string()])?;
    wait_for("there is another daemon", || Ok(main_process("mrrp.service").is_ok_and(|now| now != before)))?;
    Ok(())
}

pub fn daemon_restart() -> Result<()> {
    replace_the_daemon(|| run("systemctl", &["restart", "mrrp.service"]).map(drop)).map(drop)
}

pub fn daemon_stop_start() -> Result<()> {
    replace_the_daemon(|| {
        run("systemctl", &["stop", "mrrp.service"])?;
        std::thread::sleep(graphical::REACTION);
        run("systemctl", &["start", "mrrp.service"]).map(drop)
    })
    .map(drop)
}

fn replace_the_daemon(replace: impl Fn() -> Result<()>) -> Result<Seat> {
    configure_desktop()?;
    let (seat, session, desktop) = settled_session()?;
    // The second time, the daemon has not started the worker itself.
    for _ in 0..2 {
        replace()?;
        wait_for("the new daemon knows the session", || {
            let status = run(MRRP, &["status"]).unwrap_or_default();
            Ok(status.contains(&format!("tester: mango, session {}", session.id())))
        })?;
        expect_untouched(&seat, &session, &desktop)?;
        ensure!(workers()?.len() == 1 && graphical::is_gone()?, "somebody is there whom nobody needs");
    }
    println!("ok: the session goes on, and two daemons in a row know it");
    leave(&seat)?;
    println!("ok: its end leads back to the login screen");
    Ok(seat)
}

pub fn worker_kill() -> Result<()> {
    configure_desktop()?;
    let (seat, session, desktop) = settled_session()?;
    kill_the_worker(&desktop)?;
    std::thread::sleep(graphical::REACTION);
    ensure!(processes(&["mango"])? == desktop, "the desktop has ended");
    ensure!(seat.active.get()? == session.vt()?, "the desktop is not in front any more");
    println!("ok: the desktop goes on without its worker");
    // The next daemon has only the desktop's process to go by.
    kill_the_daemon()?;
    std::thread::sleep(graphical::REACTION);
    ensure!(processes(&["mango"])? == desktop, "the desktop has ended with the daemon");
    ensure!(seat.active.get()? == session.vt()?, "the next daemon has taken the desktop from the front");
    println!("ok: and without the daemon that knew its worker");
    leave(&seat)?;
    println!("ok: its end leads back to the login screen");
    while_a_session_starts(&seat, || kill_the_worker(&processes(&["mango"])?))
}

/// The one that has started this desktop.
fn kill_the_worker(desktop: &[u32]) -> Result<()> {
    let [desktop] = desktop else { bail!("there is not one desktop, but {desktop:?}") };
    let worker = parent(*desktop)?;
    ensure!(workers()?.contains(&worker), "the desktop has not been started by a worker");
    run("kill", &["-KILL", &worker.to_string()]).map(drop)
}

/// Nobody can say yet whether the session works, and it goes on all the same.
fn while_a_session_starts(seat: &Seat, kill: impl Fn() -> Result<()>) -> Result<()> {
    for is_drawn in [false, true] {
        wait_for("the login screen is ready", || Ok(graphical::greeters()?.len() == 1 && workers()?.len() == 2))?;
        std::thread::sleep(graphical::REACTION);
        let before = frames_drawn()?;
        seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
        if is_drawn {
            wait_for("the desktop has drawn something", || Ok(frames_drawn()? > before))?;
        } else {
            wait_for("the desktop has started", || Ok(!processes(&["mango"])?.is_empty()))?;
        }
        let desktop = processes(&["mango"])?;
        kill()?;
        std::thread::sleep(SETTLED);
        ensure!(processes(&["mango"])? == desktop, "the desktop has ended (is drawn: {is_drawn})");
        ensure!(seat.active.get()? != LOGIN_VT, "the desktop is not in front any more (is drawn: {is_drawn})");
        ensure!(graphical::is_gone()?, "there is a login screen that nobody needs (is drawn: {is_drawn})");
        leave(seat)?;
    }
    println!("ok: the same when the session is only just starting, or has only just drawn something");
    Ok(())
}

/// How many desktops have drawn something so far.
fn frames_drawn() -> Result<usize> {
    let journal = run("journalctl", &["--boot", "--output=cat", "--identifier=mrrpd"])?;
    Ok(journal.matches(" has drawn its first frame after ").count())
}

fn leave(seat: &Seat) -> Result<()> {
    log_out(seat)?;
    wait_for("there is a login screen", || Ok(graphical::greeters()?.len() == 1))?;
    Ok(())
}

fn settled_session() -> Result<(Seat, Session, Vec<u32>)> {
    let seat = graphical::start()?;
    ready()?;
    let session = graphical::log_in(&seat)?;
    wait_for("the login screen is gone", || Ok(graphical::is_gone()? && workers()?.len() == 1))?;
    Ok((seat, session, processes(&["mango"])?))
}

fn expect_untouched(seat: &Seat, session: &Session, desktop: &[u32]) -> Result<()> {
    ensure!(processes(&["mango"])? == desktop, "the desktop has ended");
    ensure!(user_session()?.is_some_and(|now| now.id() == session.id()), "the session is not active any more");
    ensure!(seat.active.get()? == session.vt()?, "the desktop is not in front any more");
    Ok(())
}
