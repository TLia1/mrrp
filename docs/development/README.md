# Development

- [What you need](#what-you-need)
- [Running it](#running-it)
- [Before a commit](#before-a-commit)
- [xtask](#xtask)
- [Fuzzing](#fuzzing)
- [Repository layout](#repository-layout)
- [Build rules](#build-rules)

[Testing](testing.md) has what is tested and how, [Architecture](../design/architecture.md) is the place to start with the code, and the [roadmap](roadmap.md) says what comes next.

## What you need

Rust (rustup picks the version), and these libraries with their headers:

| System | Packages |
| --- | --- |
| Arch | `pam`, `seatd`, `libinput`, `libxkbcommon`, `systemd-libs`, `fontconfig` |
| Debian, Ubuntu | `libpam0g-dev`, `libseat-dev`, `libinput-dev`, `libxkbcommon-dev`, `libudev-dev`, `libfontconfig-dev` |
| Fedora, openSUSE | `pam-devel`, `pkgconfig(libseat)`, `pkgconfig(libinput)`, `pkgconfig(xkbcommon)`, `pkgconfig(libudev)`, `pkgconfig(fontconfig)`: `dnf` and `zypper` take these names, in quotation marks |

For the virtual machine, you also need QEMU, `zstd`, the static C library (part of `glibc` on Arch) and access to `/dev/kvm`. The scenarios log in to Mango, so it must be installed. Nothing here needs root, and nothing is installed.

## Running it

Mrrp's login screen in the virtual machine, in a window (user `tester`, password `mrrp`):

```bash
cargo xtask vm
```

The login screen with another theme:

```bash
cargo xtask vm --theme penumbra
```

A root shell in the VM, in this terminal:

```bash
cargo xtask vm --shell
```

A theme in a window of this desktop, without the VM:

```bash
cargo run --release -p mrrp-preview -- themes/penumbra
```

[tests/vm](../../tests/vm/README.md) explains the VM, and how to log in to it. [Trying it on a spare VT](../install.md#trying-it-on-a-spare-vt) runs it on the computer itself.

## Before a commit

What CI checks:

```bash
cargo xtask lint && cargo test --workspace && cargo xtask golden
```

The last one compares the bundled themes with the pictures in `tests/golden`. If they were meant to change, `cargo xtask golden --update` draws them anew.

The scenarios that run in the VM are not in CI. All of them take 16 minutes, and a name after the command runs only [that one](testing.md#scenarios):

```bash
cargo xtask test
```

Comments in the code name the document that explains more, and its section: `(docs/design/handoff.md, "Rules")`. The two themes in [docs/themes.md](../themes.md) are compiled and logged in with by a unit test.

## xtask

| Command | From | What it does |
| --- | --- | --- |
| `cargo xtask vm [--shell] [--window] [--gpu] [--theme NAME]` | M0 | Boots this computer's own system with the freshly built Mrrp in QEMU |
| `cargo xtask test [SCENARIO…]` | M0 | Runs the scenarios in that VM, one boot each |
| `cargo xtask lint` | M0 | Checks the formatting, runs Clippy with warnings denied, then `deps` |
| `cargo xtask deps` | M0 | Checks `mrrpd`'s dependencies against the allow-list |
| `cargo xtask golden [--update]` | M5 | Renders the bundled themes and compares them with stored images |
| `cargo xtask memory` | M6 | Checks the memory budget, and the daemon's growth over 200 logins. Takes 6 minutes |
| `cargo xtask dist [--for DISTRIBUTION]` | M7 | Builds what the two packages install, and lays it out in `target/dist`. With the PAM files for Arch, or for `debian`, `fedora` or `opensuse` |

- `vm` opens the VM's screen in a window. `--shell` puts a root shell in the terminal instead, and with `--window` you get both. `exit` ends the VM, and Ctrl+A X does when it hangs.
- `--gpu` gives the VM a graphics card with OpenGL, drawn by the host's GPU.
- `vm --theme NAME` shows one of the folders in `themes/`. All of them are in the VM's `/etc/mrrp/themes`.

## Fuzzing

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

## Repository layout

Mrrp is one Cargo workspace with nine small crates, plus `xtask` and the two programs that run in the test VM. The crates are separate mainly to keep dependencies apart: what the greeter needs must never end up in the daemon.

```text
mrrp/
├── Cargo.toml              # workspace, shared lints and profiles
├── rust-toolchain.toml     # pinned toolchain
├── crates/
│   ├── mrrp-core/          # config, session files, layouts, messages, seat state machine; no unsafe
│   ├── mrrp-sys/           # PAM, VTs, signalfd, pidfd, descriptor store
│   ├── mrrpd/              # daemon, worker, text greeter; also builds mrrp-exec
│   ├── mrrp-theme/         # Slint loader, @mrrp interface, options, translations, image scaling
│   ├── mrrp-greeter/       # KMS output, input, sandbox
│   ├── mrrp-preview/       # a theme in a desktop window, screenshots
│   ├── mrrp-cli/           # the `mrrp` command, and the template for new themes
│   ├── mrrp-greetd/        # bridge for foreign greeters
│   └── mrrp-dbus/          # org.freedesktop.DisplayManager front end
├── themes/                 # bundled themes: default, side-panel, penumbra
├── packaging/              # units, PAM files, D-Bus and SELinux rules, manual pages, PKGBUILD
├── fuzz/                   # fuzz targets, a workspace of its own
├── xtask/                  # cargo xtask vm | test | lint | deps | golden | memory | dist
├── tests/
│   ├── golden/             # pictures of the bundled themes
│   └── vm/
│       ├── init/           # the VM's first process
│       ├── etc/            # the VM's /etc skeleton
│       └── scenarios/      # what cargo xtask test runs in the VM
├── .github/workflows/      # CI
└── docs/                   # what you are reading; docs/README.md has the index
```

These are the ones that matter:

| Crate | Main dependencies |
| --- | --- |
| `mrrp-core` | `serde`, `toml`, `postcard`, `zeroize`; `proptest` for its tests |
| `mrrp-sys` | `libc`, `rustix`, `zeroize`, and the system's libpam |
| `mrrpd` | `mrrp-core`, `mrrp-sys`, nothing else |
| `mrrp-theme` | `slint`, `slint-interpreter`, `image` |
| `mrrp-greeter` | `mrrp-theme`, `drm`, `input`, `xkbcommon`, `libseat`, `udev`, `xcursor`, `landlock` |
| `mrrp-preview` | `mrrp-theme`, `winit`, `softbuffer`, `clap` |
| `mrrp-cli` | `mrrp-core`, `mrrp-sys`, `mrrp-theme`, `clap`, `serde_json` |
| `mrrp-greetd` | `mrrp-core`, `mrrp-sys`, `greetd_ipc`, `serde_json` |
| `mrrp-dbus` | `mrrp-core`, `mrrp-sys`, `zbus` |

The previewer does not use Slint's own winit backend: that would bring another renderer and the desktop's scale. It draws with the greeter's code and only puts the result in a window.

## Build rules

- `mrrp-core` has `#![forbid(unsafe_code)]`. In `mrrp-sys`, every `unsafe` block carries a `// SAFETY:` comment, enforced by Clippy's `undocumented_unsafe_blocks`, and `unsafe_op_in_unsafe_fn` is denied everywhere. The greeter has a single one, in `seat.rs`, because libseat hands out descriptors as plain numbers. `cargo xtask lint`, which CI runs, turns every warning into an error.
- `cargo xtask deps`, a part of `lint`, reads `cargo tree` for `mrrpd` and fails when a crate outside the short allow-list in `xtask/src/deps.rs` appears.
- Release profile: `panic = "abort"`, `lto = true`, `opt-level = "s"`, `codegen-units = 1`. `mrrpd` comes out at about 830 kB, the greeter at 14.7 MB, font and default theme included.
- The fuzz targets need a nightly compiler to run, but `cargo xtask lint` checks with the stable one that they still build.
- Slint is pinned to an exact version (`=1.19.1`). Themes depend on its behaviour, so upgrading it is a deliberate change with new golden images.
- File descriptors are always `OwnedFd` or `BorrowedFd`. One stray `close(4)` in the prototype closed the worker's own signal descriptor and hung every VT switch.
