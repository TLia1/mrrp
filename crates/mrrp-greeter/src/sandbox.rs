//! What the login screen gives up before it loads a theme
//! (docs/design/security.md, "The greeter's sandbox").
//!
//! A theme is no program, but Slint, the fonts and the decoders of pictures
//! are a lot of code, and they read what others have made.

use std::path::Path;

use landlock::{
    ABI, Access, AccessFs, AccessNet, BitFlags, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus,
    Scope, path_beneath_rules,
};
use mrrp_sys::log;

/// Where prepared pictures are kept. Nothing else can be written to.
pub const CACHE: &str = "/var/cache/mrrp";

/// What is read later: libraries and locales, themes, fonts, keyboard
/// tables, cursors, libinput's quirks, the time zone, and the devices that
/// are plugged in.
const READABLE: [&str; 14] = [
    "/etc/X11",
    "/etc/fonts",
    "/etc/ld.so.cache",
    "/etc/libinput",
    "/etc/localtime",
    "/etc/xkb",
    "/run/udev",
    "/sys",
    "/usr/lib",
    "/usr/lib64",
    "/usr/local/share",
    "/usr/share",
    "/var/cache/fontconfig",
    "/var/lib/mrrp/.local/share/fonts",
];

/// The newest kernel features that this asks for. An older kernel leaves out
/// what it does not know.
const NEWEST: ABI = ABI::V9;

/// Gives up the rest, for this thread and all that it starts from now on.
/// Whoever cannot be locked in shows the login screen all the same: that is
/// worth more.
pub fn enter(theme: Option<&Path>) {
    match restrict(theme) {
        Ok(RulesetStatus::FullyEnforced) => {}
        Ok(RulesetStatus::PartiallyEnforced) => log!("this kernel knows only a part of the sandbox"),
        Ok(RulesetStatus::NotEnforced) => log!("this kernel has no landlock, so there is no sandbox"),
        Err(e) => log!("there is no sandbox: {e}"),
    }
}

fn restrict(theme: Option<&Path>) -> Result<RulesetStatus, RulesetError> {
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    // To keep pictures, and to throw away a draft.
    let keep: BitFlags<AccessFs> =
        read | AccessFs::WriteFile | AccessFs::Truncate | AccessFs::MakeReg | AccessFs::RemoveFile;
    let readable = READABLE.iter().map(Path::new).chain(theme);
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(NEWEST))?
        .handle_access(AccessNet::from_all(NEWEST))?
        .scope(Scope::from_all(NEWEST))?
        .create()?
        .add_rules(path_beneath_rules(readable, read))?
        .add_rules(path_beneath_rules([CACHE], keep))?
        // Also keeps setuid programs from giving anything back.
        .restrict_self()?;
    Ok(status.ruleset)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::{TcpListener, TcpStream};
    use std::process::Command;
    use std::thread;

    use super::*;

    /// In a thread of its own, since there is no way back.
    #[test]
    fn there_is_no_way_out() {
        let theme = std::env::temp_dir().join(format!("mrrp-sandbox-{}", std::process::id()));
        fs::create_dir_all(&theme).unwrap();
        fs::write(theme.join("theme.slint"), "x").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let folder = theme.clone();
        let inside = thread::spawn(move || {
            let status = restrict(Some(&folder)).unwrap();
            if status == RulesetStatus::NotEnforced {
                eprintln!("this kernel has no landlock, so nothing is tested");
                return;
            }
            assert_eq!(fs::read_to_string(folder.join("theme.slint")).unwrap(), "x");
            assert!(fs::read_dir("/usr/share").unwrap().count() > 0);
            for file in ["/etc/passwd", "/proc/self/environ", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")] {
                assert!(fs::read(file).is_err(), "{file} can be read");
            }
            for folder in ["/", "/home", "/etc"] {
                assert!(fs::read_dir(folder).is_err(), "{folder} can be listed");
            }
            assert!(fs::write(folder.join("theme.slint"), "y").is_err(), "the theme can be changed");
            assert!(fs::write("/tmp/mrrp-sandbox", "y").is_err(), "a file can be written");
            assert!(Command::new("/usr/bin/true").status().is_err(), "a program can be started");
            // Kernels since 6.7 know about networks.
            if status == RulesetStatus::FullyEnforced {
                assert!(TcpStream::connect(address).is_err(), "there is a network");
                assert!(TcpListener::bind("127.0.0.1:0").is_err(), "it can be a server");
            }
        });
        inside.join().unwrap();
        fs::remove_dir_all(theme).unwrap();
    }
}
