//! The graphical greeter. What it shows cannot be read from here, so these go
//! by what it writes to the journal, and by what typing on it leads to.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use mrrp_sys::vt::{Vt, switch_to};

use crate::inside;
use crate::keyboard::{ALT, CTRL, E, F1, F3, M, SUPER};
use crate::picture::{DESKTOP, GREETER, Monitor};
use crate::seat::{
    LOGIN_VT, PASSWORD, PATIENCE, Seat, Session, USER, asks_for_name, configure_desktop, failed_attempts,
    no_user_session, processes, run, wait_for, wait_for_some, wait_longer,
};

const PROGRAM: &str = "/share/bin/mrrp-greeter";

/// From the start of the program to the first picture.
const FIRST_FRAME_LIMIT: u64 = 400;

/// How long a person takes to do something about what they see.
pub const REACTION: Duration = Duration::from_millis(400);

/// The daemon notices within this that a greeter hangs: it asks every 5 s,
/// and waits 10 s for the answer.
const HANG_LIMIT: Duration = Duration::from_secs(20);

/// Passwords, good and bad, and what the login screen does in between.
pub fn login() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    let took = first_frame()?;
    ensure!(took < FIRST_FRAME_LIMIT, "the first frame took {took} ms");
    println!("ok: the first frame is there after {took} ms");
    let first = greeter()?;

    // The only user is selected already.
    seat.keyboard.type_text("wrong\n")?;
    wait_for("the password is refused", || Ok(failed_attempts()? == 1))?;
    log_in(&seat)?;
    println!("ok: the second password was right");
    log_out(&seat)?;
    ensure!(greeter()? == first, "a session that ends at once brings another login screen");
    let session = log_in(&seat)?;
    println!("ok: the login screen still takes one after a session that was too short");

    wait_for("the login screen is gone", is_gone)?;
    ensure!(seat.active.get()? == session.vt()?, "it has taken the front with it");
    log_out(&seat)?;
    wait_for("the new login screen is ready", || Ok(ready_lines()? == 2))?;
    log_in(&seat)?;
    println!("ok: a new login screen, and the third session");
    Ok(())
}

pub fn log_in(seat: &Seat) -> Result<Session> {
    // The greeter opens the keyboard when its VT is in front. Nobody types
    // that soon.
    std::thread::sleep(REACTION);
    seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
    seat.desktop()
}

pub fn log_out(seat: &Seat) -> Result<()> {
    seat.keyboard.press(&[SUPER, M])?;
    wait_for("the session is over", no_user_session)?;
    seat.wait_for_front(LOGIN_VT)?;
    fs::remove_file(inside::REPORT)?;
    Ok(())
}

/// Types the password, and waits for nothing but the desktop's first picture.
/// Returns when Enter was pressed.
pub fn log_in_and_watch(seat: &Seat, monitor: &Monitor) -> Result<Instant> {
    log_in_to(DESKTOP, seat, monitor)
}

/// The same for a desktop whose pictures are by another program.
pub fn log_in_to(painter: &str, seat: &Seat, monitor: &Monitor) -> Result<Instant> {
    std::thread::sleep(REACTION);
    let start = seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
    monitor.wait_for(painter)?;
    Ok(start)
}

/// Leaves the desktop, and waits until the login screen can be seen. One
/// that has just drawn its first picture may not listen to the keyboard yet.
pub fn log_out_and_watch(seat: &Seat, monitor: &Monitor) -> Result<()> {
    let deadline = Instant::now() + PATIENCE;
    while seat.active.get()? != LOGIN_VT {
        ensure!(Instant::now() < deadline, "the desktop does not end");
        seat.keyboard.press(&[SUPER, M])?;
        seat.active.wait_for(LOGIN_VT, Instant::now() + REACTION)?;
    }
    monitor.wait_for(GREETER)?;
    Ok(())
}

/// A password with a letter that takes two keys, on a French keyboard.
pub fn accent() -> Result<()> {
    configure_desktop()?;
    // With a method it needs no PAM service of its own.
    run("sh", &["-c", &format!("echo '{USER}:pêche' | chpasswd --crypt-method SHA512")])?;
    fs::write("/etc/vconsole.conf", "KEYMAP=fr\nXKBLAYOUT=fr\nXKBVARIANT=latin9\n")?;
    let seat = start()?;
    // `p`, the dead circumflex, `e`, and the rest. All but the accent are
    // where a US keyboard has them.
    const DEAD_CIRCUMFLEX: u16 = 26;
    seat.keyboard.type_text("p")?;
    seat.keyboard.press(&[DEAD_CIRCUMFLEX])?;
    seat.keyboard.press(&[E])?;
    seat.keyboard.type_text("che\n")?;
    seat.desktop()?;
    println!("ok: a password with an accent");
    Ok(())
}

