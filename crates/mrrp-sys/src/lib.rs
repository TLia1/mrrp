//! Where Mrrp talks to the kernel and to PAM: the only crate on the root
//! side with `unsafe` in it.
//!
//! Descriptors are owned or borrowed, never bare numbers, so that nothing
//! can close one it does not own.

pub mod channel;
pub mod clock;
pub mod control;
pub mod filter;
pub mod journal;
pub mod login_screen;
pub mod pam;
pub mod poller;
pub mod process;
pub mod service;
pub mod signals;
pub mod socket;
pub mod terminal;
pub mod user;
pub mod vt;
mod wait;

use std::io;

/// Says what was being done when an operation failed.
pub trait During<T> {
    fn during(self, what: &str) -> io::Result<T>;
}

impl<T> During<T> for io::Result<T> {
    fn during(self, what: &str) -> io::Result<T> {
        self.map_err(|e| io::Error::new(e.kind(), format!("{what}: {e}")))
    }
}
