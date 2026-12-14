//! The test VM (docs/DESIGN.md, "The test VM"): this computer's kernel and
//! `/usr`, read-only, with the `/etc` from `tests/vm/etc`.
//!
//! The VM gets three folders: `usr`, `share` (its `/etc` and the freshly
//! built programs), and `out`, the only one it can write to.

use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::io::IsTerminal;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::cpio::Cpio;
use crate::kernel::Kernel;
use crate::{VmArgs, cargo, root, target_dir};

/// The init is static, so it is built for a named target: otherwise
/// cargo would link build scripts and procedural macros the same way.
const INIT_TARGET: &str = "x86_64-unknown-linux-gnu";

/// Where the VM's screen goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Window,
    /// There is a graphics card, but its picture is only for QMP's `screendump`.
    Hidden,
}

#[derive(Debug)]
pub struct Vm {
    pub screen: Screen,
    /// Put the serial port on this terminal instead of in `serial.log`.
    pub terminal: bool,
    /// `virtio-vga-gl`, drawn by the host's GPU. QMP's `screendump` writes
    /// no file with it.
    pub gpu: bool,
    /// The units to start besides what a normal boot starts.
    pub units: Vec<String>,
    /// What else to tell the kernel, and whoever reads its command line.
    pub arguments: Vec<String>,
    /// Files to add to the VM's `/etc`: where, and what is in them.
    pub etc: Vec<(String, String)>,
}

/// A VM ready to start. The folder is locked for as long as this lives.
#[derive(Debug)]
pub struct Prepared {
    pub qemu: Command,
    _lock: File,
}

pub fn run(args: &VmArgs) -> Result<()> {
    if args.shell && !std::io::stdin().is_terminal() {
        bail!("--shell needs a terminal to put the shell in");
    }
    let window = args.window || !args.shell;
    let mut units = Vec::new();
    if window {
        units.push("mrrp.service".to_owned());
    }
    if args.shell {
        units.push("mrrp-vm-shell.service".to_owned());
    }
    let screen = if window { Screen::Window } else { Screen::Hidden };
    let mut etc = Vec::new();
    if let Some(theme) = &args.theme {
        if !root().join("themes").join(theme).is_dir() {
            bail!("there is no folder themes/{theme}");
        }
        etc.push(("mrrp/mrrp.toml".to_owned(), format!("[greeter]\ntheme = \"{theme}\"\n")));
    }
    let vm = Vm { screen, terminal: args.shell, gpu: args.gpu, units, arguments: Vec::new(), etc };
    let dir = target_dir().join("vm");
    let mut vm = vm.prepare(&dir)?;
    if args.shell {
        eprintln!("xtask: `exit` ends the VM, and so does Ctrl+A X when it hangs");
    } else {
        eprintln!("xtask: closing the window ends the VM; tests/vm/README.md says how to log in");
    }
    let status = vm.qemu.status().context("starting qemu-system-x86_64")?;
    if !status.success() {
        bail!("QEMU failed ({status})");
    }
    Ok(())
}

impl Vm {
    /// Builds what goes into the VM and lays it out in `dir`.
    pub fn prepare(&self, dir: &Path) -> Result<Prepared> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let lock = File::create(dir.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("another VM is running in {}", dir.display());
        }
        // Left over from the last run, and all made here.
        for name in ["share", "out"] {
            let path = dir.join(name);
            if path.exists() {
                fs::remove_dir_all(&path).with_context(|| format!("emptying {}", path.display()))?;
            }
            fs::create_dir(&path)?;
        }
        let _ = fs::remove_file(dir.join("serial.log"));
        lay_out_share(&dir.join("share"))?;
        for (path, text) in &self.etc {
            let path = dir.join("share/etc").join(path);
            fs::create_dir_all(path.parent().expect("a file in /etc"))?;
            fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        }

