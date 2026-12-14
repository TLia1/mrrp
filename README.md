# Mrrp

A display manager for Linux: it draws the login screen, checks who you are, starts your session and gets out of the way. Themes can look like anything, and almost nothing stays in memory while you work.

- **Always a picture.** The boot splash stays until the login screen is there, and that stays until the desktop has drawn something.
- **Themes are folders.** Changing the theme is one line. If it is broken, the default theme takes over, and if the graphics fail, a text prompt.
- **About 1 MB of private memory** is all that Mrrp takes while somebody is logged in: the login screen is gone by then.
- **Sessions outlive it.** Yours goes on if Mrrp is restarted, updated or killed.
- **No X server and no compositor** for the login screen, on every monitor.

**Status: everything for 1.0 is written, and waits for real computers.** All of this works, but so far only in a virtual machine: [none of them](docs/hardware.md) has passed the checklist, and nobody else has [reviewed the part that runs as root](docs/development/review.md). Try it in the virtual machine or [on a spare VT](docs/install.md#trying-it-on-a-spare-vt) first, and keep your display manager installed. It starts Wayland and X11 sessions. [Milestones](docs/development/milestones.md#m8--hardening-and-10) has what is still open.

## Trying it

In the virtual machine, with nothing installed (user `tester`, password `mrrp`). [Development](docs/development/README.md#what-you-need) says what this needs:

```bash
cargo xtask vm
```

As a package on Arch, from a copy of this repository:

```bash
install -Dm644 -t target/package packaging/PKGBUILD packaging/mrrp.install
```

```bash
makepkg --dir target/package --syncdeps --install
```

Nothing starts by itself. This looks at the computer, and says what to do:

```bash
mrrp doctor
```

[Installing](docs/install.md) has the rest: how to keep your settings from SDDM, how to make Mrrp the default, and how to go back.

## Themes

| `default` | `side-panel` | `penumbra` |
| --- | --- | --- |
| A clock and the password field in the centre | A panel on the left, in one colour | A port of Penumbra's SDDM theme, over mountains |

A theme is a folder with a [Slint](https://slint.dev) file. To see one in a window, with made-up users, that follows each change you save:

```bash
cargo run --release -p mrrp-preview -- themes/penumbra
```

[Themes](docs/themes.md) explains how to write your own. Any program that speaks greetd's protocol can be the [login screen](docs/other-greeters.md) as well.

## Documentation

| | |
| --- | --- |
| **Using it** | [Installing](docs/install.md) · [Configuration](docs/configuration.md) · [Commands and keys](docs/commands.md) · [Themes](docs/themes.md) · [Troubleshooting](docs/troubleshooting.md) |
| **Working on it** | [Development](docs/development/README.md) · [Testing](docs/development/testing.md) · [Roadmap](docs/development/roadmap.md) |
| **How it works** | [Design](docs/design/README.md) · [Architecture](docs/design/architecture.md) · [The handoff](docs/design/handoff.md) · [Security](docs/design/security.md) |

[The index](docs/README.md) has all of it, by what you want to do.

## Licence

[GPL-3.0-or-later](LICENSE).
