//! Variables from `/etc/profile`, `~/.profile` and the files of the user's
//! shell reach the desktop, whatever that shell is. And if one of those files
//! is broken, its owner still gets in.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::keyboard::{CTRL, E};
use crate::seat::{
    LOGIN_VT, PASSWORD, Seat, USER, asks_for_name, configure, console_text, install_sessions, run as command, wait_for,
    write_script,
};

/// A shell, the file that only it reads, and how that sets a variable.
struct Shell {
    name: &'static str,
    file: &'static str,
    text: &'static str,
}

const SHELLS: [Shell; 4] = [
    // With a file of its own it does not read ~/.profile, so that does it.
    Shell { name: "bash", file: ".bash_profile", text: "export FROM_SHELL=bash\n. ~/.profile\n" },
    Shell { name: "zsh", file: ".zprofile", text: "export FROM_SHELL=zsh\n" },
    Shell { name: "fish", file: ".config/fish/config.fish", text: "set -gx FROM_SHELL fish\n" },
    Shell { name: "tcsh", file: ".login", text: "setenv FROM_SHELL tcsh\n" },
];

/// Every argument on a line of its own, then the variables.
const PROBE: &str =
    "#!/bin/bash\nprintf '%s\\n' \"$@\" > ~/arguments\nenv > ~/environment.part\nmv ~/environment.part ~/environment\n";

const SESSION: &str =
    "[Desktop Entry]\nName=Probe\nExec=/run/probe --name=\"two words\" %U last\nDesktopNames=probe;tests;\n";

pub fn run() -> Result<()> {
    write_script("/run/probe", PROBE)?;
    install_sessions(&[("probe", SESSION)])?;
    configure("[sessions]\ndefault = \"probe\"\n")?;
    let profile = fs::read_to_string("/etc/profile")?;
    fs::write("/etc/profile", profile + "export FROM_ETC_PROFILE=\"a b\"\n")?;

    let mut missing = Vec::new();
    let mut users = Vec::new();
    for shell in &SHELLS {
        if Path::new("/usr/bin").join(shell.name).exists() {
            add_user(&format!("{}-user", shell.name), shell, shell.text)?;
            users.push(shell.name);
        } else {
            missing.push(shell.name);
        }
    }
    let broken = SHELLS.iter().find(|shell| shell.name == "fish").filter(|_| users.contains(&"fish"));
    if let Some(fish) = broken {
        add_user("broken", fish, "exec sh -c 'exit 7'\n")?;
    }

    let seat = Seat::start()?;
    for name in users {
        let user = format!("{name}-user");
        log_in(&seat, &user)?;
        let has = |variable: &str| expect_variable(&user, variable);
        has("FROM_ETC_PROFILE=a b")?;
        has("FROM_PROFILE=home")?;
        has(&format!("FROM_SHELL={name}"))?;
        has(&format!("SHELL=/usr/bin/{name}"))?;
        has("XDG_CURRENT_DESKTOP=probe:tests")?;
        has("XDG_SESSION_DESKTOP=probe")?;
        has("DESKTOP_SESSION=probe")?;
        let arguments = fs::read_to_string(home(&user).join("arguments"))?;
        ensure!(arguments == "--name=two words\nlast\n", "the session was started with {arguments:?}");
        println!("ok: {name} brings the variables of every file to the desktop");
    }

    if broken.is_some() {
        seat.keyboard.type_text(&format!("broken\n{PASSWORD}\n"))?;
        wait_for("the login screen says what happened", || {
            Ok(console_text()?.contains("exit status 7") && asks_for_name()?)
        })?;
        seat.keyboard.press(&[CTRL, E])?;
        log_in(&seat, "broken")?;
        let environment = fs::read_to_string(home("broken").join("environment"))?;
        ensure!(!environment.contains("FROM_"), "the clean environment is none:\n{environment}");
        println!("ok: a shell that fails does not keep anyone out");
    }

    configure("[sessions]\ndefault = \"probe\"\nenvironment = \"profile\"\n")?;
    command("systemctl", &["reload", "mrrp.service"])?;
    wait_for("the configuration is read", || {
        let journal = command("journalctl", &["--boot", "--output=cat", "--unit=mrrp.service"])?;
        Ok(journal.contains("reading the configuration again"))
    })?;
    log_in(&seat, USER)?;
    expect_variable(USER, "FROM_ETC_PROFILE=a b")?;
    println!("ok: /etc/profile alone is enough with environment = \"profile\"");

    if !missing.is_empty() {
        println!("SKIPPED, because this computer does not have them: {}", missing.join(", "));
    }
    Ok(())
}

/// Logs in and waits until the probe has run. It ends at once, which the
/// login screen takes for a failure.
fn log_in(seat: &Seat, user: &str) -> Result<()> {
    wait_for("the login screen asks for a name", asks_for_name)?;
    seat.keyboard.type_text(&format!("{user}\n{PASSWORD}\n"))?;
    let environment = home(user).join("environment");
    wait_for(&format!("the session of {user} has run"), || Ok(environment.exists()))?;
    wait_for("the login screen is back", || Ok(seat.active.get()? == LOGIN_VT && asks_for_name()?))?;
    Ok(())
}

fn expect_variable(user: &str, variable: &str) -> Result<()> {
    let environment = fs::read_to_string(home(user).join("environment")).context("the probe has not run")?;
    ensure!(environment.lines().any(|line| line == variable), "{user} does not have {variable} in\n{environment}");
    Ok(())
}

fn home(user: &str) -> std::path::PathBuf {
    Path::new("/home").join(user)
}

/// A user with the same password as the test user.
fn add_user(user: &str, shell: &Shell, text: &str) -> Result<()> {
    let shadow = fs::read_to_string("/etc/shadow")?;
    let hash = shadow.lines().find_map(|line| line.strip_prefix(USER)?.strip_prefix(':')?.split(':').next());
    let program = format!("/usr/bin/{}", shell.name);
    let hash = hash.context("the test user has no password")?;
    command("useradd", &["--create-home", "--shell", &program, "--password", hash, user])?;
    for (file, text) in [(".profile", "export FROM_PROFILE=home\n"), (shell.file, text)] {
        let file = home(user).join(file);
        fs::create_dir_all(file.parent().context("a file in a home")?)?;
        fs::write(file, text)?;
    }
    command("chown", &["--recursive", &format!("{user}:"), &home(user).to_string_lossy()])?;
    Ok(())
}
