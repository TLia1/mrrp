//! Starting processes, and giving up root in them.
//!
//! A program that Mrrp starts gets its socket as descriptor 3 and nothing
//! else that it was not meant to have.

use std::ffi::{CString, c_int};
use std::fmt;
use std::fs;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};

use mrrp_core::control::Memory;
use rustix::io::{Errno, FdFlags, fcntl_dupfd_cloexec, fcntl_getfd, fcntl_setfd};
use rustix::process::{DumpableBehavior, Pid, PidfdFlags, Signal};

use crate::socket::Socket;
use crate::user::User;
use crate::vt::Vt;
use crate::{journal, signals};

/// Where a program that Mrrp starts finds its socket.
const SOCKET_FD: RawFd = 3;

/// The program that is running, also after its file was replaced.
pub const THIS_PROGRAM: &str = "/proc/self/exe";

/// Gives the program `socket` as its descriptor 3.
pub fn pass_socket(command: &mut Command, socket: Socket) -> io::Result<()> {
    // Not below 3, and so either 3 itself or proof that 3 is taken. The
    // standard library then cannot have put a descriptor of its own there
    // when the child overwrites it.
    let socket = fcntl_dupfd_cloexec(OwnedFd::from(socket), SOCKET_FD)?;
    let hand_over = move || {
        if socket.as_raw_fd() == SOCKET_FD {
            // Copying a descriptor to itself would leave close-on-exec set.
            return Ok(fcntl_setfd(&socket, FdFlags::empty())?);
        }
        // SAFETY: it only changes the child's table, and the child becomes
        // another program next.
        check(unsafe { libc::dup2(socket.as_raw_fd(), SOCKET_FD) })
    };
    // SAFETY: the closure makes one system call and allocates nothing.
    unsafe { command.pre_exec(hand_over) };
    Ok(())
}

/// The socket this program was started with. Works once.
pub fn inherited_socket() -> io::Result<Socket> {
    static TAKEN: AtomicBool = AtomicBool::new(false);
    if TAKEN.swap(true, Ordering::Relaxed) {
        return Err(io::Error::other("the socket was already taken"));
    }
    // SAFETY: it is only borrowed to find out whether it is open.
    let fd = unsafe { BorrowedFd::borrow_raw(SOCKET_FD) };
    let flags = fcntl_getfd(fd).map_err(|_| io::Error::other("descriptor 3 is not open"))?;
    // A descriptor that this process opened itself has close-on-exec, like
    // all of Rust's. One that was passed on purpose does not.
    if flags.contains(FdFlags::CLOEXEC) {
        return Err(io::Error::other("descriptor 3 was not passed to this program"));
    }
    fcntl_setfd(fd, FdFlags::CLOEXEC)?;
    // SAFETY: it is open, whoever started this program meant it for this,
    // and `TAKEN` makes sure that it gets one owner only.
    Ok(unsafe { OwnedFd::from_raw_fd(SOCKET_FD) }.into())
}

/// What a program that Mrrp starts for a user gets.
#[derive(Debug, Clone, Copy)]
pub struct Setup<'a> {
    pub user: &'a User,
    /// Whether the user may be root. Otherwise that is an error.
    pub allow_root: bool,
    pub terminal: &'a Vt,
    /// The name in the journal that its errors go to.
    pub log_name: &'static str,
    /// Its output goes there too.
    pub output_too: bool,
}

