//! What systemd does for a service that it has started: it hears how that
//! is doing, and keeps descriptors for the process that comes after it
//! (`sd_notify(3)`, `sd_listen_fds(3)`).
//!
//! A program that systemd has not started has nobody to tell, and nothing
//! was kept for it.

use std::ffi::OsStr;
use std::io::{self, IoSlice};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{
    AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
    sendmsg_addr, socket_with,
};

use crate::log;

/// Where systemd listens. A `@` in front stands for a name that is in no
/// folder.
const ADDRESS: &str = "NOTIFY_SOCKET";

/// For whom there are descriptors, how many, and what they are called.
const KEPT: [&str; 3] = ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"];

/// The first of them.
const FIRST_FD: RawFd = 3;

/// Tells systemd how this service is doing.
pub fn notify(state: &str) {
    tell(state, None);
}

/// Gives systemd a copy of a socket. If the service ends, however that comes
/// about, the next process gets it from [`take_kept`]. systemd lets go of it
/// as soon as the other end is gone.
pub fn keep_socket(name: &str, socket: BorrowedFd<'_>) {
    tell(&format!("FDSTORE=1\nFDNAME={name}"), Some(socket));
}

/// The same for a pidfd. systemd keeps it until it is told to [`forget`] it:
/// whoever gets it wants to know that the process has ended.
pub fn keep_pidfd(name: &str, pidfd: BorrowedFd<'_>) {
    tell(&format!("FDSTORE=1\nFDPOLL=0\nFDNAME={name}"), Some(pidfd));
}

/// Nothing of this name is worth keeping any more.
pub fn forget(name: &str) {
    tell(&format!("FDSTOREREMOVE=1\nFDNAME={name}"), None);
}

fn tell(state: &str, descriptor: Option<BorrowedFd<'_>>) {
    let Some(address) = std::env::var_os(ADDRESS) else { return };
    if let Err(e) = send(&address, state, descriptor) {
        log!("telling systemd {state:?}: {e}");
    }
}

fn send(address: &OsStr, state: &str, descriptor: Option<BorrowedFd<'_>>) -> io::Result<()> {
    let address = match address.as_bytes() {
        [b'@', name @ ..] => SocketAddrUnix::new_abstract_name(name)?,
        path => SocketAddrUnix::new(path)?,
    };
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if let Some(fd) = descriptor.as_ref()
        && !control.push(SendAncillaryMessage::ScmRights(std::slice::from_ref(fd)))
    {
        return Err(io::Error::other("no room for the descriptor"));
    }
    let socket = socket_with(AddressFamily::UNIX, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
    sendmsg_addr(&socket, &address, &[IoSlice::new(state.as_bytes())], &mut control, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// What the process before this one had systemd keep, with the names. systemd
/// goes on keeping it. Works once.
pub fn take_kept() -> Vec<(String, OwnedFd)> {
    static TAKEN: AtomicBool = AtomicBool::new(false);
    if TAKEN.swap(true, Ordering::Relaxed) {
        return Vec::new();
    }
    let [pid, count, names] = KEPT.map(|name| std::env::var(name).unwrap_or_default());
    let numbered = (FIRST_FD..).zip(names_of(std::process::id(), &pid, &count, &names));
    let own = |(number, name): (RawFd, String)| {
        // It is not for the programs that this one starts.
        // SAFETY: it is only borrowed for this, which also says whether it is
        // open.
        if let Err(e) = fcntl_setfd(unsafe { BorrowedFd::borrow_raw(number) }, FdFlags::CLOEXEC) {
            log!("systemd has kept descriptor {number}, but it cannot be used: {e}");
            return None;
        }
        // SAFETY: it is open, systemd has passed it to this very process, and
        // nothing else in here knows its number. `TAKEN` makes sure that it
        // gets one owner only.
        Some((name, unsafe { OwnedFd::from_raw_fd(number) }))
    };
    numbered.filter_map(own).collect()
}

/// The names of the descriptors that were passed to the process `me`.
fn names_of(me: u32, pid: &str, count: &str, names: &str) -> Vec<String> {
    let count: usize = if pid == me.to_string() { count.parse().unwrap_or(0) } else { 0 };
    // One without a name is there all the same, and has to be closed.
    names.split(':').map(str::to_owned).chain(std::iter::repeat(String::new())).take(count).collect()
}

/// Keeps a program that this service starts from talking to systemd in the
/// service's name.
pub fn hide_from(command: &mut Command) {
    for name in KEPT {
        command.env_remove(name);
    }
    command.env_remove(ADDRESS);
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixDatagram;

    use super::*;
    use crate::socket::{Incoming, Socket};

    #[test]
    fn systemd_hears_the_state_and_gets_the_descriptor() {
        let path = std::env::temp_dir().join(format!("mrrp-notify-{}", std::process::id()));
        let systemd: Socket = OwnedFd::from(UnixDatagram::bind(&path).unwrap()).into();
        let (kept, sent) = Socket::pair().unwrap();
        send(path.as_os_str(), "FDSTORE=1", Some(sent.as_fd())).unwrap();
        drop(sent);
        let mut buffer = [0; 64];
        let Incoming::Message(9, Some(fd)) = systemd.receive(&mut buffer).unwrap() else { panic!("no descriptor") };
        assert_eq!(&buffer[..9], b"FDSTORE=1");
        Socket::from(fd).send(b"still there", None).unwrap();
        assert!(matches!(kept.receive(&mut buffer).unwrap(), Incoming::Message(11, None)));

        std::fs::remove_file(&path).unwrap();
        assert!(send(path.as_os_str(), "READY=1", None).is_err());
    }

    #[test]
    fn only_what_was_kept_for_this_process_is_taken() {
        assert_eq!(names_of(7, "7", "2", "session:desktop-3"), ["session", "desktop-3"]);
        // Older ones of systemd do not say the names.
        assert_eq!(names_of(7, "7", "2", "session"), ["session", ""]);
        assert!(names_of(7, "8", "2", "session:session").is_empty());
        assert!(names_of(7, "", "", "").is_empty());
        assert!(take_kept().is_empty());
    }
}
