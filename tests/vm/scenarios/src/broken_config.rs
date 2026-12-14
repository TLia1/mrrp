//! Mistakes in the configuration are shown with their line and column, and
//! keep nobody from logging in.

use std::fs;
use std::process::Command;

use anyhow::{Result, ensure};
use mrrp_sys::vt::{Vt, switch_to};

use crate::logout::log_in_and_settle;
use crate::seat::{
    LOGIN_VT, PATIENCE, Seat, configure, configure_desktop, console_text, greeters, has_login_screen, run as command,
    wait_for,
};

/// A text login. Nobody is logged in there.
const OTHER_VT: u32 = 5;

pub fn run() -> Result<()> {
    configure_desktop()?;
    configure("[users]\nmin_uid = \"many\"\nhidden = []\n")?;
    fs::create_dir("/etc/mrrp/conf.d")?;
    fs::write("/etc/mrrp/conf.d/10-broken.toml", "[sessions]\ndefault = \n")?;

    let seat = Seat::start()?;
    let text = console_text()?;
    ensure!(text.contains("mrrp.toml:2:11 users.min_uid: "), "the login screen does not say where:\n{text}");
    ensure!(text.contains("(and 2 more, see \"mrrp check\")"), "it does not say how many:\n{text}");
    println!("ok: the login screen shows the first mistake, with line and column");

    let places = [
        "/etc/mrrp/mrrp.toml:2:11: error: ",
        "/etc/mrrp/mrrp.toml:3:1: warning: ",
        "/etc/mrrp/conf.d/10-broken.toml:2:",
    ];
    let journal = command("journalctl", &["--boot", "--output=cat", "--unit=mrrp.service"])?;
    let check = Command::new("/share/bin/mrrp").arg("check").output()?;
    ensure!(check.status.code() == Some(1), "`mrrp check` ended with {}", check.status);
    let check = String::from_utf8(check.stdout)?;
    for place in places {
        ensure!(journal.contains(place), "{place} is not in the journal");
        ensure!(check.contains(place), "{place} is not in\n{check}");
    }
    println!("ok: the journal and `mrrp check` have all of them");

    log_in_and_settle(&seat)?;
    println!("ok: logging in works all the same");

    let console = Vt::console()?;
    switch_to(&console, LOGIN_VT, PATIENCE)?;
    wait_for("the next login screen complains too", || {
        Ok(has_login_screen()? && console_text()?.contains("mrrp.toml:2:11"))
    })?;
    switch_to(&console, OTHER_VT, PATIENCE)?;
    fs::remove_file("/etc/mrrp/conf.d/10-broken.toml")?;
    configure("[users]\nmin_uid = 1000\n")?;
    command("systemctl", &["reload", "mrrp.service"])?;
    // One that nobody sees makes room for one that has read it.
    wait_for("the login screen is gone", || Ok(greeters()?.is_empty()))?;
    switch_to(&console, LOGIN_VT, PATIENCE)?;
    wait_for("the next one has nothing to complain about", || {
        let text = console_text()?;
        Ok(has_login_screen()? && text.contains("Name [tester]:") && !text.contains("mrrp.toml"))
    })?;
    println!("ok: a reload is enough to correct it");
    Ok(())
}
