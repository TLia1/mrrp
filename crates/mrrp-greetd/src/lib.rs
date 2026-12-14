//! What `mrrp-greetd` does, apart from reading and writing: a library, so
//! that the fuzz targets can get at it.

#![forbid(unsafe_code)]

pub mod bridge;
pub mod protocol;
