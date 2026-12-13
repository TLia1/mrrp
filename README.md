# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

**Status: M2, configuration, users and sessions.** A text prompt offers the users and Wayland sessions that are installed and starts one properly, with the variables from the user's login shell. [`mrrp.toml`](packaging/mrrp.toml) has the settings, and `mrrp check` finds mistakes in it. There is no graphical login screen yet. Do not replace your display manager with it: try it in the virtual machine, or [on a spare VT](docs/DESIGN.md#trying-it-on-a-spare-vt). The [design document](docs/DESIGN.md) has the plan.

## Developing

You need Rust (rustup picks the version), libpam with its headers (`pam` on Arch, `libpam0g-dev` on Debian), QEMU, `zstd`, the static C library (part of `glibc` on Arch) and access to `/dev/kvm`. The scenarios log in to Mango, so it must be installed. Nothing here needs root, and nothing is installed.

A root shell in the VM, in this terminal:

```bash
cargo xtask vm --shell
```

Mrrp's login screen, in a window (user `tester`, password `mrrp`):

```bash
cargo xtask vm
```

The scenarios that run in the VM:

```bash
cargo xtask test
```

What CI checks:

```bash
cargo xtask lint && cargo test --workspace
```

The fuzz targets `config`, `session_file` and `messages` need a nightly compiler and `cargo install cargo-fuzz`. They start from the examples in the last folder:

```bash
mkdir -p fuzz/corpus/config && cargo +nightly fuzz run config fuzz/corpus/config packaging
```

```bash
mkdir -p fuzz/corpus/session_file && cargo +nightly fuzz run session_file fuzz/corpus/session_file /usr/share/wayland-sessions
```

```bash
cargo +nightly fuzz run messages
```

[tests/vm](tests/vm/README.md) explains the VM, and how to log in to it.

## Licence

[GPL-3.0-or-later](LICENSE).
