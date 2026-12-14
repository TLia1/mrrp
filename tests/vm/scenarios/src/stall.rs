//! Each process in turn is stopped for a while, at each step from the
//! password to the desktop and back. Nothing may depend on who is faster:
//! every time there is a desktop in the end, or a login screen.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::net::UnixDatagram;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process};

use crate::graphical::{self, REACTION};
use crate::keyboard::{M, SUPER};
use crate::picture::{DESKTOP, GREETER, Monitor};
use crate::seat::{
    LOGIN_VT, PASSWORD, PATIENCE, Seat, main_process, no_user_session, parent, processes, wait_for, wait_for_some,
    workers,
};

/// Longer than the kernel and logind take for anything, and longer than the
/// daemon waits for the login screen's farewell.
const STALL: Duration = Duration::from_secs(2);

/// From the desktop's first picture to just before the login screen is told
/// to leave. Afterwards it is too late to stop it.
const ALMOST_SETTLED: Duration = Duration::from_millis(2800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Daemon,
    /// The one that has asked for the password, and starts the desktop.
    Worker,
    Greeter,
    GreetersWorker,
    Desktop,
    Logind,
}

const EVERYBODY: [Who; 6] = [Who::Daemon, Who::Worker, Who::Greeter, Who::GreetersWorker, Who::Desktop, Who::Logind];

/// Where a login or a logout is, by what the daemon and its workers write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Enter has been pressed.
    Typed,
    Accepted,
    Opened,
    Switched,
    Started,
    Drawn,
    /// The login screen leaves.
    Settled,
    /// The key that ends the desktop has been pressed.
    Leaving,
    /// The desktop is gone, and the worker has its VT, which is still in
    /// front.
    Ended,
    Back,
}

const LOGIN: [Step; 7] =
    [Step::Typed, Step::Accepted, Step::Opened, Step::Switched, Step::Started, Step::Drawn, Step::Settled];
const LOGOUT: [Step; 3] = [Step::Leaving, Step::Ended, Step::Back];

impl Step {
    /// Whether this line says that it is there.
    fn is_told_by(self, line: &str) -> bool {
        let is_in_front = line.starts_with("VT ") && line.ends_with(" is in front");
        let is_taken = line.starts_with("VT ") && line.contains(": graphics mode, owned by process ");
        match self {
            // No line is needed for these.
            Self::Typed | Self::Leaving => true,
            Self::Accepted => line.contains(" is logging in to "),
            Self::Opened => line.starts_with("session of tester opened"),
            Self::Switched => is_in_front && line != "VT 1 is in front",
            Self::Started => line.contains(" runs as process "),
            Self::Drawn => line.contains(" has drawn its first frame"),
            Self::Settled => line.starts_with("the login screen has ended"),
            Self::Ended => is_taken && !line.starts_with("VT 1:"),
            Self::Back => line == "VT 1 is in front",
        }
    }
}

pub fn run() -> Result<()> {
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    for step in LOGIN {
        for who in EVERYBODY {
            // There is none yet.
            if who == Who::Desktop && !matches!(step, Step::Started | Step::Drawn | Step::Settled) {
                continue;
            }
            stall_login(&seat, &monitor, who, step).with_context(|| format!("{who:?} stopped when {step:?}"))?;
        }
        println!("ok: {step:?}, whoever is stopped");
    }
    for step in LOGOUT {
        for who in EVERYBODY {
            let is_there = match who {
                Who::Desktop => step == Step::Leaving,
                // Nobody needs it before the desktop has ended.
                Who::Greeter | Who::GreetersWorker => step == Step::Back,
                _ => true,
            };
            if !is_there {
                continue;
            }
            stall_logout(&seat, &monitor, who, step).with_context(|| format!("{who:?} stopped when {step:?}"))?;
        }
        println!("ok: {step:?}, whoever is stopped");
    }
    graphical::log_in_and_watch(&seat, &monitor)?;
    println!("ok: and one more login");
    Ok(())
}