/// Away and back, many times: half of them as a person does it, and half as
/// fast as the kernel can.
pub fn vt_switches() -> Result<()> {
    const ROUNDS: usize = 50;
    configure_desktop()?;
    let seat = start()?;
    let greeter = greeter()?;
    let mut files = None;
    let console = Vt::console()?;
    for round in 0..ROUNDS {
        if round % 2 == 0 {
            std::thread::sleep(REACTION);
            if round == 10 {
                files = Some(open_files(greeter)?);
            }
            seat.keyboard.press(&[CTRL, ALT, F3])?;
            seat.wait_for_front(3).with_context(|| format!("round {round}, away"))?;
            // The kernel's own keys work there: it is a text console.
            seat.keyboard.press(&[CTRL, ALT, F1])?;
            seat.wait_for_front(LOGIN_VT).with_context(|| format!("round {round}, back"))?;
        } else {
            // Sometimes before the greeter has drawn again, sometimes after.
            std::thread::sleep(Duration::from_millis(round as u64));
            switch_to(&console, 3, PATIENCE).with_context(|| format!("round {round}, away"))?;
            switch_to(&console, LOGIN_VT, PATIENCE).with_context(|| format!("round {round}, back"))?;
        }
    }
    std::thread::sleep(REACTION);
    ensure!(self::greeter()? == greeter, "the greeter has been replaced");
    let after = open_files(greeter)?;
    ensure!(files == Some(after), "it had {files:?} files open, and has {after} now");
    println!("ok: {ROUNDS} switches, the same greeter, and {after} open files");
    log_in(&seat)?;
    println!("ok: the password still goes where it should");
    Ok(())
}

/// A second monitor, a second card, and no monitor at all.
pub fn hotplug() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    let greeter = greeter()?;
    let first = connector("card0", "Virtual-1")?;

    run("modprobe", &["vkms"])?;
    wait_for("the second card is in use", || Ok(journal()?.contains("vkms")))?;
    println!("ok: another card, with a monitor");
    let second = connector("card1", "Virtual-")?;
    // It has the same name as the first one's.
    plug(&second, "off")?;
    wait_for("the second monitor is gone", || Ok(count("there is Virtual-1")? == 1))?;
    plug(&second, "on")?;
    wait_for("the second monitor is back", || Ok(count("Virtual-1, Virtual-")? >= 1))?;
    println!("ok: its monitor, unplugged and plugged in");

    plug(&first, "off")?;
    wait_for("the login form moves", || Ok(count("there is Virtual-")? >= 3))?;
    plug(&second, "off")?;
    wait_for("there is no monitor", || Ok(count("there is no monitor")? == 1))?;
    std::thread::sleep(Duration::from_millis(500));
    plug(&first, "on")?;
    wait_for("there is a monitor", || {
        Ok(journal()?.lines().last().is_some_and(|l| l.ends_with("there is Virtual-1")))
    })?;
    ensure!(self::greeter()? == greeter, "the greeter has been replaced");
    println!("ok: no monitor at all, and the first one again");
    log_in(&seat)?;
    println!("ok: the password goes to the monitor that is left");
    Ok(())
}

/// The computer sleeps, with its memory powered and nothing else. Only once:
/// QEMU's PC is awake again at once the second time.
pub fn suspend() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    let greeter = greeter()?;
    run("rtcwake", &["--mode", "mem", "--seconds", "2"])?;
    wait_for("the greeter has noticed", || Ok(count("the computer has slept")? == 1))?;
    std::thread::sleep(REACTION);
    ensure!(self::greeter()? == greeter, "the greeter has been replaced");
    println!("ok: awake again, and the same greeter");
    log_in(&seat)?;
    println!("ok: the password still works");
    Ok(())
}

