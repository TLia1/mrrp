//! The `.desktop` files of sessions: whatever is in them, nothing panics, and
//! what comes out can be started.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mrrp_core::session::{Locale, parse};

fuzz_target!(|text: &str| {
    if let Ok(entry) = parse(text, &Locale::default()) {
        assert!(entry.exec.first().is_some_and(|program| !program.is_empty()));
        assert!(entry.desktop_names.iter().all(|name| !name.is_empty()));
        assert!(entry.name.is_none_or(|name| !name.is_empty()));
    }
});
