//! A desktop's "Switch user" finds Mrrp on D-Bus, and nobody can take the
//! screen away from somebody else there.

use std::fs;
use std::time::Duration;

use anyhow::{Result, ensure};

use crate::graphical::{is_gone, log_in, start};
use crate::seat::{LOGIN_VT, USER, configure_desktop, processes, run, wait_for, wait_longer};

const NAME: &str = "org.freedesktop.DisplayManager";
const SEAT: &str = "/org/freedesktop/DisplayManager/Seat0";
const INTERFACE: &str = "org.freedesktop.DisplayManager.Seat";
const PROGRAM: &str = "/share/bin/mrrp-dbus";

pub fn run_it() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    ensure!(processes(&[PROGRAM])?.is_empty(), "it runs although nobody has asked");
    let session = log_in(&seat)?;
    let vt = session.vt()?;
    let desktop = wait_for_desktop()?;
    let environment = fs::read(format!("/proc/{desktop}/environ"))?;
    let has_path = environment.split(|byte| *byte == 0).any(|it| it == format!("XDG_SEAT_PATH={SEAT}").as_bytes());
    ensure!(has_path, "the desktop does not know where to look");

    // Until then, the screen is the session's.
    wait_for("the session counts as working", is_gone)?;
    call(USER, "SwitchToGreeter")?;
    seat.wait_for_front(LOGIN_VT)?;
    println!("ok: the bus starts mrrp-dbus, and \"Switch user\" brings the login screen");

    run("/share/bin/mrrp", &["switch", session.id()])?;
    seat.wait_for_front(vt)?;
    for user in ["mrrp", "nobody", "root"] {
        let answer = call(user, "SwitchToGreeter");
        ensure!(answer.is_err(), "{user} gets the login screen: {answer:?}");
    }
    ensure!(call(USER, "Lock").is_err() && call(USER, "SwitchToUser ss bob mango").is_ok());
    seat.wait_for_front(LOGIN_VT)?;
    println!("ok: nobody but the user in front can do that");

    let [process] = processes(&[PROGRAM])?[..] else { anyhow::bail!("it does not run") };
    let status = fs::read_to_string(format!("/proc/{process}/status"))?;
    for line in ["Seccomp:\t2", "NoNewPrivs:\t1", "CapBnd:\t0000000000000000"] {
        ensure!(status.contains(line), "it is not locked in:\n{status}");
    }
    ensure!(!status.contains("Uid:\t0"), "it runs as root");
    wait_longer(Duration::from_secs(40), "it ends", || Ok(processes(&[PROGRAM])?.is_empty()))?;
    let failed = run("systemctl", &["show", "--property=Result", "--value", "mrrp-dbus.service"])?;
    ensure!(failed.trim() == "success", "it ended with {failed}");
    println!("ok: it is gone when nobody needs it any more");
    run("/share/bin/mrrp", &["switch", session.id()])?;
    seat.wait_for_front(vt)?;
    call(USER, "SwitchToGreeter")?;
    seat.wait_for_front(LOGIN_VT)?;
    println!("ok: and there again when somebody does");
    Ok(())
}

fn call(user: &str, method: &str) -> Result<String> {
    let arguments: Vec<&str> = method.split(' ').collect();
    let as_user = ["-u", user, "--", "busctl", "--system", "call", NAME, SEAT, INTERFACE];
    run("runuser", &[&as_user[..], &arguments].concat())
}

fn wait_for_desktop() -> Result<u32> {
    wait_for("the desktop runs", || Ok(!desktops()?.is_empty()))?;
    Ok(desktops()?[0])
}

fn desktops() -> Result<Vec<u32>> {
    let ids = run("pidof", &["mango"]).unwrap_or_default();
    Ok(ids.split_whitespace().filter_map(|id| id.parse().ok()).collect())
}
