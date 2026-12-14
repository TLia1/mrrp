//! What the login screen gives up before it loads a theme
//! (docs/design/security.md, "The greeter's sandbox").
//!
//! A theme is no program, but Slint, the fonts and the decoders of pictures
//! are a lot of code, and they read what others have made.

use std::path::Path;

use landlock::{
    ABI, Access, AccessFs, AccessNet, BitFlags, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus,
    Scope, path_beneath_rules,
};
use mrrp_sys::filter::{self, Call};
use mrrp_sys::log;

/// Where prepared pictures are kept. Nothing else can be written to.
pub const CACHE: &str = "/var/cache/mrrp";

/// What is read later: libraries and locales, themes, fonts, keyboard
/// tables, cursors, libinput's quirks, the time zone, and the devices that
/// are plugged in.
const READABLE: [&str; 14] = [
    "/etc/X11",
    "/etc/fonts",
    "/etc/ld.so.cache",
    "/etc/libinput",
    "/etc/localtime",
    "/etc/xkb",
    "/run/udev",
    "/sys",
    "/usr/lib",
    "/usr/lib64",
    "/usr/local/share",
    "/usr/share",
    "/var/cache/fontconfig",
    "/var/lib/mrrp/.local/share/fonts",
];

/// The system calls that it still makes, or that the libraries may make on
/// another computer. What is missing matters more: starting a program,
/// connecting to anything, looking into other processes, mounting, and all
/// that only root may do.
const CALLS: &[Call] = &[
    // Memory.
    Call::any(libc::SYS_brk),
    Call::any(libc::SYS_madvise),
    Call::any(libc::SYS_membarrier),
    Call::any(libc::SYS_memfd_create),
    Call::any(libc::SYS_mmap),
    Call::any(libc::SYS_mprotect),
    Call::any(libc::SYS_mremap),
    Call::any(libc::SYS_munmap),
    // Files. Which ones is landlock's business.
    Call::any(libc::SYS_close),
    Call::any(libc::SYS_close_range),
    Call::any(libc::SYS_dup),
    Call::any(libc::SYS_dup3),
    Call::any(libc::SYS_faccessat),
    Call::any(libc::SYS_faccessat2),
    Call::any(libc::SYS_fadvise64),
    Call::any(libc::SYS_fallocate),
    Call::any(libc::SYS_fcntl),
    Call::any(libc::SYS_fdatasync),
    Call::any(libc::SYS_flock),
    Call::any(libc::SYS_fstat),
    Call::any(libc::SYS_fstatfs),
    Call::any(libc::SYS_fsync),
    Call::any(libc::SYS_ftruncate),
    Call::any(libc::SYS_getcwd),
    Call::any(libc::SYS_getdents64),
    Call::any(libc::SYS_ioctl),
    Call::any(libc::SYS_lseek),
    Call::any(libc::SYS_name_to_handle_at),
    Call::any(libc::SYS_newfstatat),
    Call::any(libc::SYS_openat),
    Call::any(libc::SYS_openat2),
    Call::any(libc::SYS_pipe2),
    Call::any(libc::SYS_pread64),
    Call::any(libc::SYS_preadv),
    Call::any(libc::SYS_pwrite64),
    Call::any(libc::SYS_pwritev),
    Call::any(libc::SYS_read),
    Call::any(libc::SYS_readlinkat),
    Call::any(libc::SYS_readv),
    Call::any(libc::SYS_renameat2),
    Call::any(libc::SYS_statfs),
    Call::any(libc::SYS_statx),
    Call::any(libc::SYS_unlinkat),
    Call::any(libc::SYS_write),
    Call::any(libc::SYS_writev),
    // Waiting.
    Call::any(libc::SYS_clock_nanosleep),
    Call::any(libc::SYS_epoll_create1),
    Call::any(libc::SYS_epoll_ctl),
    Call::any(libc::SYS_epoll_pwait),
    Call::any(libc::SYS_epoll_pwait2),
    Call::any(libc::SYS_eventfd2),
    Call::any(libc::SYS_nanosleep),
    Call::any(libc::SYS_ppoll),
    Call::any(libc::SYS_pselect6),
    Call::any(libc::SYS_timerfd_create),
    Call::any(libc::SYS_timerfd_gettime),
    Call::any(libc::SYS_timerfd_settime),
    // The sockets it has: the daemon's, the worker's and the one to logind.
    Call::any(libc::SYS_getpeername),
    Call::any(libc::SYS_getsockname),
    Call::any(libc::SYS_getsockopt),
    Call::any(libc::SYS_recvfrom),
    Call::any(libc::SYS_recvmsg),
    Call::any(libc::SYS_sendmsg),
    Call::any(libc::SYS_sendto),
    Call::any(libc::SYS_setsockopt),
    Call::any(libc::SYS_shutdown),
    // New ones only to hear from udev which devices come and go.
    Call::only(libc::SYS_socket, &[(0, libc::AF_NETLINK as u32), (2, libc::NETLINK_KOBJECT_UEVENT as u32)]),
    Call::any(libc::SYS_bind),
    // Threads and signals. Without `execve` another process can only be one
    // more of this one.
    Call::any(libc::SYS_clone),
    Call::any(libc::SYS_clone3),
    Call::any(libc::SYS_exit),
    Call::any(libc::SYS_exit_group),
    Call::any(libc::SYS_futex),
    Call::only(libc::SYS_prctl, &[(0, libc::PR_SET_NAME as u32)]),
    Call::only(libc::SYS_prctl, &[(0, libc::PR_SET_VMA as u32)]),
    Call::any(libc::SYS_restart_syscall),
    Call::any(libc::SYS_rseq),
    Call::any(libc::SYS_rt_sigaction),
    Call::any(libc::SYS_rt_sigprocmask),
    Call::any(libc::SYS_rt_sigreturn),
    Call::any(libc::SYS_sched_getaffinity),
    Call::any(libc::SYS_sched_yield),
    Call::any(libc::SYS_set_robust_list),
    Call::any(libc::SYS_sigaltstack),
    Call::any(libc::SYS_tgkill),
    // What it may know about itself and the computer.
    Call::any(libc::SYS_clock_getres),
    Call::any(libc::SYS_clock_gettime),
    Call::any(libc::SYS_getegid),
    Call::any(libc::SYS_geteuid),
    Call::any(libc::SYS_getgid),
    Call::any(libc::SYS_getpid),
    Call::any(libc::SYS_getppid),
    Call::any(libc::SYS_getrandom),
    Call::any(libc::SYS_getrusage),
    Call::only(libc::SYS_prctl, &[(0, PR_GET_AUXV)]),
    Call::any(libc::SYS_gettid),
    Call::any(libc::SYS_gettimeofday),
    Call::any(libc::SYS_getuid),
    Call::any(libc::SYS_sysinfo),
    Call::any(libc::SYS_uname),
    // To ask for its own limits, not to change another's.
    Call::only(libc::SYS_prlimit64, &[(0, 0)]),
];

