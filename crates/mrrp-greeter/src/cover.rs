//! Watches for the first picture of a session that is starting: from then on
//! nobody needs the login screen's last one (docs/design/handoff.md,
//! "Sequence").

use std::collections::BTreeSet;
use std::io;
use std::time::{Duration, Instant};

use mrrp_sys::vt::ActiveVt;

use crate::screens::Screens;

/// How often to look: several times for each picture of a fast monitor.
const LOOK: Duration = Duration::from_millis(2);

/// A session that has shown nothing for a while may never do so. The longer
/// it takes, the less a moment more matters: it is this part of the wait.
const PART: u32 = 100;

/// A picture on a monitor: the number of its card, and the kernel's number
/// for the memory it is in.
pub type Shown = (u64, u32);

/// Compares what is on the monitors with what was there before.
#[derive(Debug)]
pub struct Cover {
    active: ActiveVt,
    since: Instant,
    /// When to look next. None once there was something to see.
    look_at: Option<Instant>,
    pictures: Pictures,
}

impl Cover {
    /// `vt` is the session's. It need not be in front yet.
    pub fn new(vt: u32, now: Instant) -> io::Result<Self> {
        let pictures = Pictures { vt, known: BTreeSet::new() };
        Ok(Self { active: ActiveVt::open()?, since: now, look_at: Some(now), pictures })
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.look_at
    }

    /// Makes the next look come at once, unless all has been seen.
    pub fn hurry(&mut self, now: Instant) {
        self.look_at = self.look_at.map(|_| now);
    }

    /// Whether the session has just been seen for the first time.
    pub fn look(&mut self, screens: &Screens, now: Instant) -> io::Result<bool> {
        if self.look_at.is_none_or(|time| now < time) {
            return Ok(false);
        }
        let before = self.active.get()?;
        let shown = screens.pictures_of_others();
        let after = self.active.get()?;
        // Without a monitor there is nothing to wait for.
        let is_covered = self.pictures.tell((before, after), &shown) || !screens.has_monitors() && self.is_there(after);
        self.look_at = (!is_covered).then(|| now + (now.duration_since(self.since) / PART).max(LOOK));
        Ok(is_covered)
    }

    fn is_there(&self, front: u32) -> bool {
        front == self.pictures.vt
    }
}

/// Tells the session's pictures from those of everybody else.
#[derive(Debug)]
struct Pictures {
    vt: u32,
    /// What was on the monitors while another VT was in front: the boot
    /// splash, a console, or another user's session.
    known: BTreeSet<Shown>,
}

impl Pictures {
    /// Whether one of those that are `shown` is the session's. `fronts` are
    /// the VTs in front just before and just after that was looked up.
    fn tell(&mut self, fronts: (u32, u32), shown: &[Shown]) -> bool {
        match fronts {
            (before, _) if before == self.vt => shown.iter().any(|picture| !self.known.contains(picture)),
            // It may be one or the other's.
            (_, after) if after == self.vt => false,
            _ => {
                self.known.extend(shown);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: u64 = 6;

    fn pictures() -> Pictures {
        Pictures { vt: 2, known: BTreeSet::new() }
    }

    #[test]
    fn the_first_picture_that_is_new_is_the_sessions() {
        let mut pictures = pictures();
        let (splash, desktop) = ((CARD, 40), (CARD, 41));
        assert!(!pictures.tell((1, 1), &[splash]));
        assert!(!pictures.tell((2, 2), &[splash]), "it stays until there is another one");
        assert!(!pictures.tell((2, 2), &[]), "the monitor is dark");
        assert!(pictures.tell((2, 2), &[desktop]));
        // One monitor after the other.
        assert!(pictures.tell((2, 2), &[splash, (CARD + 1, 40)]));
    }

    #[test]
    fn another_session_is_not_mistaken_for_it() {
        let mut pictures = pictures();
        assert!(!pictures.tell((1, 1), &[]));
        // Somebody looks at what is on VT 3 while this one starts.
        assert!(!pictures.tell((3, 3), &[(CARD, 50)]));
        assert!(!pictures.tell((3, 3), &[(CARD, 51)]));
        assert!(!pictures.tell((2, 2), &[(CARD, 51)]));
        assert!(pictures.tell((2, 2), &[(CARD, 52)]));
    }

    #[test]
    fn a_look_that_takes_too_long_proves_nothing() {
        let mut pictures = pictures();
        // The greeter was stopped in between. This is the session's.
        assert!(!pictures.tell((1, 2), &[(CARD, 41)]));
        assert!(pictures.tell((2, 2), &[(CARD, 41)]));
    }
}
