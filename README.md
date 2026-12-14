# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

**Status: M6, small and permanent.** The boot splash stays until the login screen is there, and that stays until the desktop has drawn something, so there is always a picture. A desktop that crashes or shows nothing leads back, with the reason. The login screen draws on every monitor without an X server or a compositor, offers the users and Wayland sessions that are installed, and starts one properly, with the variables from the user's login shell. [`mrrp.toml`](packaging/mrrp.toml) has the settings, and `mrrp check` finds mistakes in it. The theme is one line in that file. If it is broken, the default theme takes over, and if the graphics fail, a text prompt. While somebody is logged in, the login screen is gone and about 1 MB of private memory is all that Mrrp takes: `mrrp status` shows it. A session goes on if Mrrp is restarted, updated or killed. `mrrp switch` brings the login screen back for somebody else, and `mrrp log` shows the last login step by step. So far, all of this has only been tried in a virtual machine. Do not replace your display manager with it: try it in the virtual machine, or [on a spare VT](docs/DESIGN.md#trying-it-on-a-spare-vt). The [design document](docs/DESIGN.md) has the plan.

## Themes

| `default` | `side-panel` | `penumbra` |
| --- | --- | --- |
| A clock and the password field in the centre | A panel on the left, in one colour | A port of Penumbra's SDDM theme, over mountains |

A theme is a folder with a [Slint](https://slint.dev) file. To see one in a window, with made-up users, that follows each change you save:

```bash
cargo run --release -p mrrp-preview -- themes/penumbra
```

To start one of your own, in a new folder:

```bash
cargo run --release -p mrrp-cli -- theme new ./my-theme
```

Once it is in `/etc/mrrp/themes`, `mrrp theme apply my-theme` uses it, and `mrrp theme options` says what can be set without touching it. [The design document](docs/DESIGN.md#theme-engine) explains what a theme can know and do. Any program that speaks greetd's protocol can be the login screen as well: see `greeter.command` in [`mrrp.toml`](packaging/mrrp.toml).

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

The login screen with another theme:

```bash
cargo xtask vm --theme penumbra
```

The scenarios that run in the VM:

```bash
cargo xtask test
```

What CI checks:

```bash
cargo xtask lint && cargo test --workspace && cargo xtask golden
```

The last one compares the bundled themes with the pictures in `tests/golden`. If they were meant to change, `cargo xtask golden --update` draws them anew.

The fuzz targets `config`, `session_file`, `messages` and `greetd` need a nightly compiler and `cargo install cargo-fuzz`. They start from the examples in the last folder:

```bash
mkdir -p fuzz/corpus/config && cargo +nightly fuzz run config fuzz/corpus/config packaging
```

```bash
mkdir -p fuzz/corpus/session_file && cargo +nightly fuzz run session_file fuzz/corpus/session_file /usr/share/wayland-sessions
```

```bash
cargo +nightly fuzz run messages
```

```bash
cargo +nightly fuzz run greetd
```

[tests/vm](tests/vm/README.md) explains the VM, and how to log in to it.

## Licence

[GPL-3.0-or-later](LICENSE).
