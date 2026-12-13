//! The test VM's `/init`: turns an initramfs with nothing in it into the
//! host's own system, with the host's `/usr` and an `/etc` made for tests.
//!
//! `cargo xtask vm` packs it with the kernel modules it loads. It is
//! linked statically, because `/usr` is not there yet when it starts.

#![forbid(unsafe_code)]

use std::ffi::CStr;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::{env, fs, os};

use anyhow::{Context, Result};
use rustix::mount::{MountFlags, mount, mount_move};
use rustix::system::{RebootCommand, init_module, reboot};

const ROOT: &str = "/sysroot";

fn main() {
    if let Err(e) = run() {
        eprintln!("mrrp-vm-init: {e:#}");
        // Returning would end the VM too, with a kernel panic that buries the message.
        let _ = reboot(RebootCommand::PowerOff);
    }
}

fn run() -> Result<()> {
    load_modules(Path::new("/modules"))?;

    fs::create_dir(ROOT)?;
    mount("tmpfs", ROOT, "tmpfs", MountFlags::empty(), c"mode=0755").context("mounting the new root")?;
    env::set_current_dir(ROOT)?;
    for dir in ["usr", "share", "out", "dev", "proc", "sys", "run", "tmp", "var", "home", "root"] {
        fs::create_dir(dir).with_context(|| format!("creating /{dir}"))?;
    }
    for (link, target) in [("bin", "usr/bin"), ("sbin", "usr/bin"), ("lib", "usr/lib"), ("lib64", "usr/lib")] {
        symlink(target, link).with_context(|| format!("linking /{link}"))?;
    }
    // /usr does not change while the VM runs, so the guest may cache all of it.
    mount_9p("usr", MountFlags::RDONLY, c"trans=virtio,version=9p2000.L,msize=262144,cache=loose")?;
    mount_9p("share", MountFlags::RDONLY, c"trans=virtio,version=9p2000.L,msize=262144")?;
    mount_9p("out", MountFlags::empty(), c"trans=virtio,version=9p2000.L,msize=262144")?;
    copy_tree(Path::new("share/etc"), Path::new("etc"))?;

    mount_move(".", "/").context("moving the new root to /")?;
    os::unix::fs::chroot(".").context("changing the root")?;
    env::set_current_dir("/")?;
    Err(Command::new("/usr/lib/systemd/systemd").exec()).context("starting systemd")
}

/// Loads every module in `dir`, in the order of the file names.
fn load_modules(dir: &Path) -> Result<()> {
    let mut paths = fs::read_dir(dir)?.map(|entry| Ok(entry?.path())).collect::<Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        init_module(&fs::read(&path)?, c"").with_context(|| format!("loading {}", path.display()))?;
    }
    Ok(())
}

/// Mounts the folder QEMU shares as `tag` on the directory of that name.
fn mount_9p(tag: &str, flags: MountFlags, options: &CStr) -> Result<()> {
    mount(tag, tag, "9p", flags, options).with_context(|| format!("mounting /{tag}"))
}

/// Copies files, folders and links, which root then owns.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&path, &to)?;
        } else if kind.is_symlink() {
            symlink(fs::read_link(&path)?, &to)?;
        } else {
            fs::copy(&path, &to).with_context(|| format!("copying {}", path.display()))?;
        }
    }
    Ok(())
}
