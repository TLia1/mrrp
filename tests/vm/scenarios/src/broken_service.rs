//! When Mrrp cannot start at all, systemd gives up after five attempts and
//! starts a text login on VT 1.

use std::fs;

use anyhow::{Result, ensure};

use crate::keyboard::Keyboard;
use crate::seat::{PASSWORD, USER, last_line, run as command, wait_for};

pub fn run() -> Result<()> {
    let keyboard = Keyboard::new()?;
    let dir = "/run/systemd/system/mrrp.service.d";
    fs::create_dir_all(dir)?;
    fs::write(format!("{dir}/zz-broken.conf"), "[Service]\nExecStart=\nExecStart=/usr/bin/false\n")?;
    command("systemctl", &["daemon-reload"])?;
    command("systemctl", &["start", "--no-block", "mrrp.service"])?;

    let took = wait_for("there is a text login", || Ok(last_line()?.ends_with("login:")))?;
    let restarts = command("systemctl", &["show", "--property=NRestarts", "--value", "mrrp.service"])?;
    ensure!(restarts.trim() == "5", "systemd restarted it {} times", restarts.trim());
    println!("ok: a text login after {} ms and five restarts", took.as_millis());

    keyboard.type_text(&format!("{USER}\n"))?;
    wait_for("the password is asked for", || Ok(last_line()? == "Password:"))?;
    keyboard.type_text(&format!("{PASSWORD}\n"))?;
    wait_for("there is a shell", || Ok(last_line()?.contains("tester@mrrp-vm")))?;
    println!("ok: it lets the user in");
    Ok(())
}
