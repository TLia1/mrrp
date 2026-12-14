//! An autologin opens the keyring with the passphrase of the encrypted disk,
//! if that is the user's password too. The VM has no such disk, so this
//! leaves the passphrase in the kernel where systemd-cryptsetup does.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

use crate::inside;
use crate::keyboard::{M, SUPER};
use crate::seat::{
    PASSWORD, Seat, USER, configure, configure_desktop, greeters, no_user_session, run as command, wait_for,
};

/// What systemd-cryptsetup calls it, and pam_systemd_loadkey looks for.
const KEY: &str = "cryptsetup";

pub fn run() -> Result<()> {
    configure_desktop()?;
    let seat = Seat::start()?;
    // The first login with the password makes the keyring.
    let session = seat.log_in()?;
    session.expect(&[("Service", "mrrp")])?;
    inside::expect_ok()?;
    ensure!(is_open()?, "the password does not open the keyring");
    println!("ok: the password opens the keyring");

    let autologin = || -> Result<()> {
        wait_for("the session counts as working", || Ok(greeters()?.is_empty()))?;
        seat.keyboard.press(&[SUPER, M])?;
        wait_for("the session is over", no_user_session)?;
        command("systemctl", &["stop", "mrrp.service"])?;
        // As after a boot: the daemon of the keyring outlives the session.
        command("systemctl", &["stop", "user-1000.slice"])?;
        fs::remove_file("/run/mrrp/started")?;
        configure(&format!("[autologin]\nuser = \"{USER}\"\n"))?;
        command("systemctl", &["start", "mrrp.service"])?;
        let session = seat.desktop()?;
        session.expect(&[("Service", "mrrp-autologin")])
    };
    autologin()?;
    ensure!(!is_open()?, "the keyring is open, and nobody has said the password");
    println!("ok: without a passphrase, an autologin leaves it locked");

    leave_passphrase(PASSWORD)?;
    autologin()?;
    ensure!(is_open()?, "the passphrase does not open the keyring");
    println!("ok: the passphrase of the disk opens it");

    leave_passphrase("another one")?;
    autologin()?;
    ensure!(!is_open()?, "any passphrase opens the keyring");
    println!("ok: another passphrase does not, and the user is logged in all the same");
    Ok(())
}

/// As systemd-cryptsetup does: a list of strings that each end with a zero.
fn leave_passphrase(passphrase: &str) -> Result<()> {
    let mut keyctl =
        Command::new("keyctl").args(["padd", "user", KEY, "@u"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn()?;
    keyctl.stdin.take().context("it has an input")?.write_all(format!("{passphrase}\0").as_bytes())?;
    ensure!(keyctl.wait()?.success(), "keyctl failed");
    Ok(())
}

/// Whether programs of the user get their secrets without another password.
fn is_open() -> Result<bool> {
    let runtime = "XDG_RUNTIME_DIR=/run/user/1000";
    let bus = "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus";
    let property = [
        "busctl",
        "--user",
        "get-property",
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets/collection/login",
        "org.freedesktop.Secret.Collection",
        "Locked",
    ];
    let answer = command("runuser", &[&["-u", USER, "--", "env", runtime, bus][..], &property].concat())?;
    Ok(answer.trim() == "b false")
}
