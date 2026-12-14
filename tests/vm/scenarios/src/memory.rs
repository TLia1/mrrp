//! `cargo xtask memory`: what Mrrp costs while somebody is logged in, and
//! that it does not cost more every day.

use std::fs;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use mrrp_sys::process::memory_of;
use mrrp_sys::vt::{Display, Vt};

use crate::graphical;
use crate::picture::Monitor;
use crate::seat::{LOGIN_VT, configure_desktop, main_process, parent, run, wait_for, workers};

/// What belongs to a process alone and cannot be dropped, in kB
/// (docs/design/memory.md, "Budget").
const DAEMON: u64 = 1024;
const WORKER: u64 = 1536;
const GREETER: u64 = 40_000;

/// After a login, until everybody has done what they do only once.
const QUIET: Duration = Duration::from_secs(10);

const LOGINS: u32 = 200;

/// Every so many, the session stays until it counts as one that works. The
/// others are explained, which is more work for everybody.
const LONG_ONE: u32 = 5;

/// Tells a daemon that grows with each login from one that has found its size.
const REPORT_EVERY: u32 = 50;

/// How much the daemon may grow in that time, in kB.
const GROWTH: u64 = 64;

pub fn budget() -> Result<()> {
    configure_desktop()?;
    let seat = graphical::start()?;
    std::thread::sleep(graphical::REACTION);
    let greeter = graphical::greeter()?;
    println!("the login screen is shown:");
    expect("mrrpd", daemon()?, DAEMON)?;
    expect("greeter", greeter, GREETER)?;
    expect("its worker", parent(greeter)?, WORKER)?;

    graphical::log_in(&seat)?;
    wait_for("the login screen is gone", || Ok(graphical::is_gone()? && workers()?.len() == 1))?;
    std::thread::sleep(QUIET);
    println!("somebody is logged in:");
    expect("mrrpd", daemon()?, DAEMON)?;
    let [worker] = workers()?[..] else { bail!("there is not one worker, but {:?}", workers()?) };
    expect("worker", worker, WORKER)?;
    ensure!(graphical::is_gone()?, "there is a login screen that nobody needs");
    // Whatever else the service has started. The session is not in there.
    let others = processes_of_the_service()?;
    ensure!(others == [daemon()?], "there is more than the daemon: {others:?}");
    println!("ok: Mrrp is two processes, and within its budget");
    Ok(())
}

pub fn growth() -> Result<()> {
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    let mut first = None;
    for login in 1..=LOGINS {
        graphical::log_in_and_watch(&seat, &monitor).with_context(|| format!("login {login}"))?;
        if login % LONG_ONE == 0 {
            wait_for("the login screen is gone", || Ok(graphical::is_gone()? && workers()?.len() == 1))?;
            std::thread::sleep(graphical::REACTION);
            let vt = Vt::open(LOGIN_VT)?;
            let is_held = vt.display()? == Display::Graphics && !vt.switches_by_itself()?;
            ensure!(is_held, "VT {LOGIN_VT} is a console again after login {login}");
        }
        graphical::log_out_and_watch(&seat, &monitor).with_context(|| format!("logout {login}"))?;
        // The login screen's, and the one that asks for the next password.
        wait_for("the old worker is gone", || Ok(workers()?.len() == 2))?;
        if login == 1 || login % REPORT_EVERY == 0 {
            let usage = usage()?;
            println!("after {login}: {} kB, {} open files", usage.private, usage.files);
            first.get_or_insert(usage);
        }
    }
    let (first, last) = (first.context("there was no login")?, usage()?);
    let grown = last.private.saturating_sub(first.private);
    ensure!(grown <= GROWTH, "the daemon has grown by {grown} kB");
    ensure!(last.files <= first.files, "it has {} files open, and had {}", last.files, first.files);
    ensure!(last.stored <= first.stored, "systemd keeps {} descriptors, and kept {}", last.stored, first.stored);
    println!("ok: the daemon has grown by {grown} kB in {LOGINS} logins");
    Ok(())
}

/// What the daemon has.
#[derive(Debug, Clone, Copy)]
struct Usage {
    /// In kB.
    private: u64,
    files: usize,
    /// Descriptors that systemd keeps for the next daemon.
    stored: usize,
}

fn usage() -> Result<Usage> {
    let daemon = daemon()?;
    let stored = run("systemctl", &["show", "--property=NFileDescriptorStore", "--value", "mrrp.service"])?;
    Ok(Usage {
        private: memory_of(daemon)?.private,
        files: fs::read_dir(format!("/proc/{daemon}/fd"))?.count(),
        stored: stored.trim().parse()?,
    })
}

fn daemon() -> Result<u32> {
    main_process("mrrp.service")
}

fn processes_of_the_service() -> Result<Vec<u32>> {
    let group = run("systemctl", &["show", "--property=ControlGroup", "--value", "mrrp.service"])?;
    let list = fs::read_to_string(format!("/sys/fs/cgroup{}/cgroup.procs", group.trim()))?;
    Ok(list.lines().filter_map(|line| line.parse().ok()).collect())
}

fn expect(who: &str, process: u32, budget: u64) -> Result<()> {
    let memory = memory_of(process)?;
    println!("  {who:<12} {:>6} kB private, {:>6} kB PSS, {:>6} kB RSS", memory.private, memory.pss, memory.rss);
    ensure!(memory.private <= budget, "{who} has {} kB, and its budget is {budget} kB", memory.private);
    Ok(())
}
