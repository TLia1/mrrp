# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

**Status: M4, the change from the login screen to the desktop.** The boot splash stays until the login screen is there, and that stays until the desktop has drawn something, so there is always a picture. A desktop that crashes or shows nothing leads back, with the reason. The login screen draws on every monitor without an X server or a compositor, offers the users and Wayland sessions that are installed, and starts one properly, with the variables from the user's login shell. There is one built-in theme. [`mrrp.toml`](packaging/mrrp.toml) has the settings, and `mrrp check` finds mistakes in it. If the graphics fail, a text prompt takes over. So far, all of this has only been tried in a virtual machine. Do not replace your display manager with it: try it in the virtual machine, or [on a spare VT](docs/DESIGN.md#trying-it-on-a-spare-vt). The [design document](docs/DESIGN.md) has the plan.

## Developing

You need Rust (rustup picks the version), and these libraries with their headers:

| System | Packages |
| --- | --- |
| Arch | `pam`, `seatd`, `libinput`, `libxkbcommon`, `systemd-libs`, `fontconfig` |
| Debian, Ubuntu | `libpam0g-dev`, `libseat-dev`, `libinput-dev`, `libxkbcommon-dev`, `libudev-dev`, `libfontconfig-dev` |

For the virtual machine, you also need QEMU, `zstd`, the static C library (part of `glibc` on Arch) and access to `/dev/kvm`. The scenarios log in to Mango, so it must be installed. Nothing here needs root, and nothing is installed.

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
