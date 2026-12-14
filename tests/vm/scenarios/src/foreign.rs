//! A login screen written for greetd, by way of `mrrp-greetd`, and here at
//! both ends: the scenario, and a greeter for it to start.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

use anyhow::{Context, Result, bail, ensure};

use crate::graphical::{REACTION, greeters, log_out};
use crate::keyboard::{ALT, CTRL, F1, F3};
use crate::seat::{
    LOGIN_VT, PASSWORD, Seat, USER, asks_for_name, configure, configure_desktop, console_text, failed_attempts,
    processes, run as command, wait_for, wait_longer,
};

/// The name of the greeter, as an argument of this program.
pub const GREETER: &str = "greetd-greeter";

const COMMAND: [&str; 2] = ["/share/bin/mrrp-scenarios", GREETER];

pub fn run() -> Result<()> {
    configure_desktop()?;
    configure(&format!("[greeter]\ncommand = {COMMAND:?}\n"))?;
    let seat = Seat::without_mrrp()?;
    command("systemctl", &["unset-environment", "MRRP_OPTIONS"])?;
    command("systemctl", &["start", "mrrp.service"])?;
    wait_for("the greeter asks for a name", asks_for_name)?;
    println!("ok: the program in greeter.command is the login screen");

    seat.keyboard.type_text(&format!("{USER}\nwrong\n"))?;
    wait_for("the password is refused", || Ok(failed_attempts()? == 1))?;
    wait_for("the greeter says so", || Ok(console_text()?.contains("auth_error") && asks_for_name()?))?;
    let [greeter] = processes(&COMMAND)?[..] else { bail!("there is not one greeter") };
    seat.keyboard.type_text(&format!("{USER}\n{PASSWORD}\n"))?;
    let session = seat.desktop()?;
    session.expect(&[("Desktop", "mango"), ("Type", "wayland"), ("Class", "user")])?;
    // The variable, and what it stands for.
    let [desktop] = processes(&["/usr/bin/mango"])?[..] else { bail!("there is not one desktop") };
    let variables = std::fs::read(format!("/proc/{desktop}/environ"))?;
    let has = |text: &[u8]| variables.split(|&b| b == 0).any(|variable| variable.starts_with(text));
    ensure!(has(b"GREETER_SAYS=a=b c"), "the session does not have the greeter's variable");
    ensure!(!has(b"MRRP_") && !has(b"GREETD_SOCK="), "the session knows too much");
    println!("ok: it starts the session that it has chosen");
    ensure!(processes(&COMMAND)? == [greeter], "the greeter has left before the session was there");
    wait_for("the greeter leaves", || Ok(!processes(&COMMAND)?.contains(&greeter)))?;
    println!("ok: it stays until the session can be seen");
    wait_for("there is another one", || Ok(processes(&COMMAND)?.len() == 1))?;
    log_out(&seat)?;

    wait_for("it asks for a name", asks_for_name)?;
    std::thread::sleep(REACTION);
    seat.keyboard.press(&[CTRL, ALT, F3])?;
    seat.wait_for_front(3)?;
    // The kernel is still drawing one console, and would forget the other.
    std::thread::sleep(REACTION);
    seat.keyboard.press(&[CTRL, ALT, F1])?;
    seat.wait_for_front(LOGIN_VT)?;
    println!("ok: the keys that switch VTs work");

    // What it has started is nobody's if it does not go with it.
    command("pkill", &["-KILL", "--full", "^/share/bin/mrrp-greetd"])?;
    wait_longer(REACTION * 20, "Mrrp's own login screen takes over", || Ok(!greeters()?.is_empty()))?;
    ensure!(processes(&COMMAND)?.is_empty(), "the greeter is still there");
    crate::graphical::ready()?;
    crate::graphical::log_in(&seat)?;
    println!("ok: when it fails, Mrrp's own takes over and lets the user in");
    Ok(())
}

/// As simple as a greeter can be. What it knows of greetd's protocol is
/// written down here by hand, and not from the crate that Mrrp uses.
pub fn greeter() -> Result<()> {
    let path = std::env::var_os("GREETD_SOCK").context("there is no GREETD_SOCK")?;
    let mut greetd = UnixStream::connect(path)?;
    loop {
        let name = ask("Name: ")?;
        let mut reply = say(&mut greetd, &format!(r#"{{"type":"create_session","username":"{name}"}}"#))?;
        while reply.contains("auth_message_type") {
            let secret = reply.contains(r#""auth_message_type":"secret""#);
            let answer = ask(if secret { "Secret: " } else { "Question: " })?;
            let request = format!(r#"{{"type":"post_auth_message_response","response":"{answer}"}}"#);
            reply = say(&mut greetd, &request)?;
        }
        if reply.contains(r#""type":"success""#) {
            let variables = r#"["XDG_SESSION_TYPE=wayland","XDG_SESSION_DESKTOP=mango","GREETER_SAYS=a=b c"]"#;
            let request = format!(r#"{{"type":"start_session","cmd":["/usr/bin/mango"],"env":{variables}}}"#);
            reply = say(&mut greetd, &request)?;
            if reply.contains(r#""type":"success""#) {
                return Ok(());
            }
        }
        println!("{reply}");
        say(&mut greetd, r#"{"type":"cancel_session"}"#)?;
    }
}

fn ask(question: &str) -> Result<String> {
    print!("{question}");
    io::stdout().flush()?;
    let mut line = String::new();
    ensure!(io::stdin().read_line(&mut line)? > 0, "there is nobody to ask");
    Ok(line.trim_end().to_owned())
}

fn say(greetd: &mut UnixStream, request: &str) -> Result<String> {
    greetd.write_all(&u32::try_from(request.len())?.to_ne_bytes())?;
    greetd.write_all(request.as_bytes())?;
    let mut length = [0; 4];
    greetd.read_exact(&mut length)?;
    let mut reply = vec![0; u32::from_ne_bytes(length) as usize];
    greetd.read_exact(&mut reply)?;
    Ok(String::from_utf8(reply)?)
}
