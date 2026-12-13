//! What `mrrpd` is made of. It stays in memory for as long as the machine
//! runs, and it is root: every crate in it is there on purpose.

use anyhow::{Context, Result, bail};

use crate::cargo_command;

/// Everything that may end up in `mrrpd`. Adding a line is a decision
/// about the size of the daemon and about who is trusted with root.
const ALLOWED: &[&str] = &[
    "mrrpd",
    "mrrp-core",
    "mrrp-sys",
    // System calls.
    "bitflags",
    "libc",
    "linux-raw-sys",
    "rustix",
    // The messages. `cobs` and `thiserror` come with `postcard`.
    "cobs",
    "postcard",
    "serde",
    "serde_core",
    "thiserror",
    "zeroize",
    // The configuration. The others come with `toml`.
    "serde_spanned",
    "toml",
    "toml_datetime",
    "toml_parser",
    "winnow",
];

pub fn check() -> Result<()> {
    // Only what is linked in: no build scripts, tests or procedural macros.
    let args = ["tree", "--package", "mrrpd", "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}"];
    let out = cargo_command(&args).output().context("running cargo tree")?;
    if !out.status.success() {
        bail!("`cargo tree` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let tree = String::from_utf8(out.stdout).context("reading cargo tree")?;
    let unexpected = not_allowed(&tree);
    if !unexpected.is_empty() {
        bail!(
            "mrrpd now depends on {}. If that is meant to be, add it to the list in xtask/src/deps.rs",
            unexpected.join(", ")
        );
    }
    eprintln!("xtask: mrrpd depends only on what it may");
    Ok(())
}

/// The crates in `cargo tree`'s list, `name version` on each line, that are
/// not in [`ALLOWED`].
fn not_allowed(tree: &str) -> Vec<&str> {
    let mut names: Vec<&str> =
        tree.lines().filter_map(|line| line.split_whitespace().next()).filter(|name| !ALLOWED.contains(name)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_is_not_allowed() {
        let tree = "mrrpd v0.1.0 (/src/crates/mrrpd)\nmrrp-sys v0.1.0 (/src/crates/mrrp-sys)\nlibc v0.2.191\n";
        assert!(not_allowed(tree).is_empty());
        let tree = format!("{tree}zbus v6.6.0\nasync-io v2.6.0\nzbus v6.6.0 (*)\n");
        assert_eq!(not_allowed(&tree), ["async-io", "zbus"]);
    }
}
