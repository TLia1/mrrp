//! What Mrrp's programs share and what can be tested without root: the
//! configuration, session files, the messages between processes, and the
//! state machine that decides for a seat.
//!
//! The messages are here. The rest comes with M2 (docs/DESIGN.md,
//! Implementation steps).

#![forbid(unsafe_code)]

pub mod message;
