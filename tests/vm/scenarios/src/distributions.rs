//! The PAM files for other distributions. The VM is Arch, so this brings what
//! stands in for the shared files that they include (`tests/vm/pam.d-*`). It
//! shows that libpam takes the rules and that they let the right people in,
//! and not more: each distribution has its own modules.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::graphical::{count, is_gone, log_in, log_out, start};
use crate::seat::{
    Session, USER, configure, configure_desktop, no_user_session, run as command, user_session, wait_for,
};

/// Arch is built without SELinux. Fedora's files insist on this one.
const SELINUX: &str = "pam_selinux.so";

/// Debian's files name the first one, and pam_namespace in Fedora's does
/// nothing without the second. Both distributions have them.
const SETTINGS: [(&str, &str); 2] =
    [("/etc/default/locale", "LANG=C.UTF-8\n"), ("/etc/security/namespace.conf", "# Nothing is private.\n")];

/// What logind and Mrrp make of a session whose rules are in order.
const IN_ORDER: [(&str, &str); 4] = [("Class", "user"), ("Type", "wayland"), ("Seat", "seat0"), ("Active", "yes")];

macro_rules! rules_for {
    ($distribution:literal: $($shared:literal)*) => {
        (
            $distribution,
            vec![
                ("mrrp", include_str!(concat!("../../../../packaging/pam.d-", $distribution, "/mrrp"))),
                ("mrrp-greeter", include_str!(concat!("../../../../packaging/pam.d-", $distribution, "/mrrp-greeter"))),
                ("mrrp-autologin", include_str!(concat!("../../../../packaging/pam.d-", $distribution, "/mrrp-autologin"))),
                $(($shared, include_str!(concat!("../../pam.d-", $distribution, "/", $shared))),)*
            ],
        )
    };
}

pub fn run() -> Result<()> {
    configure_desktop()?;
    for (file, text) in SETTINGS {
        fs::create_dir_all(Path::new(file).parent().context("it is in a folder")?)?;
        fs::write(file, text)?;
    }
    let distributions = [
        rules_for!("debian": "common-auth" "common-account" "common-password" "common-session"),
        rules_for!("fedora": "password-auth" "postlogin"),
        rules_for!("opensuse": "common-auth" "common-account" "common-password" "common-session"),
    ];
    let mut seat = None;
    for (name, rules) in distributions {
        for (file, text) in rules {
            // Systemd's own rules need these here, and nothing else may.
            ensure!(!text.contains("system-"), "{name}: {file} goes by the rules of Arch");
            let lines = text.lines().filter(|line| !line.contains(SELINUX)).map(spell_out);
            fs::write(format!("/etc/pam.d/{file}"), lines.collect::<String>())?;
        }
        configure("")?;
        let seat = match &seat {
            None => &*seat.insert(start()?),
            Some(seat) => {
                start_again()?;
                seat
            }
        };
        std::thread::sleep(crate::graphical::REACTION);
        let refused = journal("authentication failure")?;
        seat.keyboard.type_text("wrong\n")?;
        wait_for("the password is refused", || Ok(journal("authentication failure")? > refused))?;
        ensure!(user_session()?.is_none(), "{name}: any password will do");
        expect(&log_in(seat)?, "mrrp")?;
        wait_for("the login screen is gone", is_gone)?;
        log_out(seat)?;

        command("systemctl", &["stop", "mrrp.service"])?;
        // The autologin of this boot has been already, says this file.
        fs::remove_file("/run/mrrp/started")?;
        configure(&format!("[autologin]\nuser = \"{USER}\"\n"))?;
        command("systemctl", &["start", "mrrp.service"])?;
        expect(&seat.desktop()?, "mrrp-autologin")?;
        let ready = count("ready after ")?;
        wait_for("the login screen is gone", is_gone)?;
        log_out(seat)?;
        wait_for("the next login screen", || Ok(count("ready after ")? > ready))?;
        println!("ok: {name}: the right password, not a wrong one, and an autologin");
    }
    ensure!(no_user_session()?);
    // What libpam says about a rule that it does not understand, or a module
    // that it does not find.
    for complaint in ["PAM unable to", "PAM adding faulty module", "PAM bad", "PAM pam_start"] {
        ensure!(journal(complaint)? == 0, "the journal has {complaint:?}");
    }
    println!("ok: PAM has no complaints about any of the files");
    Ok(())
}

/// Only Debian's libpam knows `@include`, which takes over a whole file.
/// Those with the rules of everybody have one kind each, and its name.
fn spell_out(line: &str) -> String {
    match line.strip_prefix("@include common-") {
        Some(kind) => format!("{kind} include common-{kind}\n"),
        None => format!("{line}\n"),
    }
}

fn start_again() -> Result<()> {
    let ready = count("ready after ")?;
    command("systemctl", &["restart", "mrrp.service"])?;
    wait_for("another login screen", || Ok(count("ready after ")? > ready))?;
    Ok(())
}

fn expect(session: &Session, service: &str) -> Result<()> {
    session.expect(&[("Service", service)])?;
    session.expect(&IN_ORDER)
}

/// How often the journal has this from the daemon and its workers, for which
/// PAM and its modules speak too.
fn journal(text: &str) -> Result<usize> {
    Ok(command("journalctl", &["--boot", "--output=cat", "--identifier=mrrpd"])?.matches(text).count())
}
