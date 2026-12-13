//! Where Mrrp talks to the kernel and to PAM: the only crate on the root
//! side with `unsafe` in it.
//!
//! Descriptors are owned or borrowed, never bare numbers, so that nothing
//! can close one it does not own.

pub mod journal;
pub mod pam;
pub mod poller;
pub mod process;
pub mod signals;
pub mod socket;
pub mod terminal;
pub mod user;
pub mod vt;
mod wait;
