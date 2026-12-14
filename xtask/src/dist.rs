//! `cargo xtask dist`: the files of the packages, laid out as they are
//! installed (docs/development/packaging.md). `packaging/PKGBUILD` takes them
//! from here, and so does the test VM: there is one list, and it is tested.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result};

use crate::{cargo, copy_tree, root, target_dir};

#[derive(Debug)]
pub struct Package {
    name: &'static str,
    /// The crates that have its programs.
    crates: &'static [&'static str],
    /// Each with its folder.
    pub programs: &'static [(&'static str, &'static str)],
    /// From the workspace, and where to.
    pub files: &'static [(&'static str, &'static str)],
    folders: &'static [(&'static str, &'static str)],
}

pub const MRRP: Package = Package {
    name: "mrrp",
    crates: &["mrrpd", "mrrp-greeter", "mrrp-greetd", "mrrp-cli"],
    programs: &[
        ("mrrp", "usr/bin"),
        ("mrrpd", "usr/lib/mrrp"),
        ("mrrp-exec", "usr/lib/mrrp"),
        ("mrrp-greeter", "usr/lib/mrrp"),
        ("mrrp-greetd", "usr/lib/mrrp"),
    ],
    files: &[
        ("packaging/mrrp.service", "usr/lib/systemd/system/mrrp.service"),
        ("packaging/sysusers.d/mrrp.conf", "usr/lib/sysusers.d/mrrp.conf"),
        ("packaging/tmpfiles.d/mrrp.conf", "usr/lib/tmpfiles.d/mrrp.conf"),
        ("packaging/mrrp.toml", "usr/lib/mrrp/mrrp.toml"),
        ("packaging/pam.d/mrrp", "etc/pam.d/mrrp"),
        ("packaging/pam.d/mrrp-greeter", "etc/pam.d/mrrp-greeter"),
        ("packaging/pam.d/mrrp-autologin", "etc/pam.d/mrrp-autologin"),
    ],
    folders: &[("themes", "usr/share/mrrp/themes")],
};

/// For those who write themes. It needs a desktop, which the login screen
/// does not.
const PREVIEW: Package = Package {
    name: "mrrp-preview",
    crates: &["mrrp-preview"],
    programs: &[("mrrp-preview", "usr/bin")],
    files: &[("crates/mrrp-preview/made-up.toml", "usr/share/doc/mrrp-preview/made-up.toml")],
    folders: &[],
};

/// Puts each package in a folder of its own in `target/dist`.
pub fn run() -> Result<()> {
    let dist = target_dir().join("dist");
    for package in [&MRRP, &PREVIEW] {
        let folder = dist.join(package.name);
        if folder.exists() {
            fs::remove_dir_all(&folder).with_context(|| format!("emptying {}", folder.display()))?;
        }
        package.lay_out(&folder)?;
        eprintln!("xtask: the files of {} are in {}", package.name, folder.display());
    }
    Ok(())
}

impl Package {
    /// Builds the programs, as they are installed: optimised, and with
    /// `panic = "abort"`. Puts all there is into `folder`, which is new.
    pub fn lay_out(&self, folder: &Path) -> Result<()> {
        let crates: Vec<&str> = self.crates.iter().flat_map(|name| ["--package", name]).collect();
        // With the versions that were tested, and no others.
        cargo(&[&["build", "--quiet", "--release", "--locked"], &crates[..]].concat())?;
        let build = target_dir().join("release");
        for (name, to) in self.programs {
            copy(&build.join(name), &folder.join(to).join(name))?;
        }
        for (from, to) in self.files {
            copy(&root().join(from), &folder.join(to))?;
        }
        for (from, to) in self.folders {
            let to = folder.join(to);
            fs::create_dir_all(to.parent().expect("a folder in another"))?;
            copy_tree(&root().join(from), &to)?;
        }
        open(folder)
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().expect("a file in a folder"))?;
    fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    Ok(())
}

/// Lets everybody read all of it, whatever this user's umask and Git say.
fn open(path: &Path) -> Result<()> {
    let is_program = fs::metadata(path)?.permissions().mode() & 0o100 != 0;
    fs::set_permissions(path, Permissions::from_mode(if is_program { 0o755 } else { 0o644 }))?;
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            open(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever adds a file has to say who installs it.
    #[test]
    fn all_of_packaging_is_installed() {
        // These two are for pacman.
        let mut left = vec!["PKGBUILD".to_owned(), "mrrp.install".to_owned()];
        left.extend(MRRP.files.iter().filter_map(|(from, _)| from.strip_prefix("packaging/")).map(str::to_owned));
        let folder = root().join("packaging");
        let mut folders = vec![folder.clone()];
        while let Some(current) = folders.pop() {
            for entry in fs::read_dir(current).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&folder).unwrap().to_str().unwrap();
                assert!(left.iter().any(|known| known == name), "nobody installs packaging/{name}");
            }
        }
    }

    /// pacman keeps an administrator's changes only to the files in `backup`.
    #[test]
    fn the_pkgbuild_knows_what_is_in_etc() {
        let pkgbuild = fs::read_to_string(root().join("packaging/PKGBUILD")).unwrap();
        let backup = pkgbuild.split("backup=(").nth(1).and_then(|rest| rest.split(')').next()).unwrap();
        let mut backup: Vec<&str> = backup.split_whitespace().collect();
        let mut installed: Vec<&str> =
            MRRP.files.iter().map(|(_, to)| *to).filter(|to| to.starts_with("etc/")).collect();
        backup.sort_unstable();
        installed.sort_unstable();
        assert_eq!(backup, installed);
    }

    #[test]
    fn the_unit_starts_what_is_installed() {
        let unit = fs::read_to_string(root().join("packaging/mrrp.service")).unwrap();
        let program = unit.lines().find_map(|line| line.strip_prefix("ExecStart=/")).unwrap();
        let (folder, name) = program.rsplit_once('/').unwrap();
        assert!(MRRP.programs.contains(&(name, folder)), "{program}");
    }
}