        let kernel = Kernel::find()?;
        let initrd = initramfs(&build_init()?, &kernel.modules()?)?;
        fs::write(dir.join("initrd.img"), initrd).context("writing the initramfs")?;
        Ok(Prepared { qemu: self.qemu(dir, &kernel), _lock: lock })
    }

    fn qemu(&self, dir: &Path, kernel: &Kernel) -> Command {
        let mut cmd = Command::new("qemu-system-x86_64");
        // Short paths below: a socket's may have 107 characters at most, and
        // a comma in an option would need doubling.
        cmd.current_dir(dir);
        cmd.args(["-name", "Mrrp", "-nodefaults", "-no-user-config", "-no-reboot"]);
        if kvm_available() {
            cmd.args(["-machine", "q35,accel=kvm", "-cpu", "host"]);
        } else {
            eprintln!("xtask: /dev/kvm is not usable, the VM will be very slow");
            cmd.args(["-machine", "q35,accel=tcg", "-cpu", "max"]);
        }
        cmd.args(["-smp", "4", "-m", "4G", "-nic", "none"]);
        cmd.arg("-kernel").arg(kernel.image()).args(["-initrd", "initrd.img"]);
        cmd.arg("-append").arg(self.command_line());
        for (tag, path, readonly) in
            [("usr", "/usr", ",readonly=on"), ("share", "share", ",readonly=on"), ("out", "out", "")]
        {
            // `remap` keeps files apart when /usr spans several file systems.
            cmd.arg("-fsdev").arg(format!("local,id={tag},path={path},security_model=none,multidevs=remap{readonly}"));
            device(&mut cmd, &format!("virtio-9p-pci,fsdev={tag},mount_tag={tag}"));
        }
        let card = if self.gpu { "virtio-vga-gl" } else { "virtio-vga" };
        device(&mut cmd, &format!("{card},xres=1920,yres=1080"));
        cmd.arg("-display").arg(match (self.screen, self.gpu) {
            (Screen::Window, false) => "gtk",
            (Screen::Window, true) => "gtk,gl=on",
            (Screen::Hidden, false) => "none",
            (Screen::Hidden, true) => "egl-headless,rendernode=/dev/dri/renderD128",
        });
        device(&mut cmd, "virtio-keyboard-pci");
        device(&mut cmd, "virtio-mouse-pci");
        cmd.args(["-qmp", "unix:qmp.sock,server=on,wait=off"]);
        if self.terminal {
            // With QEMU's monitor on the same terminal: Ctrl+C goes to the
            // guest, and Ctrl+A X works even when the guest does not.
            cmd.args(["-serial", "mon:stdio"]);
        } else {
            cmd.args(["-serial", "file:serial.log"]);
        }
        cmd
    }

    fn command_line(&self) -> String {
        let mut line = "console=ttyS0 loglevel=4 panic=-1 systemd.show_status=0 plymouth.ignore-serial-consoles \
                        systemd.getty_auto=no"
            .to_owned();
        for unit in &self.units {
            line.push_str(&format!(" systemd.wants={unit}"));
        }
        for argument in &self.arguments {
            line.push_str(&format!(" {argument}"));
        }
        if self.terminal {
            // A serial port does not know the size of the terminal behind it.
            if let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
                && size.ws_row > 0
                && size.ws_col > 0
            {
                line.push_str(&format!(" systemd.tty.rows.ttyS0={}", size.ws_row));
                line.push_str(&format!(" systemd.tty.columns.ttyS0={}", size.ws_col));
            }
            if let Ok(term) = std::env::var("TERM")
                && !term.is_empty()
                && term.chars().all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c))
            {
                line.push_str(&format!(" systemd.tty.term.ttyS0={term}"));
            }
        }
        line
    }
}

/// Adds a virtio device that remembers everything while the VM sleeps. They
/// do so only on a PCI Express port of their own, and otherwise the VM would
/// wake up without its files.
fn device(cmd: &mut Command, device: &str) {
    let port = format!("port{}", cmd.get_args().filter(|arg| *arg == "-device").count() / 2);
    cmd.arg("-device").arg(format!("pcie-root-port,id={port},chassis={}", &port[4..]));
    cmd.arg("-device").arg(format!("{device},bus={port},x-pcie-pm-no-soft-reset=on"));
}