/// Starts a program as a user, as the leader of a session of its own.
///
/// The caller sets up the groups first ([`take_groups`]): the program
/// inherits them.
pub fn spawn_as(mut command: Command, setup: Setup<'_>) -> io::Result<Child> {
    let Setup { user, allow_root, terminal, log_name, output_too } = setup;
    let (uid, gid, home) = (user.uid, user.gid, user.home.clone());
    if (uid == 0 || gid == 0) && !allow_root {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing to start a session as root"));
    }
    let terminal = terminal.try_clone()?;
    let set_up = move || {
        rustix::process::setsid()?;
        // SAFETY: TIOCSCTTY takes a number. 1 takes the terminal away from
        // a session that still has it.
        check(unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSCTTY, 1) })?;
        become_user(uid, gid)?;
        // From here on as the user, whose home may be out of root's reach.
        if std::env::set_current_dir(&home).is_err() {
            std::env::set_current_dir("/")?;
        }
        // Without a journal the output stays where the caller sent it.
        if let Ok(journal) = journal::stream(log_name) {
            rustix::stdio::dup2_stderr(&journal)?;
            if output_too {
                rustix::stdio::dup2_stdout(&journal)?;
            }
        }
        signals::reset()
    };
    // SAFETY: the child is the only thread of its process, and Mrrp's
    // processes have one thread when they fork. It allocates, which glibc
    // allows after a fork.
    unsafe { command.pre_exec(set_up) };
    command.spawn()
}

/// Starts the program with the signals it expects, whichever ones this
/// process has blocked.
pub fn reset_signals(command: &mut Command) {
    // SAFETY: the function only makes calls that are allowed after a fork.
    unsafe { command.pre_exec(signals::reset) };
}

/// Kills the program when this process ends, however that comes about.
pub fn end_together(command: &mut Command) {
    let parent = rustix::process::getpid();
    let tie = move || {
        rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
        // It may have ended just now.
        if rustix::process::getppid() == Some(parent) { Ok(()) } else { Err(Errno::SRCH.into()) }
    };
    // SAFETY: the closure makes two system calls and allocates nothing.
    unsafe { command.pre_exec(tie) };
}

/// Gives this process the groups that the user database lists for `user`.
/// PAM modules may add more afterwards.
pub fn take_groups(user: &User) -> io::Result<()> {
    let name = CString::new(user.name.as_str()).map_err(io::Error::other)?;
    // SAFETY: the name is a C string.
    check(unsafe { libc::initgroups(name.as_ptr(), user.gid) })
}

/// Becomes the user for good. The groups are the caller's, already set.
fn become_user(uid: u32, gid: u32) -> io::Result<()> {
    // The group first: afterwards there is no right left to change it.
    // SAFETY: takes numbers only.
    check(unsafe { libc::setresgid(gid, gid, gid) })?;
    // SAFETY: as above.
    check(unsafe { libc::setresuid(uid, uid, uid) })?;
    if uid == 0 {
        return Ok(());
    }
    // SAFETY: as above.
    let root_again = unsafe { libc::setuid(0) };
    // SAFETY: as above.
    let root_group_again = unsafe { libc::setgid(0) };
    // Whoever has root's group as their own may keep it.
    if root_again == 0 || (root_group_again == 0 && gid != 0) {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(())
}

/// No core dump of this process, and nobody but root may look into it. For
/// those that handle passwords. Lasts until it starts another program.
pub fn forbid_core_dumps() -> io::Result<()> {
    Ok(rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?)
}

/// The name that `ps` and the journal show. Without it, a program started
/// through [`THIS_PROGRAM`] is called `exe`.
pub fn set_name(name: &str) -> io::Result<()> {
    let name = CString::new(name).map_err(io::Error::other)?;
    Ok(rustix::thread::set_name(&name)?)
}

/// Ends the process on the spot. Nothing is cleaned up, so PAM modules get
/// no chance to take it for a failed login.
pub fn exit_now(code: c_int) -> ! {
    // SAFETY: never returns, and runs no code of this process.
    unsafe { libc::_exit(code) }
}

/// Returns memory that the allocator keeps for later to the kernel.
pub fn release_memory() {
    // SAFETY: changes nothing that is allocated.
    unsafe { libc::malloc_trim(0) };
}

/// A descriptor that becomes readable when the process has ended.
pub fn pidfd(child: &Child) -> io::Result<OwnedFd> {
    Ok(rustix::process::pidfd_open(pid(child)?, PidfdFlags::empty())?)
}

/// Asks a child that has not been waited for to end.
pub fn terminate(child: &Child) -> io::Result<()> {
    match rustix::process::kill_process(pid(child)?, Signal::TERM) {
        Err(Errno::SRCH) | Ok(()) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Kills the process that a [`pidfd`] is about, which need not be a child.
pub fn kill(pidfd: impl AsFd) -> io::Result<()> {
    match rustix::process::pidfd_send_signal(pidfd, Signal::KILL) {
        Err(Errno::SRCH) | Ok(()) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The number of that process. None if it has ended.
pub fn id_of(pidfd: impl AsFd) -> Option<u32> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_fd().as_raw_fd())).ok()?;
    // It says -1 about one that is gone.
    info.lines().find_map(|line| line.strip_prefix("Pid:"))?.trim().parse().ok()
}

/// How much memory a process has.
pub fn memory_of(id: u32) -> io::Result<Memory> {
    let text = fs::read_to_string(format!("/proc/{id}/smaps_rollup"))?;
    Memory::parse(&text).ok_or_else(|| io::Error::other("the kernel says nothing about its memory"))
}

fn pid(child: &Child) -> io::Result<Pid> {
    let number = i32::try_from(child.id()).map_err(io::Error::other)?;
    Pid::from_raw(number).ok_or_else(|| io::Error::other("not a process"))
}

/// How a process ended, for a person: `exit status 3`, `signal 11 (SIGSEGV)`.
#[derive(Debug, Clone, Copy)]
pub struct Ending(pub ExitStatus);

impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.0.code(), self.0.signal()) {
            (Some(code), _) => write!(f, "exit status {code}"),
            (None, Some(signal)) => match signals::name(signal) {
                Some(name) => write!(f, "signal {signal} ({name})"),
                None => write!(f, "signal {signal}"),
            },
            (None, None) => write!(f, "{}", self.0),
        }
    }
}

