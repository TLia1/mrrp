//! What Mrrp's programs share and what can be tested without root: the
//! configuration, session files, the messages between processes, and the
//! state machine that decides for a seat.

#![forbid(unsafe_code)]

pub mod cards;
pub mod config;
pub mod control;
pub mod etc;
pub mod layouts;
pub mod message;
pub mod offer;
pub mod seat;
pub mod session;
pub mod splash;
pub mod state;
mod users;