/// The desktop comes later, and the login screen's picture stays until then.
fn stall_login(seat: &Seat, monitor: &Monitor, who: Who, step: Step) -> Result<()> {
    let journal = Journal::follow()?;
    let people = People::find()?;
    thread::sleep(REACTION);
    let start = seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
    if step == Step::Settled && matches!(who, Who::Greeter | Who::GreetersWorker) {
        journal.wait_for(Step::Drawn)?;
        thread::sleep(ALMOST_SETTLED);
        stop(people.process(who)?, &journal, Step::Typed)?;
        journal.wait_for(Step::Settled)?;
    } else {
        stop(people.process(who)?, &journal, step)?;
    }
    monitor.wait_for(DESKTOP)?;
    ensure!(seat.active.get()? != LOGIN_VT, "the desktop is not in front");
    monitor.expect_no_gap(start)?;
    leave(seat, monitor)
}

/// The login screen comes later, and can be used.
fn stall_logout(seat: &Seat, monitor: &Monitor, who: Who, step: Step) -> Result<()> {
    let people = People::find()?;
    graphical::log_in_and_watch(seat, monitor)?;
    wait_for("the login screen is gone", graphical::is_gone)?;
    let journal = Journal::follow()?;
    match who {
        _ if step == Step::Ended => stop_before_the_switch(seat, &people, who, &journal)?,
        // This one has only just started.
        Who::Greeter | Who::GreetersWorker => {
            seat.keyboard.press(&[SUPER, M])?;
            journal.wait_for(step)?;
            let new_worker = || Ok(workers()?.into_iter().find(|worker| *worker != people.worker));
            let new_greeter = || Ok(graphical::greeters()?.first().copied());
            pause(match who {
                Who::Greeter => wait_for_some("there is a new login screen", new_greeter)?,
                _ => wait_for_some("it has a worker", new_worker)?,
            })?;
        }
        _ => {
            seat.keyboard.press(&[SUPER, M])?;
            stop(people.process(who)?, &journal, step)?;
        }
    }
    leave(seat, monitor)
}

/// When the desktop has ended, the login screen's VT is in front within a
/// millisecond. Only if the daemon is stopped until then, somebody can be
/// missing when it asks for the switch. With the worker, that is how SDDM
/// got stuck on a black screen.
fn stop_before_the_switch(seat: &Seat, people: &People, who: Who, journal: &Journal) -> Result<()> {
    send(people.daemon, Signal::STOP)?;
    seat.keyboard.press(&[SUPER, M])?;
    journal.wait_for(Step::Ended)?;
    // The line comes first, and then the worker takes the VT.
    thread::sleep(REACTION);
    let process = people.process(who)?.context("the desktop has ended")?;
    send(process, Signal::STOP)?;
    if who != Who::Daemon {
        send(people.daemon, Signal::CONT)?;
    }
    thread::sleep(STALL);
    let front = seat.active.get()?;
    let must_wait = matches!(who, Who::Daemon | Who::Worker);
    ensure!((front != LOGIN_VT) == must_wait, "VT {front} is in front while it is stopped");
    send(process, Signal::CONT)
}

/// Back to a login screen that can be used, whatever there is now.
fn leave(seat: &Seat, monitor: &Monitor) -> Result<()> {
    graphical::log_out_and_watch(seat, monitor)?;
    wait_for("the session is over", no_user_session)?;
    // Its last worker sends the log, and then there is the login screen's and
    // the one that asks for the next password.
    wait_for("the old worker is gone", || Ok(workers()?.len() == 2 && graphical::greeters()?.len() == 1))?;
    monitor.wait_for(GREETER)?;
    Ok(())
}

/// Stops a process as soon as `step` is there, for a while.
fn stop(process: Option<u32>, journal: &Journal, step: Step) -> Result<()> {
    let line = if matches!(step, Step::Typed | Step::Leaving) { String::new() } else { journal.wait_for(step)? };
    let process = match process {
        Some(process) => process,
        // The desktop. If it has only just started, it has another name.
        None if step == Step::Started => started(&line)?,
        None => desktop()?,
    };
    pause(process)
}

fn pause(process: u32) -> Result<()> {
    send(process, Signal::STOP)?;
    thread::sleep(STALL);
    send(process, Signal::CONT)
}

/// Without another program in between, which would take too long.
fn send(process: u32, signal: Signal) -> Result<()> {
    let process = Pid::from_raw(process.try_into()?).context("no process has this number")?;
    kill_process(process, signal).with_context(|| format!("{process:?} is gone already"))
}

/// When it starts another program, that one has its name for a moment.
fn desktop() -> Result<u32> {
    let all = processes(&["mango"])?;
    let is_child = |process: u32| parent(process).map_or(true, |parent| all.contains(&parent));
    let desktops: Vec<u32> = all.iter().copied().filter(|process| !is_child(*process)).collect();
    match desktops[..] {
        [desktop] => Ok(desktop),
        _ => bail!("there is not one desktop, but these: {desktops:?}, out of {all:?}"),
    }
}

