//! What a person at the VM would see and do, and what the system says about it.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use mrrp_sys::vt::ActiveVt;

use crate::inside;
use crate::keyboard::Keyboard;

pub const USER: &str = "tester";
pub const PASSWORD: &str = "mrrp";

/// The login screen's VT.
pub const LOGIN_VT: u32 = 1;

/// Far longer than anything here takes.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// Mrrp running as a service, and a keyboard.
pub struct Seat {
    pub keyboard: Keyboard,
    pub active: ActiveVt,
}

impl Seat {
    /// Starts Mrrp as systemd would at boot, and waits for the login screen.
    pub fn start() -> Result<Self> {
        let seat = Self::without_mrrp()?;
        run("systemctl", &["start", "mrrp.service"])?;
        wait_for("the login screen asks for a name", asks_for_name)?;
        ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
        Ok(seat)
    }

    /// Mrrp shows its text greeter when it starts: what that says can be read
    /// from the console.
    pub fn without_mrrp() -> Result<Self> {
        run("systemctl", &["set-environment", "MRRP_OPTIONS=--text"])?;
        Self::new()
    }

    /// Mrrp shows what it always does.
    pub fn new() -> Result<Self> {
        Ok(Self { keyboard: Keyboard::new()?, active: ActiveVt::open()? })
    }

    /// Types name and password as fast as the keyboard can, and waits until
    /// the desktop has started and [`inside`] has run in it.
    pub fn log_in(&self) -> Result<Session> {
        ensure!(asks_for_name()?, "the login screen does not ask for a name:\n{}", console_text()?);
        self.keyboard.type_text(&format!("{USER}\n{PASSWORD}\n"))?;
        self.desktop()
    }

    /// Waits until the desktop has started and [`inside`] has run in it.
    pub fn desktop(&self) -> Result<Session> {
        let session = wait_for_some("the user is logged in", user_session)?;
        wait_for("the desktop has started", || Ok(Path::new(inside::REPORT).exists()))?;
        Ok(session)
    }

    pub fn wait_for_front(&self, vt: u32) -> Result<()> {
        ensure!(self.active.wait_for(vt, Instant::now() + PATIENCE)?, "VT {vt} did not come to the front");
        Ok(())
    }
}

/// Makes Mango start [`inside`]. Super+M leaves it, as always in the VM.
pub fn configure_desktop() -> Result<()> {
    let mut config = OpenOptions::new().append(true).open("/etc/mango/config.conf")?;
    writeln!(config, "exec_once=/share/bin/mrrp-scenarios {}", inside::NAME)?;
    Ok(())
}

/// Writes `/etc/mrrp/mrrp.toml`.
pub fn configure(text: &str) -> Result<()> {
    fs::create_dir_all("/etc/mrrp")?;
    fs::write("/etc/mrrp/mrrp.toml", text)?;
    Ok(())
}

/// Installs sessions as a package would, from their ids and what their files
/// contain. `/usr` is the host's and cannot be written to, so they
/// are in a file system of their own.
pub fn install_sessions(files: &[(&str, &str)]) -> Result<()> {
    run("mount", &["-t", "tmpfs", "-o", "mode=0755", "tmpfs", "/usr/local/share"])?;
    let [wayland, x11] = ["wayland-sessions", "xsessions"].map(|name| Path::new("/usr/local/share").join(name));
    fs::create_dir(&wayland)?;
    fs::create_dir(&x11)?;
    for (id, text) in files {
        let path = id.strip_prefix("x11:").map_or_else(|| wayland.join(id), |name| x11.join(name));
        fs::write(path.with_added_extension("desktop"), text)?;
    }
    Ok(())
}

/// Writes a program for a session to start.
pub fn write_script(path: &str, script: &str) -> Result<()> {
    fs::write(path, script)?;
    run("chmod", &["755", path])?;
    Ok(())
}

/// Puts another program in the place of Mango, for as long as the result lives.
pub struct FakeDesktop;

const DESKTOP: &str = "/usr/bin/mango";

impl FakeDesktop {
    pub fn new(script: &str) -> Result<Self> {
        let path = "/run/fake-mango";
        write_script(path, script)?;
        run("mount", &["--bind", path, DESKTOP])?;
        Ok(Self)
    }
}

/// The real Mango, for a script that stands in for it. Its process has the
/// same name.
pub const REAL_DESKTOP: &str = "/run/real/mango";

/// Puts it there. To be called while nothing stands in for it.
pub fn keep_real_desktop() -> Result<()> {
    fs::create_dir_all("/run/real")?;
    fs::copy(DESKTOP, REAL_DESKTOP)?;
    Ok(())
}

impl Drop for FakeDesktop {
    fn drop(&mut self) {
        if let Err(e) = run("umount", &[DESKTOP]) {
            eprintln!("{e:#}");
        }
    }
}

/// What logind knows about a session.
#[derive(Debug, Clone)]
pub struct Session(BTreeMap<String, String>);

impl Session {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    pub fn id(&self) -> &str {
        self.get("Id")
    }

    pub fn vt(&self) -> Result<u32> {
        self.get("VTNr").parse().context("the session has no VT")
    }

    pub fn expect(&self, expected: &[(&str, &str)]) -> Result<()> {
        for (key, value) in expected {
            ensure!(self.get(key) == *value, "the session's {key} is {:?}, not {value:?}: {self:?}", self.get(key));
        }
        Ok(())
    }
}

