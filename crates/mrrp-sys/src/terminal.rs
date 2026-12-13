//! What a login screen needs to know of its terminal.

use std::io;
use std::os::fd::{AsFd, AsRawFd};

use rustix::termios::{InputModes, LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};

/// From `<linux/kd.h>`.
const KDGKBLED: libc::c_ulong = 0x4B64;
const K_NUMLOCK: u8 = 0x02;

/// Keys arrive one by one and are not shown, and none of them sends a
/// signal. What was typed before is thrown away. Output works as before.
pub fn read_keys(terminal: impl AsFd) -> io::Result<()> {
    let mut modes = tcgetattr(&terminal)?;
    modes.local_modes.remove(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN);
    modes.input_modes.remove(InputModes::IXON);
    modes.special_codes[SpecialCodeIndex::VMIN] = 1;
    modes.special_codes[SpecialCodeIndex::VTIME] = 0;
    Ok(tcsetattr(&terminal, OptionalActions::Flush, &modes)?)
}

/// Whether Num Lock is on in the kernel's opinion. A PC's firmware tells it
/// when the computer starts.
pub fn num_lock(terminal: impl AsFd) -> io::Result<bool> {
    let mut locks: u8 = 0;
    // SAFETY: this request writes one byte, into `locks`.
    let result = unsafe { libc::ioctl(terminal.as_fd().as_raw_fd(), KDGKBLED, &raw mut locks) };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(locks & K_NUMLOCK != 0) }
}
