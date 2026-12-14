//! A user who needs no password is logged in when the computer starts, and
//! not again after a logout unless that is what the configuration says.

use std::fs;
use std::time::Duration;

use anyhow::{Result, ensure};

use crate::inside;
use crate::keyboard::{M, SUPER};
use crate::seat::{
    LOGIN_VT, Seat, asks_for_name, configure, configure_desktop, console_text, greeters, has_login_screen,
    no_user_session, restart_mrrp, run as command, user_session, wait_for,
};

/// Long enough for another login, if there were one.
const A_WHILE: Duration = Duration::from_secs(2);

pub fn run() -> Result<()> {
    configure_desktop()?;
    configure("[autologin]\nuser = \"nobody-here\"\n")?;
    let seat = Seat::without_mrrp()?;
    command("systemctl", &["start", "mrrp.service"])?;
    wait_for("the login screen says that it did not work", || {
        Ok(console_text()?.contains("nobody-here was not logged in automatically") && asks_for_name()?)
    })?;
    ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
    println!("ok: a user who does not exist leads to the login screen");

    // As after a boot.
    command("systemctl", &["stop", "mrrp.service"])?;
    fs::remove_file("/run/mrrp/started")?;
    configure("[autologin]\nuser = \"tester\"\n")?;
    command("systemctl", &["start", "mrrp.service"])?;
    let session = seat.desktop()?;
    session.expect(&[("Service", "mrrp-autologin"), ("Class", "user"), ("Type", "wayland"), ("Desktop", "mango")])?;
    ensure!(seat.active.get()? == session.vt()?, "the desktop is not in front");
    inside::expect_ok()?;
    println!("ok: the desktop is there without a password");

    log_out(&seat)?;
    std::thread::sleep(A_WHILE);
    ensure!(no_user_session()? && has_login_screen()?, "a logout does not last");
    restart_mrrp()?;
    std::thread::sleep(A_WHILE);
    ensure!(no_user_session()? && has_login_screen()?, "a restart of the service logs the user in again");
    println!("ok: after a logout it is not repeated, not even by a restart of the service");

    configure("[autologin]\nuser = \"tester\"\nagain = true\n")?;
    command("systemctl", &["reload", "mrrp.service"])?;
    let first = seat.log_in()?;
    leave(&seat)?;
    // Between the two there may be no session for only a millisecond or two.
    wait_for("there is another session", || Ok(user_session()?.is_some_and(|next| next.id() != first.id())))?;
    let second = seat.desktop()?;
    second.expect(&[("Service", "mrrp-autologin")])?;
    println!("ok: with again = true, it is repeated after a logout");
    Ok(())
}

fn log_out(seat: &Seat) -> Result<()> {
    leave(seat)?;
    wait_for("the session is over", no_user_session)?;
    Ok(())
}

/// Leaves the desktop, after it has been there long enough to be no failure.
fn leave(seat: &Seat) -> Result<()> {
    wait_for("the session counts as working", || Ok(greeters()?.is_empty()))?;
    fs::remove_file(inside::REPORT)?;
    seat.keyboard.press(&[SUPER, M])?;
    Ok(())
}