/// What the kernel told this program when it started, such as the size of a
/// page. `libc` has no name for it yet.
const PR_GET_AUXV: u32 = 0x4155_5856;

/// The older names that some of these have on PCs.
#[cfg(target_arch = "x86_64")]
const OLD_CALLS: &[Call] = &[
    Call::any(libc::SYS_access),
    Call::any(libc::SYS_dup2),
    Call::any(libc::SYS_epoll_create),
    Call::any(libc::SYS_epoll_wait),
    Call::any(libc::SYS_eventfd),
    Call::any(libc::SYS_getrlimit),
    Call::any(libc::SYS_lstat),
    Call::any(libc::SYS_open),
    Call::any(libc::SYS_pipe),
    Call::any(libc::SYS_poll),
    Call::any(libc::SYS_readlink),
    Call::any(libc::SYS_rename),
    Call::any(libc::SYS_select),
    Call::any(libc::SYS_stat),
    Call::any(libc::SYS_time),
    Call::any(libc::SYS_unlink),
];
#[cfg(not(target_arch = "x86_64"))]
const OLD_CALLS: &[Call] = &[];

/// The newest kernel features that this asks for. An older kernel leaves out
/// what it does not know.
const NEWEST: ABI = ABI::V9;

/// Gives up the rest, for this thread and all that it starts from now on.
/// Whoever cannot be locked in shows the login screen all the same: that is
/// worth more.
pub fn enter(theme: Option<&Path>) {
    match restrict(theme) {
        Ok(RulesetStatus::FullyEnforced) => {}
        Ok(RulesetStatus::PartiallyEnforced) => log!("this kernel knows only a part of the sandbox"),
        Ok(RulesetStatus::NotEnforced) => log!("this kernel has no landlock, so there is no sandbox"),
        Err(e) => log!("there is no sandbox: {e}"),
    }
    // After landlock, which needs calls that are not on the list.
    if let Err(e) = filter::allow_only(&[CALLS, OLD_CALLS].concat()) {
        log!("the sandbox does not cover system calls: {e}");
    }
}

