//! `cargo xtask test`: boots the VM once per scenario, runs it as a service
//! and collects what it wrote.

use std::fs;
use std::path::Path;
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::target_dir;
use crate::vm::{Screen, Vm, tail};

/// What `tests/vm/scenarios` knows how to run.
pub const ALL: &[&str] = &[
    "lost-switch",
    "login",
    "shells",
    "choose-session",
    "wrong-password",
    "abandon",
    "exit-at-once",
    "logout",
    "log-in-again",
    "autologin",
    "broken-config",
    "root",
    "broken-service",
    "graphical-login",
    "accent",
    "vt-switches",
    "hotplug",
    "suspend",
    "hanging-greeter",
    "crashing-greeter",
];

/// For a whole run, with the boot. The scenario's service has its own, shorter limit.
const LIMIT: Duration = Duration::from_secs(90);

pub fn run(wanted: &[String]) -> Result<()> {
    let wanted: Vec<&str> = if wanted.is_empty() { ALL.to_vec() } else { wanted.iter().map(String::as_str).collect() };
    let mut failed = Vec::new();
    for &name in &wanted {
        let dir = target_dir().join("vm/test").join(name);
        match run_one(name, &dir) {
            Ok(took) => eprintln!("xtask: {name} passed, {:.1} s with the boot", took.as_secs_f32()),
            Err(e) => {
                eprintln!("xtask: {name} FAILED: {e:#}\nxtask: its files are in {}", dir.display());
                failed.push(name);
            }
        }
    }
    if !failed.is_empty() {
        bail!("{} of {} scenarios failed: {}", failed.len(), wanted.len(), failed.join(", "));
    }
    Ok(())
}

fn run_one(name: &str, dir: &Path) -> Result<Duration> {
    let units = vec![format!("mrrp-scenario@{name}.service")];
    let mut vm = Vm { screen: Screen::Hidden, terminal: false, gpu: false, units }.prepare(dir)?;
    eprintln!("xtask: booting the VM for {name}");
    let start = Instant::now();
    let mut qemu = vm.qemu.stdin(Stdio::null()).spawn().context("starting qemu-system-x86_64")?;
    let status = wait(&mut qemu, LIMIT)?;
    let took = start.elapsed();

    let out = dir.join("out");
    let log = fs::read_to_string(out.join("scenario.log")).unwrap_or_default();
    for line in log.lines() {
        eprintln!("  {line}");
    }
    match status {
        None => bail!("not done after {} s; {}", LIMIT.as_secs(), tail(&dir.join("serial.log"), 20)),
        Some(status) if !status.success() => bail!("QEMU failed ({status})"),
        Some(_) => {}
    }
    // systemd's $SERVICE_RESULT.
    match fs::read_to_string(out.join("result")).as_deref().map(str::trim) {
        Ok("success") => Ok(took),
        Ok(result) => bail!("the scenario ended with {result:?}"),
        Err(_) => bail!("the VM ended without a result; {}", tail(&dir.join("serial.log"), 20)),
    }
}

/// Waits for QEMU to exit. Kills it after `limit` and returns `None`.
fn wait(qemu: &mut Child, limit: Duration) -> Result<Option<ExitStatus>> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(status) = qemu.try_wait()? {
            return Ok(Some(status));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    qemu.kill()?;
    qemu.wait()?;
    Ok(None)
}
