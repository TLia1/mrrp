//! Whoever is logged in already and logs in once more gets back to what they
//! left, unlocked, and not to a second desktop.

use std::fs::{self, File};
use std::process::Command;

use anyhow::{Result, ensure};
use mrrp_sys::vt::{Vt, switch_to};

use crate::logout::log_in_and_settle;
use crate::seat::{
    LOGIN_VT, PASSWORD, PATIENCE, Seat, USER, asks_for_name, configure, configure_desktop, greeters, processes,
    run as command, sessions, user_session, wait_for, wait_for_some, workers,
};

const SIGNALS: &str = "/run/unlock-signals";

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;
    let session = log_in_and_settle(&seat, &greeters()?)?;

    // A desktop unlocks its screen when logind tells it to.
    let matches = "type='signal',interface='org.freedesktop.login1.Session',member='Unlock'";
    let output = File::create(SIGNALS)?;
    let mut monitor = Command::new("busctl")
        .args(["--system", "monitor", "--match", matches])
        .stdout(output.try_clone()?)
        // Where it says that it has begun.
        .stderr(output)
        .spawn()?;
    wait_for("the monitor listens", || Ok(fs::read_to_string(SIGNALS)?.contains("Monitoring")))?;

    let greeter = greeters()?;
    switch_to(&Vt::console()?, LOGIN_VT, PATIENCE)?;
    seat.keyboard.type_text(&format!("{USER}\n{PASSWORD}\n"))?;
    seat.wait_for_front(session.vt()?)?;
    let again = wait_for_some("the session is active again", user_session)?;
    ensure!(again.id() == session.id(), "it is another session: {again:?}");
    ensure!(processes(&["mango"])?.len() == 1, "there is a second desktop");
    let of_user = sessions()?.into_iter().filter(|session| session.get("Name") == USER);
    ensure!(of_user.filter(|session| session.get("Seat") == "seat0").count() == 1, "there is a second session");
    println!("ok: logging in again leads back to session {}", session.id());

    wait_for("the session is told to unlock", || Ok(fs::read_to_string(SIGNALS)?.contains("Member=Unlock")))?;
    println!("ok: it was told to unlock");
    monitor.kill()?;
    monitor.wait()?;

    wait_for("the login screen is replaced", || {
        let now = greeters()?;
        Ok(now.len() == 1 && now != greeter && asks_for_name()?)
    })?;
    // One for the login screen, one for the session.
    wait_for("the worker that asked for the password is gone", || Ok(workers()?.len() == 2))?;
    println!("ok: the login screen is a new one, and nobody else is left");

    configure("[sessions]\nreuse = false\n")?;
    command("systemctl", &["reload", "mrrp.service"])?;
    let replaced = greeters()?;
    wait_for("the login screen goes by the new rules", || Ok(greeters()? != replaced && asks_for_name()?))?;
    switch_to(&Vt::console()?, LOGIN_VT, PATIENCE)?;
    seat.keyboard.type_text(&format!("{USER}\n{PASSWORD}\n"))?;
    let second = wait_for_some("there is another session", || Ok(user_session()?.filter(|s| s.id() != session.id())))?;
    ensure!(second.vt()? != session.vt()?, "both are on the same VT");
    println!("ok: with reuse = false, there is a second one on VT {}", second.vt()?);
    Ok(())
}
