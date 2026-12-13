//! The computer starts with a splash on the screen, and that stays until
//! there is something else to see. Mrrp starts with the computer here, and
//! not when the scenario says so.

use std::time::Instant;

use anyhow::{Result, bail, ensure};
use mrrp_sys::vt::{Display, Vt};

use crate::picture::{DESKTOP, GREETER, Monitor, SPLASH, describe};
use crate::seat::{LOGIN_VT, Seat, asks_for_name, configure, configure_desktop, processes, run, wait_for};
use crate::{graphical, inside};

/// The login screen takes the place of the splash.
pub fn login_screen() -> Result<()> {
    configure_desktop()?;
    let (seat, monitor, start) = watch_the_boot()?;
    monitor.wait_for(GREETER)?;
    expect_the_end_of(&monitor, start)?;
    println!("ok: the login screen follows the splash, with nothing in between");
    ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
    graphical::ready()?;
    graphical::log_in(&seat)?;
    monitor.expect_no_gap(start)?;
    println!("ok: and the desktop follows the login screen");
    Ok(())
}

/// There is no login screen: the desktop takes the place of the splash.
pub fn autologin() -> Result<()> {
    configure_desktop()?;
    configure("[autologin]\nuser = \"tester\"\n")?;
    let (seat, monitor, start) = watch_the_boot()?;
    let session = seat.desktop()?;
    ensure!(seat.active.get()? == session.vt()?, "the desktop is not in front");
    inside::expect_ok()?;
    monitor.wait_for(DESKTOP)?;
    expect_the_end_of(&monitor, start)?;
    let scenes = monitor.since(start)?;
    ensure!(
        !scenes.iter().any(|scene| scene.is_by(GREETER)),
        "the login screen has flashed up:\n{}",
        describe(&scenes, start)
    );
    println!("ok: the desktop follows the splash, with nothing in between");

    let greeter = graphical::greeter()?;
    wait_for("the login screen is replaced", || graphical::is_replaced(greeter))?;
    monitor.expect_no_gap(start)?;
    println!("ok: it settles, and a login screen waits behind it");
    Ok(())
}

/// The same, but nobody can be logged in. The login screen says so.
pub fn failure() -> Result<()> {
    configure_desktop()?;
    configure("[autologin]\nuser = \"nobody-here\"\n")?;
    let (seat, monitor, start) = watch_the_boot()?;
    monitor.wait_for(GREETER)?;
    expect_the_end_of(&monitor, start)?;
    println!("ok: the login screen follows the splash, with nothing in between");
    graphical::ready()?;
    graphical::log_in(&seat)?;
    println!("ok: somebody else can log in");
    Ok(())
}

/// The text greeter needs the console, so the splash ends before it starts.
pub fn text() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::without_mrrp()?;
    let monitor = Monitor::start_after(SPLASH)?;
    run("systemd-notify", &["--ready"])?;
    wait_for("the login screen asks for a name", asks_for_name)?;
    wait_for("the splash ends", || Ok(splashes()?.is_empty()))?;
    let vt = Vt::open(LOGIN_VT)?;
    ensure!(vt.display()? == Display::Text, "nobody can read what the text greeter writes");
    ensure!(!monitor.now()?.is_by(SPLASH), "the splash still hides it: {}", monitor.now()?);
    seat.log_in()?;
    println!("ok: the text greeter can be read and used");
    Ok(())
}

/// One that does nothing is killed, and Mrrp goes on without it.
pub fn hanging() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::new()?;
    let monitor = Monitor::start_after(SPLASH)?;
    let [splash] = splashes()?[..] else { bail!("there is not one splash") };
    run("kill", &["-STOP", &splash.to_string()])?;
    run("systemd-notify", &["--ready"])?;
    monitor.wait_for(GREETER)?;
    ensure!(splashes()?.is_empty(), "it is still there");
    println!("ok: the login screen takes the place of a splash that hangs");
    graphical::ready()?;
    graphical::log_in(&seat)?;
    println!("ok: and lets the user in");
    Ok(())
}

/// One that has no picture yet, because it still looks for the graphics card
/// or waits a moment. `xtask` makes it wait for far longer than this takes.
pub fn early() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::new()?;
    ensure!(splashes()?.len() == 1, "there is not one splash");
    run("systemd-notify", &["--ready"])?;
    graphical::ready()?;
    let monitor = Monitor::start_after(GREETER)?;
    let start = Instant::now();
    wait_for("the splash ends", || Ok(splashes()?.is_empty()))?;
    graphical::log_in(&seat)?;
    monitor.expect_no_gap(start)?;
    ensure!(!monitor.since(start)?.iter().any(|scene| scene.is_by(SPLASH)), "the splash came after all");
    println!("ok: a splash that has not shown anything never does");
    Ok(())
}

/// Lets systemd start Mrrp, with somebody who watches from before that.
fn watch_the_boot() -> Result<(Seat, Monitor, Instant)> {
    let seat = Seat::new()?;
    let monitor = Monitor::start_after(SPLASH)?;
    let start = Instant::now();
    run("systemd-notify", &["--ready"])?;
    Ok((seat, monitor, start))
}

/// The splash has ended because of Mrrp, and without a gap.
fn expect_the_end_of(monitor: &Monitor, start: Instant) -> Result<()> {
    wait_for("the splash ends", || Ok(splashes()?.is_empty()))?;
    monitor.expect_no_gap(start)?;
    let others = run("systemctl", &["show", "--property=ActiveState", "--value", "plymouth-quit.service"])?;
    ensure!(others.trim() == "inactive", "systemd has ended the splash: plymouth-quit.service is {others}");
    Ok(())
}

fn splashes() -> Result<Vec<u32>> {
    processes(&["/usr/bin/plymouthd", "--mode=boot", "--pid-file=/run/plymouth/pid", "--attach-to-session"])
}