/// One that does not answer is replaced by one with the default theme, and
/// that by the text greeter.
pub fn hanging() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    let first = greeter()?;
    run("kill", &["-STOP", &first.to_string()])?;
    let took = wait_longer(HANG_LIMIT, "another one takes over", || is_replaced(first))?;
    println!("ok: another one is there after {:.1} s", took.as_secs_f32());
    wait_for("it is ready", || Ok(ready_lines()? == 2))?;
    run("kill", &["-STOP", &greeter()?.to_string()])?;
    let took = wait_longer(HANG_LIMIT, "the text greeter takes over", asks_for_name)?;
    println!("ok: the text greeter asks for a name after {:.1} s", took.as_secs_f32());
    ensure!(greeters()?.is_empty(), "the one that hangs is still there");
    seat.wait_for_front(LOGIN_VT)?;
    seat.log_in()?;
    println!("ok: it lets the user in");
    Ok(())
}

/// After one that crashes comes one with the default theme, which has fewer
/// reasons to, and then no third. A panic ends with this signal.
pub fn crashing() -> Result<()> {
    configure_desktop()?;
    let seat = start()?;
    let first = greeter()?;
    run("kill", &["-ABRT", &first.to_string()])?;
    let second = wait_for_some("another one starts", || Ok(greeters()?.into_iter().find(|id| *id != first)))?;
    wait_for("it is ready", || Ok(ready_lines()? == 2))?;
    println!("ok: one more graphical greeter");
    run("kill", &["-ABRT", &second.to_string()])?;
    wait_for("the text greeter takes over", asks_for_name)?;
    seat.log_in()?;
    println!("ok: then the text greeter, which lets the user in");
    Ok(())
}

/// Starts Mrrp with its graphical greeter, and waits until that is ready.
pub fn start() -> Result<Seat> {
    let seat = Seat::without_mrrp()?;
    run("systemctl", &["unset-environment", "MRRP_OPTIONS"])?;
    run("systemctl", &["start", "mrrp.service"])?;
    ready()?;
    ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
    Ok(seat)
}

/// Waits until the first login screen can be used.
pub fn ready() -> Result<()> {
    wait_for("the login screen is ready", || Ok(ready_lines()? > 0))?;
    Ok(())
}

pub fn greeters() -> Result<Vec<u32>> {
    Ok([processes(&[PROGRAM])?, processes(&[PROGRAM, "--default-theme"])?].concat())
}

pub fn greeter() -> Result<u32> {
    match greeters()?[..] {
        [greeter] => Ok(greeter),
        ref others => bail!("not one graphical greeter, but these: {others:?}"),
    }
}

/// Whether there is none. Once a session counts as one that works, nobody
/// needs a login screen.
pub fn is_gone() -> Result<bool> {
    Ok(greeters()?.is_empty())
}

/// Whether there is another one now. In between there is none.
pub fn is_replaced(greeter: u32) -> Result<bool> {
    Ok(matches!(greeters()?[..], [now] if now != greeter))
}

/// What the graphical greeters have written.
fn journal() -> Result<String> {
    run("journalctl", &["--boot", "--output=cat", "--identifier=mrrp-greeter"])
}

pub fn count(text: &str) -> Result<usize> {
    Ok(journal()?.matches(text).count())
}

fn ready_lines() -> Result<usize> {
    count("ready after ")
}

/// In milliseconds.
fn first_frame() -> Result<u64> {
    let journal = journal()?;
    let (_, after) = journal.split_once("first frame after ").context("no greeter has shown anything")?;
    let number = after.split_whitespace().next().unwrap_or_default();
    number.parse().with_context(|| format!("{number:?} is no number"))
}

fn open_files(process: u32) -> Result<usize> {
    Ok(fs::read_dir(format!("/proc/{process}/fd"))?.count())
}

/// The folder of a card's socket, whose name begins like this.
fn connector(card: &str, name: &str) -> Result<String> {
    let name = format!("{card}-{name}");
    let names = fs::read_dir("/sys/class/drm")?.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let found = names.filter(|other| other.starts_with(&name)).min();
    Ok(format!("/sys/class/drm/{}", found.with_context(|| format!("there is no {name}"))?))
}

/// Makes the kernel believe that a monitor is plugged in or not, and tells
/// everyone as a driver would. A rule in the VM's `/etc` does the rest.
fn plug(connector: &str, state: &str) -> Result<()> {
    fs::write(format!("{connector}/status"), state).with_context(|| format!("writing {connector}/status"))?;
    let card =
        connector.rsplit_once('-').and_then(|(rest, _)| rest.rsplit_once('-')).map_or(connector, |(card, _)| card);
    let status = Command::new("udevadm").args(["trigger", "--action=change", card]).status()?;
    ensure!(status.success(), "udevadm failed");
    Ok(())
}
