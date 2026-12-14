//! `cargo xtask`: run Mrrp in a virtual machine, and check the code.
//!
//! ```text
//! cargo xtask vm     [--shell] [--window] [--gpu] [--theme NAME]
//! cargo xtask test   [SCENARIO…]
//! cargo xtask memory
//! cargo xtask golden [--update]
//! cargo xtask lint
//! cargo xtask deps
//! cargo xtask dist [--for DISTRIBUTION]
//! ```

#![forbid(unsafe_code)]

mod cpio;
mod deps;
mod dist;
mod golden;
mod kernel;
mod scenarios;
mod vm;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser};

#[derive(Debug, Parser)]
#[command(name = "cargo xtask", about = "Run Mrrp in a virtual machine, and check the code")]
enum Cli {
    /// Boot this computer's own system in QEMU, with a small /etc of its own.
    ///
    /// Nothing is installed and nothing outside the target folder is written.
    /// What the VM writes to /out is in target/vm/out, and without --shell its
    /// serial port is in target/vm/serial.log.
    Vm(VmArgs),
    /// Run scenarios in the VM, one boot each.
    ///
    /// Each leaves its files in a folder of its own in target/vm/test.
    Test(TestArgs),
    /// Measure Mrrp's memory in the VM, and compare it with the budget.
    ///
    /// Once while somebody is logged in, and then over 200 logins, which
    /// takes several minutes.
    Memory,
    /// Draw the bundled themes and compare them with the pictures in tests/golden.
    ///
    /// What was drawn is in target/golden.
    Golden {
        /// Keep what was drawn as the new pictures.
        #[arg(long)]
        update: bool,
    },
    /// rustfmt check and Clippy (warnings denied), also for the fuzz targets, and `deps`.
    Lint,
    /// Check that nothing but a short list of crates ends up in mrrpd.
    Deps,
    /// Build what the packages install, and lay it out in target/dist.
    ///
    /// packaging/PKGBUILD makes packages of it.
    Dist {
        /// The distribution whose PAM files it gets [default: Arch]
        #[arg(long = "for", value_name = "DISTRIBUTION", value_parser = dist::DISTRIBUTIONS)]
        distribution: Option<String>,
    },
}

#[derive(Debug, Args)]
struct VmArgs {
    /// A root shell in this terminal. Leaving it ends the VM.
    #[arg(long)]
    shell: bool,
    /// The VM's screen in a window. This is the default without --shell.
    #[arg(long)]
    window: bool,
    /// A virtual graphics card with OpenGL, drawn by this computer's GPU.
    #[arg(long)]
    gpu: bool,
    /// The theme in the VM's mrrp.toml: one of those in themes/.
    #[arg(long, value_name = "NAME")]
    theme: Option<String>,
}

#[derive(Debug, Args)]
struct TestArgs {
    /// The scenarios to run [default: all].
    #[arg(value_name = "SCENARIO", value_parser = scenarios::ALL.to_vec())]
    scenarios: Vec<String>,
}

fn main() -> ExitCode {
    let result = match Cli::parse() {
        Cli::Vm(args) => vm::run(&args),
        Cli::Test(args) => scenarios::run(&args.scenarios),
        Cli::Memory => scenarios::run_memory(),
        Cli::Golden { update } => golden::run(update),
        Cli::Lint => lint(),
        Cli::Deps => deps::check(),
        Cli::Dist { distribution } => dist::run(distribution.as_deref()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn lint() -> Result<()> {
    cargo(&["fmt", "--all", "--check"])?;
    cargo(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"])?;
    // A workspace of its own. Nothing else would notice when it stops building.
    let fuzz = ["--manifest-path", "fuzz/Cargo.toml"];
    cargo(&[&["fmt", "--check"], &fuzz[..]].concat())?;
    cargo(&[&["clippy"], &fuzz[..], &["--target-dir", "target/fuzz", "--", "-D", "warnings"]].concat())?;
    deps::check()
}

/// The workspace root (the parent of `xtask/`).
fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives inside the workspace")
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), |dir| root().join(dir))
}

/// The same cargo that runs xtask, in the workspace root.
fn cargo_command(args: &[&str]) -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args(args).current_dir(root());
    cmd
}

/// Runs `cargo <args>`, failing on a non-zero exit.
fn cargo(args: &[&str]) -> Result<()> {
    eprintln!("xtask: cargo {}", args.join(" "));
    let status = cargo_command(args).status().context("running cargo")?;
    if !status.success() {
        bail!("`cargo {}` failed ({status})", args.join(" "));
    }
    Ok(())
}

/// Copies a folder to one that is not there yet, with all that is in it.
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
