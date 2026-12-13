# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

**Status: M1, first login.** A text prompt asks for a name and a password, and Mango starts in a proper session. There is no graphical login screen yet, no configuration, and Mango is the only desktop it knows. Do not replace your display manager with it: try it in the virtual machine, or [on a spare VT](docs/DESIGN.md#trying-it-on-a-spare-vt). The [design document](docs/DESIGN.md) has the plan.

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

[tests/vm](tests/vm/README.md) explains the VM, and how to log in to it.

## Licence

[GPL-3.0-or-later](LICENSE).
