# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

**Status: M0, foundations.** There is no login yet. What exists is the workspace, the code that handles virtual terminals, and a virtual machine that boots your own system to test in. The [design document](docs/DESIGN.md) has the plan.

## Developing

You need Rust (rustup picks the version), QEMU, `zstd`, the static C library (part of `glibc` on Arch) and access to `/dev/kvm`. Nothing here needs root, and nothing is installed.

A root shell in the VM, in this terminal:

```bash
cargo xtask vm --shell
```

The VM's screen in a window:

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
