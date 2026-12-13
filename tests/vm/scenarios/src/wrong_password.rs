//! A wrong password is reported at once, the next attempt waits for PAM's
//! delay, and the failure is on record once.

use std::time::Duration;

use anyhow::{Result, ensure};

use crate::inside;
use crate::seat::{
    PASSWORD, Seat, USER, asks_for_name, configure_desktop, console_text, failed_attempts, last_line, wait_for,
};

const MESSAGE: &str = "Wrong name or password.";

/// `pam_unix` asks for 2 s, and libpam varies that by up to half.
const SHORTEST_DELAY: Duration = Duration::from_millis(900);

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;

    seat.keyboard.type_text(&format!("{USER}\n"))?;
    wait_for("the password is asked for", || Ok(last_line()? == "Password:"))?;
    seat.keyboard.type_text("wrong")?;
    ensure!(last_line()? == "Password:", "the password can be seen:\n{}", console_text()?);
    let pressed = seat.keyboard.type_text("\n")?;
    wait_for("the login is refused", || Ok(console_text()?.contains(MESSAGE)))?;
    let told = pressed.elapsed();
    ensure!(told < Duration::from_millis(50), "it took {told:?} to say so");

    wait_for("the password is asked for again", || Ok(last_line()? == "Password:"))?;
    let waited = pressed.elapsed();
    ensure!(waited >= SHORTEST_DELAY, "the next attempt began after {waited:?}");
    println!("ok: refused after {} ms, next attempt after {} ms", told.as_millis(), waited.as_millis());
    ensure!(failed_attempts()? == 1, "pam_faillock has {} records", failed_attempts()?);
    println!("ok: one failed attempt is on record");

    // Going back to the name is no way around the delay.
    seat.keyboard.type_text("wrong")?;
    let pressed = seat.keyboard.type_text("\n")?;
    wait_for("the login is refused again", || Ok(console_text()?.matches(MESSAGE).count() == 2))?;
    seat.keyboard.press(&[crate::keyboard::ESC])?;
    wait_for("the name is asked for", asks_for_name)?;
    seat.keyboard.type_text(&format!("{USER}\n"))?;
    wait_for("the password is asked for", || Ok(last_line()? == "Password:"))?;
    let waited = pressed.elapsed();
    ensure!(waited >= SHORTEST_DELAY, "another attempt began after {waited:?}");
    println!("ok: starting over does not shorten the delay");

    seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
    wait_for("the desktop has started", || Ok(std::path::Path::new(inside::REPORT).exists()))?;
    ensure!(failed_attempts()? == 0, "a successful login did not clear the record");
    println!("ok: the right password still works");
    Ok(())
}