/// The number in `mango runs as process 376 on VT 2`.
fn started(line: &str) -> Result<u32> {
    let number = line.split(" runs as process ").nth(1).and_then(|rest| rest.split(' ').next());
    number.and_then(|number| number.parse().ok()).with_context(|| format!("no process in {line:?}"))
}

/// Who is there before somebody logs in or out.
#[derive(Debug)]
struct People {
    daemon: u32,
    worker: u32,
    greeter: u32,
    greeters_worker: u32,
    logind: u32,
}

impl People {
    fn find() -> Result<Self> {
        let greeter = graphical::greeter()?;
        let greeters_worker = parent(greeter)?;
        // The one that asks for the next password. It has come last.
        let find_worker = || Ok(workers()?.into_iter().filter(|worker| *worker > greeters_worker).max());
        let worker = wait_for_some("a worker asks for a password", find_worker)?;
        Ok(Self {
            daemon: main_process("mrrp.service")?,
            worker,
            greeter,
            greeters_worker,
            logind: main_process("systemd-logind.service")?,
        })
    }

    /// None for the desktop, which may not be there yet.
    fn process(&self, who: Who) -> Result<Option<u32>> {
        Ok(Some(match who {
            Who::Daemon => self.daemon,
            Who::Worker => self.worker,
            Who::Greeter => self.greeter,
            Who::GreetersWorker => self.greeters_worker,
            Who::Logind => self.logind,
            Who::Desktop => return Ok(None),
        }))
    }
}

/// Where journald sends a copy of each line at once, as `/etc/systemd/journald.conf`
/// in the VM asks it to. Whoever follows the journal itself hears of a line up
/// to 250 ms late, and by then everything here is over.
const LINES: &str = "/run/systemd/journal/syslog";

/// What the daemon and its workers write from now on, line by line.
struct Journal(UnixDatagram);

impl Journal {
    fn follow() -> Result<Self> {
        match fs::remove_file(LINES) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e).context(LINES),
            _ => Ok(Self(UnixDatagram::bind(LINES).context(LINES)?)),
        }
    }

    fn wait_for(&self, step: Step) -> Result<String> {
        let deadline = Instant::now() + PATIENCE;
        let mut buffer = [0; 4096];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "{step:?} never came");
            self.0.set_read_timeout(Some(left))?;
            let length = match self.0.recv(&mut buffer) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => continue,
                received => received?,
            };
            let text = String::from_utf8_lossy(&buffer[..length]);
            if let Some(line) = line_of_mrrpd(&text).filter(|line| step.is_told_by(line)) {
                return Ok(line.to_owned());
            }
        }
    }
}

/// The last part of `<30>Dec 13 21:30:01 mrrpd[269]: VT 1 is in front`.
fn line_of_mrrpd(text: &str) -> Option<&str> {
    let (head, line) = text.split_once("]: ")?;
    head.contains(" mrrpd[").then(|| line.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_are_found_in_the_journal() {
        for (line, step) in [
            ("tester is logging in to mango on VT 2", Step::Accepted),
            ("session of tester opened on VT 2 in 287 ms", Step::Opened),
            ("VT 2 is in front", Step::Switched),
            ("mango runs as process 376 on VT 2", Step::Started),
            ("the session on VT 2 has drawn its first frame after 659 ms", Step::Drawn),
            ("the login screen has ended: exit status 0", Step::Settled),
            ("VT 2: graphics mode, owned by process 376", Step::Ended),
            ("VT 1 is in front", Step::Back),
        ] {
            let told = LOGIN.into_iter().chain(LOGOUT).filter(|step| step.is_told_by(line));
            // And the two that need no line.
            let told: Vec<Step> = told.filter(|step| !matches!(step, Step::Typed | Step::Leaving)).collect();
            assert_eq!(told, [step], "{line}");
        }
        assert_eq!(line_of_mrrpd("<30>Dec 13 21:30:01 mrrpd[269]: VT 1 is in front\n"), Some("VT 1 is in front"));
        assert_eq!(line_of_mrrpd("<30>Dec 13 21:30:01 mrrp-greeter[270]: ready"), None);
        assert_eq!(started("mango runs as process 376 on VT 2").unwrap(), 376);
    }
}