/// What the package installs, and where it goes in the VM: `/usr` is the
/// host's, but all of these have a place in `/etc` too.
const PACKAGING: &[(&str, &str)] = &[
    ("mrrp.service", "systemd/system/mrrp.service"),
    ("pam.d/mrrp", "pam.d/mrrp"),
    ("pam.d/mrrp-greeter", "pam.d/mrrp-greeter"),
    ("pam.d/mrrp-autologin", "pam.d/mrrp-autologin"),
    ("sysusers.d/mrrp.conf", "sysusers.d/mrrp.conf"),
    ("tmpfiles.d/mrrp.conf", "tmpfiles.d/mrrp.conf"),
];

/// `share/etc`, the skeleton with the package's files and what must fit the
/// host's `/usr`, and `share/bin`, the programs under test.
fn lay_out_share(share: &Path) -> Result<()> {
    let etc = share.join("etc");
    copy_tree(&root().join("tests/vm/etc"), &etc)?;
    for (from, to) in PACKAGING {
        let (from, to) = (root().join("packaging").join(from), etc.join(to));
        fs::create_dir_all(to.parent().expect("a file in /etc"))?;
        fs::copy(&from, to).with_context(|| format!("copying {}", from.display()))?;
    }
    fs::create_dir_all(etc.join("mrrp"))?;
    copy_tree(&root().join("themes"), &etc.join("mrrp/themes"))?;
    fs::copy("/etc/ld.so.cache", etc.join("ld.so.cache")).context("copying /etc/ld.so.cache")?;
    // Which fonts there are in /usr. Without the cache, every start would
    // search all of them: a package's installation fills it.
    copy_tree(Path::new("/etc/fonts"), &etc.join("fonts"))?;
    copy_tree(Path::new("/var/cache/fontconfig"), &share.join("fontconfig"))?;
    // Newer than /usr: skips rebuilding caches that would come out the same.
    fs::write(etc.join(".updated"), "")?;
    // Git does not keep these.
    for name in ["shadow", "gshadow"] {
        fs::set_permissions(etc.join(name), Permissions::from_mode(0o600))?;
    }

    let bin = share.join("bin");
    fs::create_dir(&bin)?;
    // As it is installed: optimised, and with panic = "abort".
    let packages = ["mrrpd", "mrrp-greeter", "mrrp-greetd", "mrrp-cli"].map(|package| ["--package", package]);
    cargo(&[&["build", "--quiet", "--release"], packages.as_flattened()].concat())?;
    for program in ["mrrpd", "mrrp-exec", "mrrp-greeter", "mrrp-greetd", "mrrp"] {
        fs::copy(target_dir().join("release").join(program), bin.join(program))
            .with_context(|| format!("copying {program}"))?;
    }
    cargo(&["build", "--quiet", "--package", "mrrp-scenarios"])?;
    fs::copy(target_dir().join("debug/mrrp-scenarios"), bin.join("mrrp-scenarios")).context("copying the scenarios")?;
    Ok(())
}

fn build_init() -> Result<PathBuf> {
    cargo(&[
        "rustc",
        "--quiet",
        "--release",
        "--package",
        "mrrp-vm-init",
        "--target",
        INIT_TARGET,
        "--",
        "-C",
        "target-feature=+crt-static",
    ])?;
    Ok(target_dir().join(INIT_TARGET).join("release/mrrp-vm-init"))
}

fn initramfs(init: &Path, modules: &[Vec<u8>]) -> Result<Vec<u8>> {
    let init = fs::read(init).with_context(|| format!("reading {}", init.display()))?;
    // The kernel opens /dev/console for the init, before anything is mounted.
    let mut cpio = Cpio::new().dir("dev").char_dev("dev/console", 0o600, 5, 1).file("init", 0o755, &init);
    cpio = cpio.dir("modules");
    for (i, module) in modules.iter().enumerate() {
        cpio = cpio.file(&format!("modules/{i:02}.ko"), 0o644, module);
    }
    Ok(cpio.finish())
}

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

fn kvm_available() -> bool {
    File::options().read(true).write(true).open("/dev/kvm").is_ok()
}

/// The last lines of a file, for an error message.
pub fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let all: Vec<&str> = text.lines().collect();
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if all.is_empty() {
        return format!("{name} is empty");
    }
    format!("the end of {name}:\n{}", all[all.len().saturating_sub(lines)..].join("\n"))
}
