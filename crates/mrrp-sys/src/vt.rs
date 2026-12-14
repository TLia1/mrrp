//! Virtual terminals: who draws, who is asked before a switch, and which
//! one is in front.
//!
//! The rules these functions are used by are in docs/design/handoff.md,
//! "Rules". The one to keep in mind here: setting the switching mode of a VT
//! silently cancels a switch away from it that is waiting for an answer.

use std::ffi::{c_int, c_ulong};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::time::{Duration, Instant};

use rustix::event::PollFlags;

// linux/vt.h and linux/kd.h. They have had these values since the beginning.
const VT_OPENQRY: c_ulong = 0x5600;
const VT_GETMODE: c_ulong = 0x5601;
const VT_SETMODE: c_ulong = 0x5602;
const VT_RELDISP: c_ulong = 0x5605;
const VT_ACTIVATE: c_ulong = 0x5606;
const KDSETMODE: c_ulong = 0x4B3A;
const KDGETMODE: c_ulong = 0x4B3B;

const VT_AUTO: u8 = 0;
const VT_PROCESS: u8 = 1;
const VT_ACKACQ: c_int = 2;
const KD_TEXT: c_int = 0;
const KD_GRAPHICS: c_int = 1;

/// How long a requested switch may take before it is requested again.
pub const ASK_AGAIN: Duration = Duration::from_millis(50);

/// `struct vt_mode`.
#[repr(C)]
struct VtMode {
    mode: u8,
    waitv: u8,
    relsig: i16,
    acqsig: i16,
    frsig: i16,
}

/// What a VT shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// The kernel's text console.
    Text,
    /// Nothing from the kernel: a program draws.
    Graphics,
}

/// Who decides about switching away from a VT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switching {
    /// The kernel, at once. A VT in [`Display::Graphics`] then refuses
    /// every switch, without an error.
    Auto,
    /// The thread that sets this mode. The kernel sends it `release` before
    /// switching away and waits for [`Vt::allow_switch`] or
    /// [`Vt::refuse_switch`]; after switching here it sends `acquire`,
    /// answered with [`Vt::acknowledge`].
    Process { release: c_int, acquire: c_int },
}

/// An open virtual terminal. While it is open it counts as busy, so logind
/// starts no text login on it.
#[derive(Debug)]
pub struct Vt {
    file: File,
    number: u32,
}

impl Vt {
    /// Opens `/dev/tty<number>`, without making it the controlling terminal.
    pub fn open(number: u32) -> io::Result<Self> {
        let path = format!("/dev/tty{number}");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("opening {path}: {e}")))?;
        Ok(Self { file, number })
    }

    /// Opens `/dev/tty0`, for what concerns all VTs: [`Self::activate`] and
    /// [`Self::find_free`]. It stands for the VT that is in front at the
    /// time of each call, so do not change modes through it.
    pub fn console() -> io::Result<Self> {
        Self::open(0)
    }

    /// Another descriptor of the same VT, for a program's input or output.
    pub fn try_clone(&self) -> io::Result<OwnedFd> {
        self.file.as_fd().try_clone_to_owned()
    }

    /// The N of `/dev/ttyN`.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// A VT that nobody has open. Open it soon: until then it stays free.
    pub fn find_free(&self) -> io::Result<u32> {
        let mut number: c_int = -1;
        // SAFETY: VT_OPENQRY writes one int, which `number` has room for.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), VT_OPENQRY, &raw mut number) })?;
        u32::try_from(number).map_err(|_| io::Error::other("all virtual terminals are in use"))
    }

    pub fn set_display(&self, display: Display) -> io::Result<()> {
        let mode = match display {
            Display::Text => KD_TEXT,
            Display::Graphics => KD_GRAPHICS,
        };
        self.integer_ioctl(KDSETMODE, mode)
    }

    /// Sets who decides about leaving this VT. Cancels a switch away from it
    /// that is waiting for an answer.
    pub fn set_switching(&self, switching: Switching) -> io::Result<()> {
        let signal = |n: c_int| i16::try_from(n).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
        let mode = match switching {
            Switching::Auto => VtMode { mode: VT_AUTO, waitv: 0, relsig: 0, acqsig: 0, frsig: 0 },
            Switching::Process { release, acquire } => {
                VtMode { mode: VT_PROCESS, waitv: 0, relsig: signal(release)?, acqsig: signal(acquire)?, frsig: 0 }
            }
        };
        // SAFETY: VT_SETMODE reads one `struct vt_mode`, whose layout `VtMode` has.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), VT_SETMODE, &raw const mode) })
    }

    /// What this VT shows.
    pub fn display(&self) -> io::Result<Display> {
        let mut mode: c_int = KD_TEXT;
        // SAFETY: KDGETMODE writes one int, which `mode` has room for.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), KDGETMODE, &raw mut mode) })?;
        Ok(if mode == KD_TEXT { Display::Text } else { Display::Graphics })
    }

    /// Whether the kernel switches away from this VT without asking a
    /// process. With [`Display::Graphics`] that means: it does not switch at all.
    pub fn switches_by_itself(&self) -> io::Result<bool> {
        let mut mode = VtMode { mode: VT_AUTO, waitv: 0, relsig: 0, acqsig: 0, frsig: 0 };
        // SAFETY: VT_GETMODE writes one `struct vt_mode`, whose layout `VtMode` has.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), VT_GETMODE, &raw mut mode) })?;
        Ok(mode.mode == VT_AUTO)
    }

    /// Empties the text console, with what was scrolled out of it, and hides
    /// its cursor.
    pub fn blank(&self) -> io::Result<()> {
        (&self.file).write_all(b"\x1b[?25l\x1b[H\x1b[2J\x1b[3J")
    }

    /// Empties the text console and resets it, cursor included.
    pub fn reset_text(&self) -> io::Result<()> {
        (&self.file).write_all(b"\x1bc\x1b[3J")
    }

    /// Asks the kernel to bring a VT to the front, and returns before it has.
    /// The request can be lost: [`switch_to`] makes sure.
    pub fn activate(&self, target: u32) -> io::Result<()> {
        let target = c_int::try_from(target).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        self.integer_ioctl(VT_ACTIVATE, target)
    }

    /// Answers the `release` signal: the switch goes ahead. Fails with
    /// `InvalidInput` when no switch is waiting.
    pub fn allow_switch(&self) -> io::Result<()> {
        self.integer_ioctl(VT_RELDISP, 1)
    }

    /// Answers the `release` signal: this VT stays in front.
    pub fn refuse_switch(&self) -> io::Result<()> {
        self.integer_ioctl(VT_RELDISP, 0)
    }

    /// Answers the `acquire` signal.
    pub fn acknowledge(&self) -> io::Result<()> {
        self.integer_ioctl(VT_RELDISP, VT_ACKACQ)
    }

    fn integer_ioctl(&self, request: c_ulong, value: c_int) -> io::Result<()> {
        // SAFETY: this is private, and only called with requests that take a
        // number, so the kernel follows no pointer.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), request, c_ulong::from(value.cast_unsigned())) })
    }
}

