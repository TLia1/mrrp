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
    crates: &["mrrpd", "mrrp-greeter", "mrrp-greetd", "mrrp-dbus", "mrrp-cli"],
    programs: &[
        ("mrrp", "usr/bin"),
        ("mrrpd", "usr/lib/mrrp"),
        ("mrrp-exec", "usr/lib/mrrp"),
        ("mrrp-greeter", "usr/lib/mrrp"),
        ("mrrp-greetd", "usr/lib/mrrp"),
        ("mrrp-dbus", "usr/lib/mrrp"),
    ],
    files: &[
        ("packaging/mrrp.service", "usr/lib/systemd/system/mrrp.service"),
        ("packaging/mrrp-dbus.service", "usr/lib/systemd/system/mrrp-dbus.service"),
        ("packaging/dbus/mrrp.conf", "usr/share/dbus-1/system.d/mrrp.conf"),
        (
            "packaging/dbus/org.freedesktop.DisplayManager.service",
            "usr/share/dbus-1/system-services/org.freedesktop.DisplayManager.service",
        ),
        ("packaging/sysusers.d/mrrp.conf", "usr/lib/sysusers.d/mrrp.conf"),
        ("packaging/tmpfiles.d/mrrp.conf", "usr/lib/tmpfiles.d/mrrp.conf"),
        ("packaging/mrrp.toml", "usr/lib/mrrp/mrrp.toml"),
        ("packaging/man/mrrp.1", "usr/share/man/man1/mrrp.1"),
        ("packaging/man/mrrp.toml.5", "usr/share/man/man5/mrrp.toml.5"),
        ("packaging/man/mrrp-theme.5", "usr/share/man/man5/mrrp-theme.5"),
        ("packaging/man/mrrpd.8", "usr/share/man/man8/mrrpd.8"),
        ("packaging/pam.d/mrrp", "etc/pam.d/mrrp"),
        ("packaging/pam.d/mrrp-greeter", "etc/pam.d/mrrp-greeter"),
        ("packaging/pam.d/mrrp-autologin", "etc/pam.d/mrrp-autologin"),
        ("packaging/pam.d/mrrp-fingerprint", "etc/pam.d/mrrp-fingerprint"),
    ],
    folders: &[("themes", "usr/share/mrrp/themes")],
};

/// For those who write themes. It needs a desktop, which the login screen
/// does not.
const PREVIEW: Package = Package {
    name: "mrrp-preview",
    crates: &["mrrp-preview"],
    programs: &[("mrrp-preview", "usr/bin")],
    files: &[
        ("crates/mrrp-preview/made-up.toml", "usr/share/doc/mrrp-preview/made-up.toml"),
        ("packaging/man/mrrp-preview.1", "usr/share/man/man1/mrrp-preview.1"),
    ],
    folders: &[],
};

/// Those with PAM files of their own. `packaging/pam.d` is Arch's.
pub const DISTRIBUTIONS: [&str; 3] = ["debian", "fedora", "opensuse"];

/// Puts each package in a folder of its own in `target/dist`, for Arch or for
/// one of [`DISTRIBUTIONS`].
pub fn run(distribution: Option<&str>) -> Result<()> {
    let dist = target_dir().join("dist");
    for package in [&MRRP, &PREVIEW] {
        let folder = dist.join(package.name);
        if folder.exists() {
            fs::remove_dir_all(&folder).with_context(|| format!("emptying {}", folder.display()))?;
        }
        package.lay_out(&folder)?;
        if let Some(distribution) = distribution
            && package.name == MRRP.name
        {
            let rules = folder.join("etc/pam.d");
            fs::remove_dir_all(&rules)?;
            copy_tree(&root().join(format!("packaging/pam.d-{distribution}")), &rules)?;
            open(&folder)?;
        }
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
        // Two for pacman, and two that SELinux wants compiled.
        let others = ["PKGBUILD", "mrrp.install", "selinux/mrrp.te", "selinux/mrrp.fc"];
        let mut left: Vec<String> = others.map(str::to_owned).into();
        left.extend(
            MRRP.files
                .iter()
                .chain(PREVIEW.files)
                .filter_map(|(from, _)| from.strip_prefix("packaging/"))
                .map(str::to_owned),
        );
        let folder = root().join("packaging");
        let mut folders = vec![folder.clone()];
        while let Some(current) = folders.pop() {
            for entry in fs::read_dir(current).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&folder).unwrap().to_str().unwrap().to_owned();
                // These take the place of Arch's.
                let name =
                    DISTRIBUTIONS.iter().fold(name, |name, other| name.replace(&format!("pam.d-{other}/"), "pam.d/"));
                assert!(left.contains(&name), "nobody installs packaging/{name}");
            }
        }
    }

    /// One that is missing would leave Arch's, which do not fit.
    #[test]
    fn each_distribution_has_all_pam_files() {
        for (from, _) in MRRP.files.iter().filter(|(_, to)| to.starts_with("etc/pam.d/")) {
            for distribution in DISTRIBUTIONS {
                let file = from.replace("pam.d/", &format!("pam.d-{distribution}/"));
                assert!(root().join(&file).exists(), "there is no {file}");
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

    /// Every section and setting of `mrrp.toml` is in its manual page, and
    /// every file that is installed for people to change.
    #[test]
    fn the_manual_has_every_setting() {
        let read = |name: &str| fs::read_to_string(root().join("packaging").join(name)).unwrap();
        let page = read("man/mrrp.toml.5").replace('\\', "");
        let headings = |line: &str| page.lines().any(|other| other == line);
        let mut settings = 0;
        for line in read("mrrp.toml").lines() {
            let line = line.strip_prefix("# ").unwrap_or(line).trim_end();
            if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.split(']').next()) {
                let section = section.replace("HDMI-A-1", "NAME");
                assert!(headings(&format!(".SS [{section}]")), "the manual does not have [{section}]");
            } else if let Some((name, _)) = line.split_once(" = ")
                && name.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                && !["accent", "wallpaper"].contains(&name)
            {
                let starts = [format!(".BR {name} "), format!(".B {name}")];
                let is_there = page.lines().any(|line| line.starts_with(&starts[0]) || line == starts[1]);
                assert!(is_there, "the manual does not have {name}");
                settings += 1;
            }
        }
        assert!(settings > 30, "only {settings} were found");
    }

    #[test]
    fn the_unit_starts_what_is_installed() {
        let unit = fs::read_to_string(root().join("packaging/mrrp.service")).unwrap();
        let program = unit.lines().find_map(|line| line.strip_prefix("ExecStart=/")).unwrap();
        let (folder, name) = program.rsplit_once('/').unwrap();
        assert!(MRRP.programs.contains(&(name, folder)), "{program}");
    }
}
