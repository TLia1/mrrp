//! Mrrp as the package installs it, with every file in its place, and what
//! `mrrp doctor` says from the installation to the first login.

use std::fs;
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::graphical::{count, log_in};
use crate::inside;
use crate::seat::{LOGIN_VT, Seat, Session, configure_desktop, processes, run as command, wait_for};

/// The files of `cargo xtask dist`, and where this puts them as root's own.
const PACKAGE: &str = "/share/package";
const INSTALLED: &str = "/run/package";

const PAM_FILE: &str = "/etc/pam.d/mrrp-greeter";

/// What `xtask` puts in the VM's `/etc` for the other scenarios.
const FOR_OTHERS: [&str; 5] = [
    "/etc/mrrp",
    "/etc/systemd/system/mrrp.service",
    "/etc/systemd/system/mrrp.service.d",
    "/etc/sysusers.d/mrrp.conf",
    "/etc/tmpfiles.d/mrrp.conf",
];

pub fn run() -> Result<()> {
    configure_desktop()?;
    install()?;

    let (text, works) = doctor()?;
    ensure!(works && text.ends_with("\n1 warning.\n"), "`mrrp doctor` after the installation:\n{text}");
    ensure!(text.contains("no login screen starts with the computer\n         sudo systemctl enable mrrp.service\n"));
    command("systemctl", &["enable", "mrrp.service"])?;
    expect_healthy()?;
    println!("ok: after `systemctl enable`, `mrrp doctor` finds nothing wrong");

    // As graphical.target does it.
    let seat = Seat::new()?;
    command("systemctl", &["start", "display-manager.service"])?;
    wait_for("the login screen is ready", || Ok(count("ready after ")? == 1))?;
    ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
    ensure!(processes(&["/usr/lib/mrrp/mrrp-greeter"])?.len() == 1, "it is not the installed one");
    let session: Session = log_in(&seat)?;
    session.expect(&[("Class", "user"), ("Type", "wayland")])?;
    inside::expect_ok()?;
    println!("ok: the installed login screen lets the user in");

    let (text, works) = doctor()?;
    ensure!(works && text.contains("ok       Mrrp runs, and answers\n"), "`mrrp doctor` in a session:\n{text}");
    command("mrrp", &["theme", "apply", "penumbra"])?;
    let themes = command("mrrp", &["theme", "list"])?;
    ensure!(themes.contains("* penumbra    /usr/share/mrrp/themes/penumbra\n"), "`mrrp theme list`:\n{themes}");
    println!("ok: the installed themes can be used");

    // What would keep people out is found before it does.
    let away = "/etc/pam.d.mrrp-greeter";
    fs::rename(PAM_FILE, away)?;
    let (text, works) = doctor()?;
    ensure!(!works && text.contains(&format!("error    {PAM_FILE} is missing\n")), "`mrrp doctor`:\n{text}");
    fs::rename(away, PAM_FILE)?;
    let restriction = "/etc/systemd/system/service.d";
    fs::create_dir(restriction)?;
    fs::write(format!("{restriction}/safe.conf"), "[Service]\nNoNewPrivileges=yes\n")?;
    command("systemctl", &["daemon-reload"])?;
    let (text, works) = doctor()?;
    ensure!(!works && text.contains("mrrp.service has NoNewPrivileges=yes"), "`mrrp doctor`:\n{text}");
    fs::remove_dir_all(restriction)?;
    command("systemctl", &["daemon-reload"])?;
    // Its files are never older than the process that was started from them.
    fs::set_permissions("/usr/lib/mrrp/mrrpd", fs::metadata("/usr/lib/mrrp/mrrpd")?.permissions())?;
    let (text, works) = doctor()?;
    ensure!(works && text.contains("older than the one that is installed"), "`mrrp doctor`:\n{text}");
    command("systemctl", &["restart", "mrrp.service"])?;
    expect_healthy()?;
    println!("ok: `mrrp doctor` finds a missing PAM file, a restricted service and an update");

    ensure!(command("loginctl", &["show-session", session.id(), "--property=State"])?.trim() == "State=active");
    println!("ok: the session went on through all of it");
    Ok(())
}

/// Does what a package manager does. The host's `/usr` cannot be written to,
/// so the files are in one of their own on top of it.
fn install() -> Result<()> {
    for path in FOR_OTHERS {
        command("rm", &["--recursive", path])?;
    }
    command("cp", &["--recursive", PACKAGE, INSTALLED])?;
    for folder in ["upper", "work"] {
        fs::create_dir(format!("/run/{folder}"))?;
    }
    let options = format!("lowerdir={INSTALLED}/usr:/usr,upperdir=/run/upper,workdir=/run/work");
    command("mount", &["-t", "overlay", "-o", &options, "overlay", "/usr"])?;
    // systemd's hooks do the same after each installation.
    command("systemctl", &["daemon-reload"])?;
    command("systemd-sysusers", &[])?;
    command("systemd-tmpfiles", &["--create", "mrrp.conf"])?;
    Ok(())
}

/// What `mrrp doctor` prints, and whether it finds no error.
fn doctor() -> Result<(String, bool)> {
    let output = Command::new("/usr/bin/mrrp").arg("doctor").output().context("running mrrp doctor")?;
    Ok((String::from_utf8(output.stdout)?, output.status.success()))
}

fn expect_healthy() -> Result<()> {
    let (text, works) = doctor()?;
    ensure!(works && text.ends_with("\nNo problems.\n"), "`mrrp doctor`:\n{text}");
    Ok(())
}
