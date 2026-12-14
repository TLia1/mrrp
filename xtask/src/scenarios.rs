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
    "package",
    "login",
    "shells",
    "choose-session",
    "x11-session",
    "wrong-password",
    "fingerprint",
    "abandon",
    "exit-at-once",
    "logout",
    "switch-user",
    "log-in-again",
    "dbus",
    "autologin",
    "keyring",
    "distributions",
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
    "themes",
    "broken-theme",
    "frozen-theme",
    "no-fonts",
    "language",
    "power",
    "greeter-command",
    "crash-late",
    "no-picture",
    "plymouth",
    "plymouth-autologin",
    "plymouth-failure",
    "plymouth-text",
    "plymouth-hanging",
    "plymouth-early",
    "daemon-kill",
    "daemon-restart",
    "daemon-stop-start",
    "worker-kill",
    "stall",
    "hundred-logins",
];

/// Those that measure: `cargo xtask memory`.
const MEMORY: &[&str] = &["memory", "memory-growth"];

/// What a scenario needs, if it is not like most.
struct Needs {
    /// How long it may take, once it runs.
    limit: Duration,
    /// The computer starts with a boot splash, and Mrrp starts with the
    /// computer, as soon as the scenario says that it is ready to watch.
    from_boot: bool,
}

impl Needs {
    fn of(name: &str) -> Self {
        let minutes = match name {
            "memory-growth" => 15,
            "stall" | "hundred-logins" => 10,
            "hanging-greeter" | "frozen-theme" => 2,
            _ => 1,
        };
        Self { limit: Duration::from_secs(minutes * 60), from_boot: name.starts_with("plymouth") }
    }

    /// The addition to the scenario's unit.
    fn unit(&self) -> String {
        let mut unit = format!("[Service]\nRuntimeMaxSec={}\n", self.limit.as_secs());
        if self.from_boot {
            unit.push_str("Type=notify\nNotifyAccess=all\n[Unit]\nBefore=mrrp.service\n");
        }
        unit
    }
}

/// For `plymouth-early`: a splash that has nothing to show for a minute.
const LATE_SPLASH: (&str, &str) = ("plymouth/plymouthd.conf", "[Daemon]\nShowDelay=60\n");

/// For the boot, and for what comes after the scenario.
const REST: Duration = Duration::from_secs(30);

pub fn run(wanted: &[String]) -> Result<()> {
    if wanted.is_empty() {
        return run_each(ALL);
    }
    run_each(&wanted.iter().map(String::as_str).collect::<Vec<_>>())
}

pub fn run_memory() -> Result<()> {
    run_each(MEMORY)
}

fn run_each(wanted: &[&str]) -> Result<()> {
    let mut failed = Vec::new();
    for &name in wanted {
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
    let needs = Needs::of(name);
    let mut units = vec![format!("mrrp-scenario@{name}.service")];
    let mut arguments = Vec::new();
    if needs.from_boot {
        units.push("mrrp.service".to_owned());
        arguments.extend(["quiet".to_owned(), "splash".to_owned()]);
    }
    let mut etc = vec![(format!("systemd/system/mrrp-scenario@{name}.service.d/needs.conf"), needs.unit())];
    if name == "plymouth-early" {
        etc.push((LATE_SPLASH.0.to_owned(), LATE_SPLASH.1.to_owned()));
    }
    let mut vm = Vm { screen: Screen::Hidden, terminal: false, gpu: false, units, arguments, etc }.prepare(dir)?;
    eprintln!("xtask: booting the VM for {name}");
    let start = Instant::now();
    let mut qemu = vm.qemu.stdin(Stdio::null()).spawn().context("starting qemu-system-x86_64")?;
    let limit = needs.limit + REST;
    let status = wait(&mut qemu, limit)?;
    let took = start.elapsed();

    let out = dir.join("out");
    let log = fs::read_to_string(out.join("scenario.log")).unwrap_or_default();
    for line in log.lines() {
        eprintln!("  {line}");
    }
    match status {
        None => bail!("not done after {} s; {}", limit.as_secs(), tail(&dir.join("serial.log"), 20)),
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
