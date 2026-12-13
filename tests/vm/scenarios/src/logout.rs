//! Leaving the desktop leads back to the login screen, from which the next
//! login works like the first. A session that ends in the background changes
//! nothing in front.

use std::fs;

use anyhow::{Result, ensure};
use mrrp_sys::vt::{Display, Vt, switch_to};

use crate::inside;
use crate::keyboard::{M, SUPER};
use crate::seat::{
    LOGIN_VT, PATIENCE, Seat, Session, configure_desktop, greeters, last_line, no_user_session, run as command,
    wait_for, workers,
};

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;
    let first_greeter = greeters()?;

    let session = log_in_and_settle(&seat, &first_greeter)?;
    let second_greeter = greeters()?;
    let pressed = seat.keyboard.press(&[SUPER, M])?;
    seat.wait_for_front(LOGIN_VT)?;
    println!("ok: the login screen came to the front {} ms after Super+M", pressed.elapsed().as_millis());
    ensure!(last_line()? == "Name:", "it does not ask for a name");
    ensure!(greeters()? == second_greeter, "it is not the one that was waiting");
    all_is_closed(&session)?;
    println!("ok: the session is closed, and its VT is as it was");

    let session = log_in_and_settle(&seat, &second_greeter)?;
    switch_to(&Vt::console()?, LOGIN_VT, PATIENCE)?;
    command("loginctl", &["terminate-session", session.id()])?;
    all_is_closed(&session)?;
    ensure!(seat.active.get()? == LOGIN_VT, "a session in the background took the front with it");
    println!("ok: a second session ended in the background");

    seat.log_in()?;
    println!("ok: the next login works");
    Ok(())
}

/// Logs in and waits until the login screen has been replaced: from then on
/// the session counts as working.
fn log_in_and_settle(seat: &Seat, greeter: &[u32]) -> Result<Session> {
    let _ = fs::remove_file(inside::REPORT);
    let session = seat.log_in()?;
    wait_for("the login screen is replaced", || {
        let now = greeters()?;
        Ok(now.len() == 1 && now != greeter && last_line()? == "Name:")
    })?;
    Ok(session)
}

fn all_is_closed(session: &Session) -> Result<()> {
    wait_for("the session is closed", no_user_session)?;
    wait_for("its worker is gone", || Ok(workers()?.len() == 1))?;
    // A worker that was killed leaves the same traces as one that closed its
    // session, but the daemon has noticed.
    let journal = command("journalctl", &["--boot", "--output=cat", "--unit=mrrp.service"])?;
    ensure!(!journal.contains("the worker of the session"), "the worker did not close the session itself");
    let vt = Vt::open(session.vt()?)?;
    ensure!(vt.display()? == Display::Text && vt.switches_by_itself()?, "the session's VT was not put back");
    let _ = fs::remove_file(inside::REPORT);
    Ok(())
}
