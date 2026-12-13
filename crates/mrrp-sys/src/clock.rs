//! The time of day: as text, and as a reason to wake up.

use std::ffi::{CStr, CString};
use std::fmt;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr;
use std::time::{Duration, SystemTime};

use rustix::io::Errno;
use rustix::time::{
    ClockId, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, clock_gettime, timerfd_create,
    timerfd_settime,
};

/// The longest text that a format may lead to, in bytes.
const LONGEST: usize = 512;

/// Later than any computer runs: for a timer that only waits for its clock
/// to be set.
const NEVER: Duration = Duration::from_secs(7_000_000_000);

/// Zero would switch the timer off.
const LONG_AGO: Duration = Duration::from_secs(1);

/// How much the two clocks of [`slept`] may drift apart while being read.
const JITTER: Duration = Duration::from_millis(100);

/// Writes times as `strftime(3)` does, in the language of a locale.
pub struct Formatter {
    locale: libc::locale_t,
}

impl Formatter {
    /// `locale` is a name such as `fr_FR.UTF-8`. Without one, or if it is not
    /// installed, the names of days and months are English.
    pub fn new(locale: Option<&str>) -> io::Result<Self> {
        let wanted = locale.and_then(|name| CString::new(name).ok());
        let found = [wanted.as_deref(), Some(c"C.UTF-8"), Some(c"C")].into_iter().flatten().find_map(|name| {
            // SAFETY: the name ends with a zero, and the null pointer asks
            // for a new locale instead of a changed one.
            let locale = unsafe { libc::newlocale(libc::LC_TIME_MASK, name.as_ptr(), ptr::null_mut()) };
            (!locale.is_null()).then_some(locale)
        });
        found.map(|locale| Self { locale }).ok_or_else(io::Error::last_os_error)
    }

    /// Empty if the time or the format is impossible.
    pub fn format(&self, format: &str, time: SystemTime) -> String {
        let (Ok(format), Ok(since)) = (CString::new(format), time.duration_since(SystemTime::UNIX_EPOCH)) else {
            return String::new();
        };
        self.try_format(&format, since).unwrap_or_default()
    }

    fn try_format(&self, format: &CStr, since_epoch: Duration) -> Option<String> {
        let seconds = libc::time_t::try_from(since_epoch.as_secs()).ok()?;
        let mut broken_down = MaybeUninit::uninit();
        // SAFETY: both pointers are good for the call, and the result is only
        // looked at if it was filled in.
        if unsafe { libc::localtime_r(&raw const seconds, broken_down.as_mut_ptr()) }.is_null() {
            return None;
        }
        // SAFETY: it was filled in.
        let broken_down = unsafe { broken_down.assume_init() };
        let mut text = [0u8; LONGEST];
        // SAFETY: the function writes no more than it is told there is room
        // for, the format ends with a zero, and the locale lives in `self`.
        let len = unsafe {
            libc::strftime_l(text.as_mut_ptr().cast(), text.len(), format.as_ptr(), &raw const broken_down, self.locale)
        };
        // Other locales than UTF-8 ones are rare, and legible.
        Some(String::from_utf8_lossy(text.get(..len)?).into_owned())
    }

    /// When a text in this format changes next, if it goes by: every second
    /// or every minute.
    pub fn next_change(&self, formats: &[&str], now: SystemTime) -> SystemTime {
        // Two moments in one minute that only a format with seconds tells apart.
        let moments = [0, 1].map(|second| SystemTime::UNIX_EPOCH + Duration::from_secs(second));
        let differs = |format: &&str| self.format(format, moments[0]) != self.format(format, moments[1]);
        let step = if formats.iter().any(differs) { 1 } else { 60 };
        let since = now.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
        SystemTime::UNIX_EPOCH + Duration::from_secs((since / step + 1) * step)
    }
}

impl Drop for Formatter {
    fn drop(&mut self) {
        // SAFETY: it is this one's own, and nothing uses it any more.
        unsafe { libc::freelocale(self.locale) };
    }
}

impl fmt::Debug for Formatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Formatter")
    }
}

/// Rings at a time of day, and whenever the time of day jumps: because
/// somebody has set the clock, or because the computer was suspended.
#[derive(Debug)]
pub struct Alarm {
    timer: OwnedFd,
    /// How long the computer had been suspended in all, as last seen.
    slept: Duration,
    /// The time of day jumped while the alarm was being set.
    has_jumped: bool,
}

/// Why an [`Alarm`] rang.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ring {
    /// The time has come.
    Due,
    /// The clock was set. The alarm has to be set again.
    ClockSet,
    /// The computer was suspended. The alarm has to be set again.
    Resumed,
}

