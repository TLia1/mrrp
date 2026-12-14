//! A list of the system calls that a thread may still make: seccomp(2).
//!
//! What is not on the list fails with `ENOSYS`, as on a kernel that is too
//! old to have it. Libraries know how to live with that.

use std::io;
use std::mem::offset_of;

use libc::{c_long, seccomp_data, sock_filter, sock_fprog};

/// What the kernel calls this processor. System calls have other numbers on
/// each.
#[cfg(target_arch = "x86_64")]
const PROCESSOR: Option<u32> = Some(0xc000_003e);
#[cfg(target_arch = "aarch64")]
const PROCESSOR: Option<u32> = Some(0xc000_00b7);
#[cfg(target_arch = "riscv64")]
const PROCESSOR: Option<u32> = Some(0xc000_00f3);
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64")))]
const PROCESSOR: Option<u32> = None;

const LOAD: u32 = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
const IS: u32 = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
const ANSWER: u32 = libc::BPF_RET | libc::BPF_K;

const NUMBER: usize = offset_of!(seccomp_data, nr);
const REFUSE: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

/// A system call that stays allowed.
#[derive(Debug, Clone, Copy)]
pub struct Call {
    number: c_long,
    only: &'static [(usize, u32)],
}

impl Call {
    pub const fn any(number: c_long) -> Self {
        Self { number, only: &[] }
    }

    /// Only with these arguments: each is counted from 0, and has to be one
    /// that the kernel takes as 32 bits.
    pub const fn only(number: c_long, only: &'static [(usize, u32)]) -> Self {
        Self { number, only }
    }
}

/// Gives up all other system calls, for this thread and those it starts from
/// now on. There is no way back. The kernel writes each refusal to its log.
pub fn allow_only(calls: &[Call]) -> io::Result<()> {
    let processor = PROCESSOR.ok_or_else(|| io::Error::other("the system calls of this processor are not known"))?;
    let mut filter = program(processor, calls)?;
    let length = u16::try_from(filter.len()).map_err(|_| io::Error::other("the list of system calls is too long"))?;
    // Otherwise only root may do this, since a setuid program would not
    // expect it.
    rustix::thread::set_no_new_privs(true)?;
    let program = sock_fprog { len: length, filter: filter.as_mut_ptr() };
    let (operation, flags) = (libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_LOG);
    // SAFETY: `program` points to as many instructions as it says. The
    // kernel checks and copies them before this returns.
    match unsafe { libc::syscall(libc::SYS_seccomp, operation, flags, &raw const program) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The list as a program for the kernel, which runs it before each system
/// call. It goes through the list and ends where it says so.
fn program(processor: u32, calls: &[Call]) -> io::Result<Vec<sock_filter>> {
    let mut program = vec![
        load(offset_of!(seccomp_data, arch)),
        // A program can also make the calls of a 32-bit one.
        step(IS, processor, 1, 0),
        step(ANSWER, REFUSE, 0, 0),
        load(NUMBER),
    ];
    for call in calls {
        let number = u32::try_from(call.number).map_err(io::Error::other)?;
        // What follows for the arguments, two steps for each, and then the
        // answer.
        let rest = u8::try_from(call.only.len() * 2 + 1).map_err(io::Error::other)?;
        program.push(step(IS, number, 0, rest));
        for (done, (index, value)) in call.only.iter().enumerate() {
            let left = rest - 2 * (done as u8 + 1);
            program.push(load(offset_of!(seccomp_data, args) + index * size_of::<u64>()));
            program.push(step(IS, *value, 0, left));
        }
        program.push(step(ANSWER, libc::SECCOMP_RET_ALLOW, 0, 0));
        if !call.only.is_empty() {
            // The same call may be on the list again.
            program.push(load(NUMBER));
        }
    }
    program.push(step(ANSWER, REFUSE, 0, 0));
    Ok(program)
}

/// Loads 32 bits of what the kernel says about the call. Of an argument it
/// is the lower half: all processors above are little-endian.
fn load(offset: usize) -> sock_filter {
    step(LOAD, offset as u32, 0, 0)
}

/// `yes` and `no` are how many steps a comparison skips.
fn step(code: u32, k: u32, yes: u8, no: u8) -> sock_filter {
    sock_filter { code: code as u16, jt: yes, jf: no, k }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use rustix::io::Errno;
    use rustix::net::{AddressFamily, SocketType, netlink, socket};

    use super::*;

    /// What a thread needs to say that it is done.
    const END: [Call; 10] = [
        Call::any(libc::SYS_exit),
        Call::any(libc::SYS_futex),
        Call::any(libc::SYS_madvise),
        Call::any(libc::SYS_mmap),
        Call::any(libc::SYS_mprotect),
        Call::any(libc::SYS_munmap),
        Call::any(libc::SYS_close),
        Call::any(libc::SYS_rt_sigprocmask),
        Call::any(libc::SYS_sigaltstack),
        Call::any(libc::SYS_write),
    ];

    /// In a thread of its own, since there is no way back.
    fn with_only<T: Send + 'static>(calls: &[Call], act: impl FnOnce() -> T + Send + 'static) -> T {
        let calls = [&END, calls].concat();
        thread::spawn(move || {
            allow_only(&calls).unwrap();
            act()
        })
        .join()
        .unwrap()
    }

    #[test]
    fn what_is_not_on_the_list_does_not_exist() {
        let parent = || {
            // SAFETY: it has no arguments and changes nothing.
            match unsafe { libc::syscall(libc::SYS_getppid) } {
                -1 => Err(io::Error::last_os_error().raw_os_error()),
                pid => Ok(pid),
            }
        };
        assert_eq!(with_only(&[Call::any(libc::SYS_getppid)], parent), parent());
        assert_eq!(with_only(&[], parent), Err(Some(libc::ENOSYS)));
    }

    #[test]
    fn arguments_count_too() {
        const SOCKETS: [Call; 2] = [
            Call::only(libc::SYS_socket, &[(0, libc::AF_NETLINK as u32), (2, libc::NETLINK_KOBJECT_UEVENT as u32)]),
            Call::only(libc::SYS_socket, &[(0, libc::AF_UNIX as u32)]),
        ];
        let open = |family, protocol| socket(family, SocketType::DGRAM, protocol).map(drop);
        let answers = with_only(&SOCKETS, move || {
            [
                open(AddressFamily::NETLINK, Some(netlink::KOBJECT_UEVENT)),
                // The routes of the network.
                open(AddressFamily::NETLINK, None),
                open(AddressFamily::UNIX, None),
                open(AddressFamily::INET, None),
            ]
        });
        assert_eq!(answers, [Ok(()), Err(Errno::NOSYS), Ok(()), Err(Errno::NOSYS)]);
    }
}
