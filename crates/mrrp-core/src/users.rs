//! Who is offered on the login screen. Only that: any name can be typed, and
//! PAM decides who may log in.

use std::fs;
use std::path::Path;

use crate::config::{UserList, Users};

/// With more than this many, `list = "auto"` shows none of them.
const A_FEW: usize = 7;

/// `nobody`, whatever the numbers in the configuration say.
const NOBODY: u32 = 65534;

impl Users {
    /// Whether a user is someone who sits down at this computer, as far as
    /// the user database can tell.
    pub fn includes(&self, name: &str, uid: u32, shell: &Path) -> bool {
        let is_shell = |hidden: &Path| shell == hidden || same_file(shell, hidden);
        (self.min_uid..=self.max_uid).contains(&uid)
            && uid != NOBODY
            && (uid != 0 || self.allow_root)
            && !self.hide.iter().any(|hidden| hidden == name)
            && !self.hide_shells.iter().any(|hidden| is_shell(hidden))
    }

    /// Whether the login screen names the users it knows, if there are `count`.
    pub fn shows(&self, count: usize) -> bool {
        match self.list {
            UserList::Auto => count <= A_FEW,
            UserList::Always => true,
            UserList::Never => false,
        }
    }
}

/// `/sbin/nologin` and `/usr/bin/nologin` often are.
fn same_file(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_listed() {
        let users = Users { hide: vec!["guest".into()], ..Users::default() };
        let includes = |name, uid, shell| users.includes(name, uid, Path::new(shell));
        assert!(includes("alice", 1000, "/usr/bin/fish"));
        assert!(includes("homed", 60513, "/bin/sh"));
        assert!(!includes("guest", 1001, "/bin/sh"));
        assert!(!includes("daemon", 999, "/bin/sh"));
        assert!(!includes("dynamic", 61184, "/bin/sh"));
        assert!(!includes("backup", 1002, "/usr/bin/nologin"));
        assert!(!includes("root", 0, "/bin/sh"));
    }

    #[test]
    fn nobody_and_root_need_more_than_a_wide_range() {
        let mut users = Users { min_uid: 0, max_uid: u32::MAX, ..Users::default() };
        assert!(!users.includes("nobody", NOBODY, Path::new("/bin/sh")));
        assert!(!users.includes("root", 0, Path::new("/bin/sh")));
        users.allow_root = true;
        assert!(users.includes("root", 0, Path::new("/bin/sh")));
    }

    #[test]
    fn how_many_are_shown() {
        let mut users = Users::default();
        assert!(users.shows(0) && users.shows(7) && !users.shows(8));
        users.list = UserList::Always;
        assert!(users.shows(800));
        users.list = UserList::Never;
        assert!(!users.shows(1));
    }
}
