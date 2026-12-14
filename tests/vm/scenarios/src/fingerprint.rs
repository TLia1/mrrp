//! A fingerprint reader works at the same time as the password. The VM has
//! none, so a script stands in for it that waits for a file instead of a
//! finger. PAM and Mrrp see no difference.

use std::fs;
use std::path::Path;

use anyhow::{Result, ensure};

use crate::graphical::{greeter, is_gone, log_in, log_out, start};
use crate::seat::{
    configure, configure_desktop, failed_attempts, run as output_of, user_session, wait_for, wait_for_some, workers,
    write_script,
};

const SCRIPT: &str = "/run/reader";
const WAITS: &str = "/run/reader-waits";
const FINGER: &str = "/run/finger";

/// Ends when the worker is gone, as fprintd lets go of the reader then.
const READER: &str = "#!/bin/bash
echo Touch the reader
echo $$ > /run/reader-waits
while kill -0 $PPID 2> /dev/null; do
    if finger=$(cat /run/finger 2> /dev/null); then
        rm /run/finger /run/reader-waits
        [ \"$finger\" = right ]
        exit
    fi
    sleep 0.05
done
";

/// `pam_exec.so` has no other answer than that something is broken, so
/// another module says that the finger is the wrong one.
const RULES: &str = "#%PAM-1.0
auth      [success=1 default=ignore] pam_exec.so quiet stdout /run/reader
auth      requisite  pam_deny.so
auth      required   pam_permit.so
account   include    system-login
password  required   pam_deny.so
session   include    system-login
";

pub fn run() -> Result<()> {
    configure_desktop()?;
    write_script(SCRIPT, READER)?;
    fs::write("/etc/pam.d/mrrp-fingerprint", RULES)?;
    configure("[users]\nbeside_password = [\"fingerprint\"]\n")?;
    let seat = start()?;
    let first = greeter()?;
    wait_for("the reader waits", reader_waits)?;
    println!("ok: the reader waits beside the password");

    fs::write(FINGER, "wrong")?;
    wait_for("the finger is refused", || Ok(count("fingerprint is refused")? == 1))?;
    wait_for("the reader waits again", reader_waits)?;
    ensure!(user_session()?.is_none(), "any finger will do");
    ensure!(greeter()? == first, "the login screen was replaced");
    println!("ok: the wrong finger is refused, and the reader waits for another one");

    fs::write(FINGER, "right")?;
    wait_for_some("the finger logs the user in", user_session)?;
    wait_for("nobody waits for the password any more", || Ok(workers()?.len() <= 2))?;
    ensure!(failed_attempts()? == 0, "pam_faillock has {} records", failed_attempts()?);
    println!("ok: the right finger logs the user in, and the password was never typed");
    wait_for("the login screen is gone", is_gone)?;
    log_out(&seat)?;

    wait_for("the reader waits", reader_waits)?;
    let reader = fs::read_to_string(WAITS)?;
    log_in(&seat)?;
    wait_for("the reader is left alone", || Ok(!Path::new("/proc").join(reader.trim()).exists()))?;
    println!("ok: the password still works, and ends the wait for a finger");
    wait_for("the login screen is gone", is_gone)?;
    log_out(&seat)?;

    // A computer whose PAM has no such rules.
    fs::remove_file("/etc/pam.d/mrrp-fingerprint")?;
    output_of("systemctl", &["restart", "mrrp.service"])?;
    wait_for("that is in the journal", || Ok(count("/etc/pam.d/mrrp-fingerprint is missing")? > 0))?;
    log_in(&seat)?;
    ensure!(count("/etc/pam.d/mrrp-fingerprint is missing")? <= 2, "it is tried again and again");
    println!("ok: without rules for it, the password works as ever");
    Ok(())
}

fn reader_waits() -> Result<bool> {
    let Ok(process) = fs::read_to_string(WAITS) else { return Ok(false) };
    Ok(!process.trim().is_empty() && Path::new("/proc").join(process.trim()).exists())
}

/// How often the daemon has written this.
fn count(text: &str) -> Result<usize> {
    let journal = output_of("journalctl", &["--boot", "--output=cat", "--identifier=mrrpd"])?;
    Ok(journal.matches(text).count())
}