/// Whether PAM has rules for `service`. Without them libpam silently uses
/// those of `other`, which refuse everyone.
pub fn has_pam_rules(service: &str) -> bool {
    ["/etc/pam.d", "/usr/lib/pam.d"].iter().any(|dir| Path::new(dir).join(service).exists())
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::Incoming;

    #[test]
    fn the_socket_arrives_as_descriptor_3() {
        let (ours, theirs) = Socket::pair().unwrap();
        let mut command = Command::new("/bin/sh");
        // Bash, dash and busybox all write one message per printf.
        command.args(["-c", "printf hello >&3"]);
        pass_socket(&mut command, theirs).unwrap();
        assert!(command.status().unwrap().success());
        drop(command);
        let mut buffer = [0; 16];
        assert!(matches!(ours.receive(&mut buffer).unwrap(), Incoming::Message(5, None)));
        assert!(matches!(ours.receive(&mut buffer).unwrap(), Incoming::Closed));
    }

    #[test]
    fn a_pidfd_knows_its_process() {
        let mut child = Command::new("/bin/sh").args(["-c", "read line"]).stdin(std::process::Stdio::piped()).spawn();
        let child = child.as_mut().unwrap();
        let pidfd = pidfd(child).unwrap();
        assert_eq!(id_of(&pidfd), Some(child.id()));
        kill(&pidfd).unwrap();
        assert_eq!(Ending(child.wait().unwrap()).to_string(), "signal 9 (SIGKILL)");
        assert_eq!(id_of(&pidfd), None);
        kill(&pidfd).unwrap();
    }

    #[test]
    fn the_memory_of_a_process_can_be_read() {
        let memory = memory_of(std::process::id()).unwrap();
        assert!(memory.private > 0 && memory.private <= memory.rss && memory.pss <= memory.rss, "{memory:?}");
    }

    #[test]
    fn endings_are_readable() {
        assert_eq!(Ending(ExitStatus::from_raw(3 << 8)).to_string(), "exit status 3");
        assert_eq!(Ending(ExitStatus::from_raw(11)).to_string(), "signal 11 (SIGSEGV)");
    }
}