/// Every session that logind has, also those that are closing.
pub fn sessions() -> Result<Vec<Session>> {
    let list = run("loginctl", &["list-sessions", "--no-legend"])?;
    let mut sessions = Vec::new();
    for id in list.lines().filter_map(|line| line.split_whitespace().next()) {
        // It may have ended since.
        if let Ok(properties) = run("loginctl", &["show-session", id]) {
            let pairs = properties.lines().filter_map(|line| line.split_once('='));
            sessions.push(Session(pairs.map(|(key, value)| (key.to_owned(), value.to_owned())).collect()));
        }
    }
    Ok(sessions)
}

/// The test user's session on the seat, once it is in front.
pub fn user_session() -> Result<Option<Session>> {
    Ok(sessions()?.into_iter().find(|session| {
        session.get("Name") == USER && session.get("Seat") == "seat0" && session.get("Active") == "yes"
    }))
}

/// Whether the user's sessions on the seat are over. logind goes on listing
/// one as closing while anything in it still runs, and the GNOME keyring's
/// daemon, which its PAM module starts, does not end with the session.
pub fn no_user_session() -> Result<bool> {
    let of_user = |session: &Session| session.get("Name") == USER && session.get("Seat") == "seat0";
    Ok(sessions()?.iter().filter(|session| of_user(session)).all(|session| session.get("State") == "closing"))
}

/// The processes whose command line is exactly this.
pub fn processes(command_line: &[&str]) -> Result<Vec<u32>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(id) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
        // It may have ended since.
        let Ok(text) = fs::read(entry.path().join("cmdline")) else { continue };
        if text.split(|&b| b == 0).filter(|arg| !arg.is_empty()).eq(command_line.iter().map(|arg| arg.as_bytes())) {
            found.push(id);
        }
    }
    Ok(found)
}

pub fn greeters() -> Result<Vec<u32>> {
    processes(&["mrrpd", "text-greeter"])
}

/// Whether there is a text greeter that waits for a name, and not only what
/// one has left on its VT.
pub fn has_login_screen() -> Result<bool> {
    Ok(greeters()?.len() == 1 && asks_for_name()?)
}

pub fn workers() -> Result<Vec<u32>> {
    processes(&["mrrpd", "worker"])
}

pub fn parent(process: u32) -> Result<u32> {
    let status = fs::read_to_string(format!("/proc/{process}/status"))?;
    let parent = status.lines().find_map(|line| line.strip_prefix("PPid:"));
    parent.and_then(|parent| parent.trim().parse().ok()).context("a process without a parent")
}

/// The process that a service runs as.
pub fn main_process(unit: &str) -> Result<u32> {
    let number = run("systemctl", &["show", "--property=MainPID", "--value", unit])?;
    let number = number.trim().parse().ok().filter(|number| *number != 0);
    number.with_context(|| format!("{unit} does not run"))
}

/// How many wrong passwords `pam_faillock` has on record for the test user.
pub fn failed_attempts() -> Result<usize> {
    let table = run("faillock", &["--user", USER])?;
    Ok(table.lines().filter(|line| line.trim_end().ends_with(" V")).count())
}

/// The text on the login screen's VT, also while another is in front.
pub fn console_text() -> Result<String> {
    let cells = fs::read(format!("/dev/vcsa{LOGIN_VT}")).context("reading the console")?;
    let [_rows, columns, _x, _y, cells @ ..] = &cells[..] else { bail!("the console has no size") };
    // A character and its colour, row by row without line ends.
    let text: Vec<u8> = cells.as_chunks::<2>().0.iter().map(|cell| cell[0]).collect();
    let lines: Vec<String> = text
        .chunks(usize::from(*columns).max(1))
        .map(|line| String::from_utf8_lossy(line).trim_end().to_owned())
        .collect();
    Ok(lines.join("\n").trim_end().to_owned())
}

/// The last line with something on it: usually the prompt.
pub fn last_line() -> Result<String> {
    Ok(console_text()?.lines().last().unwrap_or_default().to_owned())
}

/// Whether the login screen waits for a name, with nothing typed yet. It may
/// have one in brackets to offer.
pub fn asks_for_name() -> Result<bool> {
    let line = last_line()?;
    Ok(line == "Name:" || (line.starts_with("Name [") && line.ends_with("]:")))
}

/// Restarts Mrrp and waits for its new login screen. What the old one has
/// written stays on the console until then.
pub fn restart_mrrp() -> Result<()> {
    let before = greeters()?;
    run("systemctl", &["restart", "mrrp.service"])?;
    wait_for("there is a new login screen", || Ok(greeters()? != before && has_login_screen()?))?;
    Ok(())
}

/// Runs a program and returns what it printed.
pub fn run(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program).args(args).output().with_context(|| format!("running {program}"))?;
    ensure!(
        output.status.success(),
        "{program} {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Waits until something is the case, and returns how long that took.
pub fn wait_for(what: &str, condition: impl Fn() -> Result<bool>) -> Result<Duration> {
    wait_longer(PATIENCE, what, condition)
}

/// The same, for what takes its time.
pub fn wait_longer(limit: Duration, what: &str, condition: impl Fn() -> Result<bool>) -> Result<Duration> {
    let start = Instant::now();
    wait_until(limit, what, || Ok(condition()?.then(|| start.elapsed())))
}

/// Waits until there is something.
pub fn wait_for_some<T>(what: &str, look: impl Fn() -> Result<Option<T>>) -> Result<T> {
    wait_until(PATIENCE, what, look)
}

fn wait_until<T>(limit: Duration, what: &str, look: impl Fn() -> Result<Option<T>>) -> Result<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(found) = look()? {
            return Ok(found);
        }
        if Instant::now() >= deadline {
            bail!("waited {} s in vain: {what}. VT {LOGIN_VT} shows:\n{}", limit.as_secs(), console_text()?);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
