//! The same login, a hundred times, and not one gap.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use crate::graphical;
use crate::picture::Monitor;
use crate::seat::wait_for;

const LOGINS: u32 = 100;

/// Every so many, the session stays until it counts as one that works, and
/// the next login is with another login screen.
const LONG_ONE: u32 = 5;

/// When the desktop closes the display, the kernel shows its own empty
/// buffer until the login screen draws. That cannot be helped, but this can.
const LONGEST_DARKNESS: Duration = Duration::from_millis(500);

pub fn run() -> Result<()> {
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    let (mut times, mut darkness) = (Vec::new(), Vec::new());
    for login in 1..=LOGINS {
        let greeter = graphical::greeter()?;
        let start = graphical::log_in_and_watch(&seat, &monitor).with_context(|| format!("login {login}"))?;
        times.push(start.elapsed());
        if login % LONG_ONE == 0 {
            wait_for("the login screen is replaced", || graphical::is_replaced(greeter))?;
        }
        monitor.expect_no_gap(start).with_context(|| format!("login {login}"))?;
        let leaving = Instant::now();
        graphical::log_out_and_watch(&seat, &monitor).with_context(|| format!("logout {login}"))?;
        let dark = monitor.gaps(leaving)?;
        ensure!(dark < LONGEST_DARKNESS, "logout {login} left the screen dark for {} ms", dark.as_millis());
        darkness.push(dark);
    }
    println!("ok: {LOGINS} logins without a gap");
    println!("ok: from Enter to the desktop in {}", describe(times));
    println!("ok: each logout left the screen dark for {}", describe(darkness));
    Ok(())
}

fn describe(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let [first, middle, last] = [0, times.len() / 2, times.len() - 1].map(|index| times[index].as_millis());
    format!("{first} to {last} ms, half of them within {middle} ms")
}
