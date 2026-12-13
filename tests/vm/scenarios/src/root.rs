//! Root cannot log in, also with the right password, unless the configuration
//! says so.

use std::fs;

use anyhow::{Context, Result, ensure};

use crate::seat::{
    PASSWORD, Seat, USER, asks_for_name, configure, console_text, install_sessions, last_line, restart_mrrp,
    run as command, wait_for, write_script,
};

const PROOF: &str = "/run/who";

pub fn run() -> Result<()> {
    write_script("/run/probe", &format!("#!/bin/bash\nid --user --name > {PROOF}.part\nmv {PROOF}.part {PROOF}\n"))?;
    install_sessions(&[("probe", "[Desktop Entry]\nName=Probe\nExec=/run/probe\n")])?;
    configure("[sessions]\ndefault = \"probe\"\n")?;
    let shadow = fs::read_to_string("/etc/shadow")?;
    let hash = shadow.lines().find_map(|line| line.strip_prefix(USER)?.strip_prefix(':')?.split(':').next());
    command("usermod", &["--password", hash.context("the test user has no password")?, "root"])?;

    let seat = Seat::start()?;
    seat.keyboard.type_text(&format!("root\n{PASSWORD}\n"))?;
    wait_for("root is refused", || Ok(console_text()?.contains("root cannot log in here")))?;
    wait_for("the password is asked for again", || Ok(last_line()? == "Password:"))?;
    ensure!(!fs::exists(PROOF)?, "the session ran all the same");
    println!("ok: root cannot log in");

    configure("[users]\nallow_root = true\n[sessions]\ndefault = \"probe\"\n")?;
    restart_mrrp()?;
    seat.keyboard.type_text(&format!("root\n{PASSWORD}\n"))?;
    wait_for("the session has run", || Ok(fs::exists(PROOF)?))?;
    ensure!(fs::read_to_string(PROOF)? == "root\n", "it ran as {}", fs::read_to_string(PROOF)?);
    wait_for("the login screen is back", asks_for_name)?;
    println!("ok: with allow_root = true, root can");
    Ok(())
}
