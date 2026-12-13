//! Where Mrrp talks to the kernel and, from M1, to PAM: the only crate on
//! the root side with `unsafe` in it.
//!
//! Descriptors are owned or borrowed, never bare numbers, so that nothing
//! can close one it does not own.

pub mod signals;
pub mod vt;
mod wait;
