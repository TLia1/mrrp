//! A VT's owner resets its mode while a switch away from it is waiting for an
//! answer, as an X server does when it shuts down. The kernel then forgets the
//! switch, and whoever waits for it waits forever. That is how SDDM got stuck
//! on a black screen (docs/design/handoff.md, "Why logins can go black").
//!
//! The kernel's side is checked first, so that a pass cannot come from a VM
//! in which switches are simply never lost.

use std::ffi::c_int;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mrrp_sys::signals::Signals;
use mrrp_sys::vt::{ActiveVt, Display, Switching, Vt, switch_to};

/// Far longer than a switch takes.
const SECOND: Duration = Duration::from_secs(1);

pub fn run() -> Result<()> {
    let (release, acquire) = (libc::SIGRTMIN(), libc::SIGRTMIN() + 1);
    let signals = Signals::block(&[release, acquire]).context("blocking the signals")?;
    let console = Vt::console()?;
    let active = ActiveVt::open()?;
    let before = active.get()?;
    // Opening a VT is what makes it busy, so one after the other.
    let owned = Vt::open(console.find_free()?)?;
    let target = Vt::open(console.find_free()?)?;
    let test = Test { signals, release, acquire, console, active, owned, target };
    println!("VT {before} is in front; testing with VTs {} and {}", test.owned.number(), test.target.number());

    test.a_switch_waits_for_the_answer()?;
    test.a_mode_change_loses_the_switch()?;
    test.switch_to_asks_again()?;

    switch_to(&test.console, before, SECOND).context("going back")?;
    Ok(())
}

struct Test {
    signals: Signals,
    release: c_int,
    acquire: c_int,
    console: Vt,
    active: ActiveVt,
    /// The VT this process draws on and answers for.
    owned: Vt,
    /// The VT to switch to from there.
    target: Vt,
}

impl Test {
    /// The normal case: the kernel asks, and switches once it has the answer,
    /// however late that comes.
    fn a_switch_waits_for_the_answer(&self) -> Result<()> {
        self.own_the_screen()?;
        self.request_and_hold()?;
        ensure!(!self.target_is_in_front_within(SECOND)?, "the kernel did not wait for the answer");
        self.owned.allow_switch().context("allowing the switch")?;
        ensure!(self.target_is_in_front_within(SECOND)?, "the switch did not happen after it was allowed");
        println!("ok: a switch waits for its answer, and then happens");
        Ok(())
    }

    /// The bug: no answer is asked for any more, and no switch happens either.
    fn a_mode_change_loses_the_switch(&self) -> Result<()> {
        self.own_the_screen()?;
        self.request_and_hold()?;
        self.give_up_the_screen()?;
        ensure!(
            !self.target_is_in_front_within(2 * SECOND)?,
            "the switch happened although the mode was reset: this kernel does not lose switches"
        );

        let asked = Instant::now();
        self.console.activate(self.target.number())?;
        ensure!(self.target_is_in_front_within(SECOND)?, "the second request was lost too");
        println!("ok: a mode change loses the switch; asking again took {:.1} ms", millis(asked.elapsed()));
        Ok(())
    }

    /// The remedy: `switch_to` notices by itself.
    fn switch_to_asks_again(&self) -> Result<()> {
        self.own_the_screen()?;
        let took = std::thread::scope(|scope| -> Result<Duration> {
            let switch = scope.spawn(|| {
                let start = Instant::now();
                switch_to(&self.console, self.target.number(), 3 * SECOND).map(|()| start.elapsed())
            });
            self.expect(self.release, "release")?;
            self.give_up_the_screen()?;
            switch.join().expect("switch_to does not panic").context("switching while the owner leaves")
        })?;
        ensure!(self.active.get()? == self.target.number(), "switch_to returned too early");
        ensure!(took >= Duration::from_millis(50), "done after {took:?}: the first request was not lost");
        println!("ok: switch_to recovers from a lost switch in {:.1} ms", millis(took));
        Ok(())
    }

    /// Takes the owned VT as a graphical program does, and brings it to the front.
    fn own_the_screen(&self) -> Result<()> {
        self.owned.set_display(Display::Graphics)?;
        self.owned.set_switching(Switching::Process { release: self.release, acquire: self.acquire })?;
        switch_to(&self.console, self.owned.number(), SECOND)?;
        self.expect(self.acquire, "acquire")?;
        self.owned.acknowledge().context("acknowledging the switch")
    }

    /// Asks for the target once, and returns when the kernel waits for an answer.
    fn request_and_hold(&self) -> Result<()> {
        self.console.activate(self.target.number())?;
        self.expect(self.release, "release")
    }

    /// Leaves the VT as an X server does: back to text, without an answer.
    fn give_up_the_screen(&self) -> Result<()> {
        self.owned.set_display(Display::Text)?;
        self.owned.set_switching(Switching::Auto)?;
        Ok(())
    }

    fn expect(&self, signal: c_int, name: &str) -> Result<()> {
        let got = self.signals.next(Some(Instant::now() + SECOND))?;
        ensure!(got == Some(signal), "expected the {name} signal from the kernel, got {got:?}");
        Ok(())
    }

    fn target_is_in_front_within(&self, limit: Duration) -> Result<bool> {
        Ok(self.active.wait_for(self.target.number(), Instant::now() + limit)?)
    }
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
