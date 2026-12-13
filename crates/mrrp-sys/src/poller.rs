//! Waiting for several descriptors at once.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::time::Instant;

use rustix::event::Timespec;
use rustix::event::epoll::{self, CreateFlags, EventData, EventFlags};
use rustix::io::Errno;

/// An `epoll(7)` instance. Each descriptor is known by a number of the
/// caller's choice.
#[derive(Debug)]
pub struct Poller {
    fd: OwnedFd,
}

/// What to wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interest {
    /// Something to read, or the other end is gone.
    Read,
    /// A change that a file in `/sys` reports, such as [`ActiveVt`](crate::vt::ActiveVt).
    Change,
}

impl Poller {
    pub fn new() -> io::Result<Self> {
        Ok(Self { fd: epoll::create(CreateFlags::CLOEXEC)? })
    }

    /// Adds a descriptor. Closing its last copy removes it; [`Self::remove`]
    /// does so before that.
    pub fn add(&self, source: impl AsFd, interest: Interest, number: u64) -> io::Result<()> {
        let flags = match interest {
            Interest::Read => EventFlags::IN,
            Interest::Change => EventFlags::PRI,
        };
        Ok(epoll::add(&self.fd, source, EventData::new_u64(number), flags)?)
    }

    pub fn remove(&self, source: impl AsFd) -> io::Result<()> {
        Ok(epoll::delete(&self.fd, source)?)
    }

    /// The numbers of the descriptors with something to do: none when
    /// `deadline` has come first. Without a deadline it waits forever.
    pub fn wait(&self, deadline: Option<Instant>) -> io::Result<Vec<u64>> {
        let mut events = Vec::with_capacity(8);
        loop {
            let timeout = deadline
                .map(|d| Timespec::try_from(d.saturating_duration_since(Instant::now())))
                .transpose()
                .map_err(io::Error::other)?;
            match epoll::wait(&self.fd, rustix::buffer::spare_capacity(&mut events), timeout.as_ref()) {
                Ok(_) => return Ok(events.iter().map(|event: &epoll::Event| event.data.u64()).collect()),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::socket::Socket;

    #[test]
    fn reports_what_is_ready() {
        let poller = Poller::new().unwrap();
        let (a, b) = Socket::pair().unwrap();
        let (c, d) = Socket::pair().unwrap();
        poller.add(&b, Interest::Read, 1).unwrap();
        poller.add(&d, Interest::Read, 2).unwrap();
        let soon = || Some(Instant::now() + Duration::from_millis(10));
        assert!(poller.wait(soon()).unwrap().is_empty());
        c.send(b"x", None).unwrap();
        assert_eq!(poller.wait(soon()).unwrap(), [2]);
        poller.remove(&d).unwrap();
        assert!(poller.wait(soon()).unwrap().is_empty());
        drop(a);
        assert_eq!(poller.wait(None).unwrap(), [1]);
    }
}
