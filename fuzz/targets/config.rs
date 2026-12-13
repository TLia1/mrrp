//! `mrrp.toml`, and the state that the daemon keeps: whatever is in them,
//! nothing panics, and every problem is in the file it is reported for.

#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use mrrp_core::config::Config;
use mrrp_core::state::State;

fuzz_target!(|text: &str| {
    let mut config = Config::default();
    let problems = config.apply(Path::new("mrrp.toml"), text);
    let lines: Vec<&str> = text.split('\n').collect();
    for problem in problems {
        let place = problem.place.expect("a place in the file");
        let line = lines.get(place.line.checked_sub(1).expect("lines begin at 1")).expect("a line of the file");
        assert!(place.column >= 1 && place.column <= line.chars().count() + 1, "{problem}");
    }
    State::parse(text);
});
