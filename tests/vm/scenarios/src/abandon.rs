//! Going back to the name ends the worker that asked for the password, and
//! does not count as a wrong one. Three of those would lock the account.

use anyhow::{Result, ensure};

use crate::keyboard::ESC;
use crate::seat::{Seat, USER, configure_desktop, failed_attempts, last_line, wait_for, workers};

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;
    let before = workers()?;
    ensure!(before.len() == 1, "only the login screen should have a worker: {before:?}");

    for name in [USER, "nobody-here", USER, USER, USER, USER] {
        seat.keyboard.type_text(&format!("{name}\n"))?;
        wait_for("the password is asked for", || Ok(last_line()? == "Password:"))?;
        ensure!(workers()?.len() == 2, "no worker asks for the password");
        seat.keyboard.type_text("half")?;
        seat.keyboard.press(&[ESC])?;
        wait_for("the name is asked for", || Ok(last_line()? == "Name:"))?;
        wait_for("the worker is gone", || Ok(workers()? == before))?;
    }
    ensure!(failed_attempts()? == 0, "pam_faillock has {} records", failed_attempts()?);
    println!("ok: six abandoned attempts left no worker and no record");

    // Before the worker has even asked.
    seat.keyboard.type_text(&format!("{USER}\n"))?;
    seat.keyboard.press(&[ESC])?;
    seat.log_in()?;
    println!("ok: the next login works, also right after an abandoned one");
    Ok(())
}