impl Alarm {
    pub fn new() -> io::Result<Self> {
        let timer = timerfd_create(TimerfdClockId::Realtime, TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK)?;
        let mut alarm = Self { timer, slept: slept(), has_jumped: false };
        alarm.set(None)?;
        Ok(alarm)
    }

    /// Rings at `time`. Without one, only when the time of day jumps.
    pub fn set(&mut self, time: Option<SystemTime>) -> io::Result<()> {
        if self.has_jumped {
            // It is about to ring for that, and has to be set again then.
            return Ok(());
        }
        let time = time.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok()).unwrap_or(NEVER);
        match self.start(time) {
            // This has taken the news away from `read`, so that has to hear
            // of it in another way: it rings at once.
            Err(Errno::CANCELED) => {
                self.has_jumped = true;
                match self.start(LONG_AGO) {
                    Err(Errno::CANCELED) | Ok(()) => Ok(()),
                    Err(e) => Err(e.into()),
                }
            }
            result => Ok(result?),
        }
    }

    fn start(&self, time: Duration) -> rustix::io::Result<()> {
        let spec = Itimerspec {
            it_interval: Timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: Timespec::try_from(time).map_err(|_| Errno::OVERFLOW)?,
        };
        timerfd_settime(&self.timer, TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET, &spec)?;
        Ok(())
    }

    /// Why it has rung. None if it has not.
    pub fn read(&mut self) -> io::Result<Option<Ring>> {
        let mut count = [0; 8];
        match rustix::io::read(&self.timer, &mut count) {
            Ok(_) if !self.has_jumped => Ok(Some(Ring::Due)),
            Ok(_) | Err(Errno::CANCELED) => Ok(Some(self.jump())),
            Err(Errno::AGAIN | Errno::INTR) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Why the time of day is suddenly another one.
    fn jump(&mut self) -> Ring {
        self.has_jumped = false;
        let before = std::mem::replace(&mut self.slept, slept());
        if self.slept > before + JITTER { Ring::Resumed } else { Ring::ClockSet }
    }
}

impl AsFd for Alarm {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.timer.as_fd()
    }
}

/// How long the computer has been suspended since it was started: one of the
/// two clocks goes on then.
fn slept() -> Duration {
    let read = |clock| Duration::try_from(clock_gettime(clock)).unwrap_or_default();
    let awake = read(ClockId::Monotonic);
    read(ClockId::Boottime).saturating_sub(awake)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn times_are_written_in_some_language() {
        for locale in [None, Some("C"), Some("xx_XX.UTF-8"), Some("nul\0l")] {
            let formatter = Formatter::new(locale).unwrap();
            // The middle of the month, whatever the time zone is.
            assert_eq!(formatter.format("%B %Y é", at(1_700_000_000)), "November 2023 é");
        }
        let formatter = Formatter::new(None).unwrap();
        assert_eq!(formatter.format("", at(0)), "");
        assert_eq!(formatter.format(&"%c".repeat(200), at(0)), "", "longer than any line");
    }

    #[test]
    fn the_clock_moves_when_its_text_does() {
        let formatter = Formatter::new(None).unwrap();
        assert_eq!(formatter.next_change(&["%H:%M", "%A %-d %B"], at(1_700_000_030)), at(1_700_000_040));
        assert_eq!(formatter.next_change(&["%H:%M"], at(1_700_000_040)), at(1_700_000_100));
        assert_eq!(formatter.next_change(&["%H:%M", "%T"], at(1_700_000_030)), at(1_700_000_031));
        assert_eq!(formatter.next_change(&[], at(0)), at(60));
    }

    #[test]
    fn a_jump_while_it_is_set_is_not_lost() {
        // What `set` leaves behind then. A test cannot set the clock.
        let mut alarm = Alarm::new().unwrap();
        alarm.has_jumped = true;
        alarm.start(LONG_AGO).unwrap();
        alarm.set(None).unwrap();
        assert_eq!(alarm.read().unwrap(), Some(Ring::ClockSet));
        assert_eq!(alarm.read().unwrap(), None);
    }

    #[test]
    fn the_alarm_rings_once() {
        let mut alarm = Alarm::new().unwrap();
        assert_eq!(alarm.read().unwrap(), None);
        alarm.set(Some(SystemTime::now() - Duration::from_secs(1))).unwrap();
        assert_eq!(alarm.read().unwrap(), Some(Ring::Due));
        assert_eq!(alarm.read().unwrap(), None);
    }
}
