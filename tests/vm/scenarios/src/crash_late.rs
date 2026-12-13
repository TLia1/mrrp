//! A desktop that draws something and then crashes did not work either. What
//! counts is how long it could be seen, not how long it took to start.

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use crate::graphical;
use crate::picture::{DESKTOP, GREETER, Monitor};
use crate::seat::{
    FakeDesktop, LOGIN_VT, PASSWORD, REAL_DESKTOP, configure_desktop, keep_real_desktop, no_user_session, wait_for,
};

/// What Mrrp takes for a crash, with a little less to be sure.
const SETTLING: Duration = Duration::from_millis(2900);

pub fn run() -> Result<()> {
    configure_desktop()?;
    keep_real_desktop()?;
    let monitor = Monitor::start()?;
    let seat = graphical::start()?;
    let greeter = graphical::greeter()?;

    for (round, (before, after)) in [(0.0, 2.0), (4.0, 1.0)].into_iter().enumerate() {
        let _fake = FakeDesktop::new(&script(before, after))?;
        std::thread::sleep(graphical::REACTION);
        let start = seat.keyboard.type_text(&format!("{PASSWORD}\n"))?;
        let drawn = monitor.wait_for(DESKTOP)?.at;
        monitor.expect_no_gap(start)?;
        wait_for("the login screen says why", || Ok(graphical::count("The session ended after")? == round + 1))?;
        ensure!(graphical::count("exit status 7 (5 lines of its log)")? == round + 1, "it does not say it all");
        ensure!(seat.active.get()? == LOGIN_VT, "the login screen is not in front");
        ensure!(drawn.elapsed() < SETTLING, "the desktop was there for too long to prove anything");
        monitor.wait_for(GREETER)?;
        ensure!(graphical::greeter()? == greeter, "there is another login screen");
        wait_for("the session is closed", no_user_session)?;
        println!("ok: one that needs {before} s to start and crashes after {after} s is explained");
    }

    graphical::log_in(&seat)?;
    let start = Instant::now();
    wait_for("the login screen is replaced", || graphical::is_replaced(greeter))?;
    monitor.expect_no_gap(start)?;
    println!("ok: the next login works");
    Ok(())
}

/// Mango, for so many seconds.
fn script(before: f32, after: f32) -> String {
    format!(
        "#!/bin/bash\nsleep {before}\n{REAL_DESKTOP} &\nsleep {after}\nkill -KILL $!\n\
         for i in 1 2 3 4 5 6; do echo \"line $i\"; done\nexit 7\n"
    )
}