fn restrict(theme: Option<&Path>) -> Result<RulesetStatus, RulesetError> {
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    // To keep pictures, and to throw away a draft.
    let keep: BitFlags<AccessFs> =
        read | AccessFs::WriteFile | AccessFs::Truncate | AccessFs::MakeReg | AccessFs::RemoveFile;
    let readable = READABLE.iter().map(Path::new).chain(theme);
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(NEWEST))?
        .handle_access(AccessNet::from_all(NEWEST))?
        .scope(Scope::from_all(NEWEST))?
        .create()?
        .add_rules(path_beneath_rules(readable, read))?
        .add_rules(path_beneath_rules([CACHE], keep))?
        // Also keeps setuid programs from giving anything back.
        .restrict_self()?;
    Ok(status.ruleset)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::UnixDatagram;
    use std::process::Command;
    use std::thread;

    use super::*;

    /// In a thread of its own, since there is no way back.
    #[test]
    fn there_is_no_way_out() {
        let theme = std::env::temp_dir().join(format!("mrrp-sandbox-{}", std::process::id()));
        fs::create_dir_all(&theme).unwrap();
        fs::write(theme.join("theme.slint"), "x").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let folder = theme.clone();
        let inside = thread::spawn(move || {
            let status = restrict(Some(&folder)).unwrap();
            if status == RulesetStatus::NotEnforced {
                eprintln!("this kernel has no landlock, so nothing is tested");
                return;
            }
            assert_eq!(fs::read_to_string(folder.join("theme.slint")).unwrap(), "x");
            assert!(fs::read_dir("/usr/share").unwrap().count() > 0);
            for file in ["/etc/passwd", "/proc/self/environ", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")] {
                assert!(fs::read(file).is_err(), "{file} can be read");
            }
            for folder in ["/", "/home", "/etc"] {
                assert!(fs::read_dir(folder).is_err(), "{folder} can be listed");
            }
            assert!(fs::write(folder.join("theme.slint"), "y").is_err(), "the theme can be changed");
            assert!(fs::write("/tmp/mrrp-sandbox", "y").is_err(), "a file can be written");
            assert!(Command::new("/usr/bin/true").status().is_err(), "a program can be started");
            // Kernels since 6.7 know about networks.
            if status == RulesetStatus::FullyEnforced {
                assert!(TcpStream::connect(address).is_err(), "there is a network");
                assert!(TcpListener::bind("127.0.0.1:0").is_err(), "it can be a server");
            }
        });
        inside.join().unwrap();
        fs::remove_dir_all(theme).unwrap();
    }

    /// Landlock lets some of these through, and more on older kernels.
    #[test]
    fn what_a_login_screen_never_does_is_impossible() {
        let inside = thread::spawn(|| {
            filter::allow_only(&[CALLS, OLD_CALLS].concat()).unwrap();
            let refused = Some(libc::ENOSYS);
            assert_eq!(Command::new("/usr/bin/true").status().unwrap_err().raw_os_error(), refused);
            assert_eq!(UnixDatagram::unbound().unwrap_err().raw_os_error(), refused);
            assert_eq!(TcpListener::bind("127.0.0.1:0").unwrap_err().raw_os_error(), refused);
            // What it does do.
            assert!(fs::read_dir("/usr/share").unwrap().count() > 0);
            assert_eq!(thread::spawn(|| 1).join().unwrap(), 1);
            crate::cards::Watch::new().unwrap();
        });
        inside.join().unwrap();
    }
}
