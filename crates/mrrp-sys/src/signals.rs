//! Signals as something to read, instead of something that interrupts.

use std::ffi::c_int;
use std::fs::File;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::time::Instant;

use rustix::event::PollFlags;

/// `SIGTERM`.
pub const TERMINATE: c_int = libc::SIGTERM;
/// `SIGHUP`. systemd sends it along with `SIGTERM` when it ends a session.
pub const HANG_UP: c_int = libc::SIGHUP;
/// `SIGINT`.
pub const INTERRUPT: c_int = libc::SIGINT;
/// `SIGCHLD`.
pub const CHILD: c_int = libc::SIGCHLD;

/// The two that a VT's owner uses for [`Switching::Process`](crate::vt::Switching),
/// `release` and `acquire`. Real-time signals, so nothing else sends them.
pub fn for_vt() -> (c_int, c_int) {
    (libc::SIGRTMIN(), libc::SIGRTMIN() + 1)
}

/// A `signalfd(2)` for a set of signals.
#[derive(Debug)]
pub struct Signals {
    file: File,
}

impl Signals {
    /// Blocks `signals` in this thread and opens a descriptor to read them from.
    ///
    /// Call it before starting any thread: threads inherit the blocked set,
    /// and a signal goes to whichever thread does not block it. So do child
    /// processes, which must unblock everything before `exec`.
    pub fn block(signals: &[c_int]) -> io::Result<Self> {
        let set = set_of(signals)?;
        // SAFETY: `set` is initialised, and a null old set is allowed.
        let error = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        // SAFETY: `set` is initialised; -1 asks for a new descriptor.
        let fd = unsafe { libc::signalfd(-1, &raw const set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the kernel just returned `fd`, and nothing else owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { file: fd.into() })
    }

    /// The next signal, or `None` if none has arrived by `deadline`.
    /// Without a deadline it waits forever.
    pub fn next(&self, deadline: Option<Instant>) -> io::Result<Option<c_int>> {
        if !crate::wait::until(&self.file, PollFlags::IN, deadline)? {
            return Ok(None);
        }
        let mut info = [0; size_of::<libc::signalfd_siginfo>()];
        (&self.file).read_exact(&mut info)?;
        // `ssi_signo`, an unsigned 32-bit number, comes first.
        let [a, b, c, d, ..] = info;
        c_int::try_from(u32::from_ne_bytes([a, b, c, d])).map(Some).map_err(io::Error::other)
    }
}

/// From now on, whatever this process forks starts with [`reset`] signals.
///
/// A PAM module may start a program of its own, such as the GNOME keyring's
/// daemon. With the worker's signals blocked, that would never hear of a
/// `SIGTERM`, and hold up every shutdown.
pub fn reset_in_children() -> io::Result<()> {
    extern "C" fn in_child() {
        // There is nobody to tell in the middle of someone else's fork.
        let _ = reset();
    }
    // SAFETY: the function only makes calls that are allowed after a fork.
    match unsafe { libc::pthread_atfork(None, None, Some(in_child)) } {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// Gives a child the signals a program expects at its start: none blocked,
/// and `SIGPIPE`, which Rust's runtime ignores, back to ending the process.
pub(crate) fn reset() -> io::Result<()> {
    // SAFETY: the default action runs no code of this process.
    if unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) } == libc::SIG_ERR {
        return Err(io::Error::last_os_error());
    }
    let none = set_of(&[])?;
    // SAFETY: `none` is initialised, and a null old set is allowed.
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &raw const none, std::ptr::null_mut()) } {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// `SIGSEGV` for 11: those that a program dies of.
pub(crate) fn name(signal: c_int) -> Option<&'static str> {
    Some(match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGTERM => "SIGTERM",
        libc::SIGSYS => "SIGSYS",
        _ => return None,
    })
}

impl AsFd for Signals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

fn set_of(signals: &[c_int]) -> io::Result<libc::sigset_t> {
    let mut set = MaybeUninit::uninit();
    // SAFETY: `set` has room for the set that is written there.
    unsafe { libc::sigemptyset(set.as_mut_ptr()) };
    // SAFETY: `sigemptyset` has just initialised it, and cannot fail.
    let mut set = unsafe { set.assume_init() };
    for &signal in signals {
        // SAFETY: `set` is initialised; a wrong number is reported as an error.
        if unsafe { libc::sigaddset(&raw mut set, signal) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn reads_what_was_raised() {
        // Real-time signals are queued in order of their number.
        let (first, second) = (libc::SIGRTMIN(), libc::SIGRTMIN() + 1);
        let signals = Signals::block(&[first, second]).unwrap();
        let soon = || Some(Instant::now() + Duration::from_millis(20));
        assert_eq!(signals.next(soon()).unwrap(), None);
        for signal in [second, first] {
            // SAFETY: the signal is blocked in this thread, the one it is sent to.
            assert_eq!(unsafe { libc::raise(signal) }, 0);
        }
        assert_eq!(signals.next(soon()).unwrap(), Some(first));
        assert_eq!(signals.next(soon()).unwrap(), Some(second));
        assert_eq!(signals.next(soon()).unwrap(), None);
    }

    #[test]
    fn refuses_a_number_that_is_no_signal() {
        assert!(Signals::block(&[4096]).is_err());
    }
}