impl AsFd for Vt {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// Tells which VT is in front, and when that changes: after each
/// [`Self::get`], `poll` and `epoll` report the next change as `POLLPRI`.
#[derive(Debug)]
pub struct ActiveVt {
    file: File,
}

impl ActiveVt {
    pub fn open() -> io::Result<Self> {
        Ok(Self { file: File::open("/sys/class/tty/tty0/active")? })
    }

    pub fn get(&self) -> io::Result<u32> {
        let mut name = [0; 16];
        let len = self.file.read_at(&mut name, 0)?;
        parse_active(&name[..len]).ok_or_else(|| {
            let name = String::from_utf8_lossy(&name[..len]);
            io::Error::new(io::ErrorKind::InvalidData, format!("unexpected active VT {name:?}"))
        })
    }

    /// Waits until `target` is in front. Returns whether it is at `deadline`.
    pub fn wait_for(&self, target: u32, deadline: Instant) -> io::Result<bool> {
        loop {
            if self.get()? == target {
                return Ok(true);
            }
            if !crate::wait::until(&self.file, PollFlags::PRI, Some(deadline))? {
                return Ok(self.get()? == target);
            }
        }
    }
}

impl AsFd for ActiveVt {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

#[derive(Debug)]
pub enum SwitchError {
    /// The VT did not come to the front in time, however often it was asked for.
    Stuck(u32),
    Io(io::Error),
}

impl fmt::Display for SwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stuck(target) => write!(f, "VT {target} did not come to the front"),
            Self::Io(e) => write!(f, "switching VTs: {e}"),
        }
    }
}

impl std::error::Error for SwitchError {}

impl From<io::Error> for SwitchError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Switches to a VT, asking again for as long as the kernel has not done it,
/// and gives up after `limit`.
///
/// Never `VT_WAITACTIVE`: it has no timeout, and waits forever for a switch
/// that was lost.
pub fn switch_to(console: &Vt, target: u32, limit: Duration) -> Result<(), SwitchError> {
    let active = ActiveVt::open()?;
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        console.activate(target)?;
        if active.wait_for(target, deadline.min(Instant::now() + ASK_AGAIN))? {
            return Ok(());
        }
    }
    Err(SwitchError::Stuck(target))
}

/// The number in `tty2\n`.
fn parse_active(text: &[u8]) -> Option<u32> {
    std::str::from_utf8(text).ok()?.trim_end().strip_prefix("tty")?.parse().ok()
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_mode_has_the_kernels_layout() {
        assert_eq!(size_of::<VtMode>(), 8);
        assert_eq!(std::mem::offset_of!(VtMode, relsig), 2);
        assert_eq!(std::mem::offset_of!(VtMode, acqsig), 4);
    }

    #[test]
    fn reads_the_active_vt() {
        assert_eq!(parse_active(b"tty2\n"), Some(2));
        assert_eq!(parse_active(b"tty63\n"), Some(63));
        assert_eq!(parse_active(b"ttyS0\n"), None);
        assert_eq!(parse_active(b""), None);
    }
}
