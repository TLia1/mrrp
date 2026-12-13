//! The kernel the VM boots, and the modules it needs to reach `/usr`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Without these there is no `/usr`, and so nothing to load the others
/// from. They bring their dependencies (`netfs`, `9pnet`); what is built
/// into the kernel is skipped.
const MODULES: &[&str] = &["virtio_pci", "9pnet_virtio", "9p"];

#[derive(Debug)]
pub struct Kernel {
    /// `/usr/lib/modules/<version>`.
    dir: PathBuf,
}

impl Kernel {
    /// The running kernel, or the newest one installed if an update has
    /// already removed the files of the running one.
    pub fn find() -> Result<Self> {
        let modules = Path::new("/usr/lib/modules");
        let running = fs::read_to_string("/proc/sys/kernel/osrelease").context("reading the kernel version")?;
        let dir = modules.join(running.trim());
        if dir.join("vmlinuz").is_file() {
            return Ok(Self { dir });
        }
        let newest = fs::read_dir(modules)
            .with_context(|| format!("listing {}", modules.display()))?
            .filter_map(|entry| Some(entry.ok()?.path().join("vmlinuz")))
            .filter_map(|image| Some((fs::metadata(&image).ok()?.modified().ok()?, image)))
            .max();
        match newest {
            Some((_, image)) => {
                let dir = image.parent().expect("vmlinuz is in a folder").to_owned();
                eprintln!("xtask: the running kernel's files are gone, booting {}", dir.display());
                Ok(Self { dir })
            }
            None => bail!("no kernel found in {}/*/vmlinuz", modules.display()),
        }
    }

    pub fn image(&self) -> PathBuf {
        self.dir.join("vmlinuz")
    }

    /// The modules for the initramfs, uncompressed, in loading order.
    pub fn modules(&self) -> Result<Vec<Vec<u8>>> {
        let read = |name: &str| {
            let path = self.dir.join(name);
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        };
        let (dep, builtin) = (read("modules.dep")?, read("modules.builtin")?);
        let paths = loading_order(MODULES, &dep, &builtin)?;
        paths.iter().map(|path| uncompressed(&self.dir.join(path))).collect()
    }
}

/// The files to load for `wanted`, dependencies first, from the contents of
/// `modules.dep` and `modules.builtin`.
fn loading_order<'a>(wanted: &[&str], dep: &'a str, builtin: &str) -> Result<Vec<&'a str>> {
    let mut order = Vec::new();
    for &name in wanted {
        if builtin.lines().any(|path| module_name(path) == name) {
            continue;
        }
        // `a.ko: b.ko c.ko`: c is loaded first, then b, then a.
        let Some((path, deps)) =
            dep.lines().filter_map(|line| line.split_once(':')).find(|(path, _)| module_name(path) == name)
        else {
            bail!("the kernel has no module {name}");
        };
        for path in deps.split_whitespace().rev().chain([path]) {
            if !order.contains(&path) {
                order.push(path);
            }
        }
    }
    Ok(order)
}

/// `9pnet_virtio` for `kernel/net/9p/9pnet_virtio.ko.zst`. The kernel takes
/// `-` and `_` for the same.
fn module_name(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or(file).replace('-', "_")
}

/// Distributions compress modules, and `init_module` takes them only plain.
fn uncompressed(path: &Path) -> Result<Vec<u8>> {
    let program = match path.extension().and_then(|e| e.to_str()) {
        Some("zst") => "zstd",
        Some("xz") => "xz",
        Some("gz") => "gzip",
        _ => return fs::read(path).with_context(|| format!("reading {}", path.display())),
    };
    let out = Command::new(program).arg("-dcq").arg(path).output().with_context(|| format!("running {program}"))?;
    if !out.status.success() {
        bail!("unpacking {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEP: &str = "\
kernel/fs/netfs/netfs.ko.zst:
kernel/fs/9p/9p.ko.zst: kernel/net/9p/9pnet.ko.zst kernel/fs/netfs/netfs.ko.zst
kernel/net/9p/9pnet.ko.zst: kernel/fs/netfs/netfs.ko.zst
kernel/net/9p/9pnet_virtio.ko.zst: kernel/net/9p/9pnet.ko.zst kernel/fs/netfs/netfs.ko.zst
";

    #[test]
    fn dependencies_come_first() {
        let builtin = "kernel/drivers/virtio/virtio_pci.ko\n";
        let order = loading_order(MODULES, DEP, builtin).unwrap();
        let names: Vec<_> = order.into_iter().map(module_name).collect();
        assert_eq!(names, ["netfs", "9pnet", "9pnet_virtio", "9p"]);
    }

    #[test]
    fn a_missing_module_is_named() {
        let error = loading_order(MODULES, DEP, "").unwrap_err();
        assert!(error.to_string().contains("virtio_pci"));
    }
}
