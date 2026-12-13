//! A desktop that runs and draws nothing does not keep anybody waiting
//! forever. It may only be slow, so it is not ended.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use crate::graphical;
use crate::picture::{GREETER, Monitor};
use crate::seat::{
    FakeDesktop, LOGIN_VT, PASSWORD, Session, USER, configure, configure_desktop, no_user_session, run as command,
    sessions, wait_for,
};

/// What the configuration below allows.
const START_TIMEOUT: Duration = Duration::from_secs(3);

pub fn run() -> Result<()> {
    configure_desktop()?;
    configure("[sessions]\nstart_timeout = 3\n")?;
    let fake = FakeDesktop::new("#!/bin/bash\nexec sleep 1000\n")?;
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    let greeter = graphical::greeter()?;

    let log_in = || -> Result<Instant> {
        std::thread::sleep(graphical::REACTION);
        seat.keyboard.type_text(&format!("{PASSWORD}\n"))
    };
    let start = log_in()?;
    wait_for("the session is in front", || Ok(seat.active.get()? != LOGIN_VT))?;
    let switched = Instant::now();
    seat.wait_for_front(LOGIN_VT)?;
    let waited = switched.elapsed();
    ensure!(waited >= START_TIMEOUT, "it had only {} ms", waited.as_millis());
    ensure!(waited < START_TIMEOUT * 2, "it took {} ms to give up", waited.as_millis());
    wait_for("the login screen says why", || Ok(graphical::count("has shown nothing for 3 s")? == 1))?;
    monitor.expect_no_gap(start)?;
    ensure!(monitor.now()?.is_by(GREETER), "the login screen cannot be seen: {}", monitor.now()?);
    println!("ok: the login screen is back after {:.1} s, and there was always a picture", waited.as_secs_f32());

    let session = session()?.context("the session was ended")?;
    ensure!(session.get("State") == "online", "the session does not run: {session:?}");
    ensure!(graphical::greeter()? == greeter, "there is another login screen");
    log_in()?;
    seat.wait_for_front(session.vt()?)?;
    ensure!(self::session()?.is_some_and(|now| now.id() == session.id()), "that is another session");
    println!("ok: it goes on, and logging in again returns to it");

    command("loginctl", &["kill-session", session.id()])?;
    seat.wait_for_front(LOGIN_VT)?;
    wait_for("the session is closed", no_user_session)?;
    drop(fake);
    monitor.wait_for(GREETER)?;
    graphical::log_in(&seat)?;
    println!("ok: the next login works");
    Ok(())
}

fn session() -> Result<Option<Session>> {
    let of_user = |session: &Session| session.get("Name") == USER && session.get("Seat") == "seat0";
    Ok(sessions()?.into_iter().find(of_user))
}
