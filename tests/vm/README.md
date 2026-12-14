# The test VM

`cargo xtask vm` and `cargo xtask test` boot this computer's own kernel and `/usr`, read-only, with the small `/etc` in this folder. Everything else in the VM is in its memory and gone afterwards. It has no network. [Testing](../../docs/development/testing.md) has the list of scenarios, and how QEMU is started.

| Folder | What it is |
| --- | --- |
| `init/` | The VM's first process: mounts `/usr`, copies `/etc`, starts systemd |
| `etc/` | The VM's `/etc`. `xtask` adds Mrrp's unit, PAM files and user from the package, and `ld.so.cache` and the font configuration from the host |
| `scenarios/` | The program that `cargo xtask test` runs in the VM |

Inside the VM, `/share/bin` has the freshly built programs, `/share/package` has everything that `cargo xtask dist` would lay out for the package `mrrp`, and what is written to `/out` ends up in `target/vm/out` on the host. The VM's log is written there as `journal.log` when a root shell or a scenario ends.

## Logging in

`cargo xtask vm` shows Mrrp's login screen. The user is `tester`, the password `mrrp`, and `sudo` takes the same. The keyboard layout is `us`. Super+M leaves Mango (`etc/mango/config.conf`). Root has no password and cannot log in; use `cargo xtask vm --shell` for a root shell. `exit` ends the VM, and Ctrl+A X does when it hangs.

Mrrp reads its options from `MRRP_OPTIONS`. For the text login screen, in a root shell (`cargo xtask vm --shell --window`):

```bash
systemctl set-environment MRRP_OPTIONS=--text && systemctl restart mrrp
```

The folders in `themes/` are in the VM's `/etc/mrrp/themes`, and `cargo xtask vm --theme NAME` shows one of them. To change the theme in a root shell:

```bash
/share/bin/mrrp theme apply side-panel && systemctl restart mrrp
```

The system users that packages need are not in `etc/passwd`: `systemd-sysusers` adds them at each boot.

The VM has only been tried on Arch, and `etc/pam.d` is Arch's. Another distribution needs its own PAM files at least.

## Adding a scenario

1. Write it in `scenarios/src/` and add its name in `scenarios/src/main.rs`. It runs as root, and fails by returning an error. `seat.rs` starts Mrrp, types on a virtual keyboard, reads what the login screen shows and asks logind about sessions. Most scenarios use the text login screen, because they can read it. Others use the graphical one with the help of `graphical.rs`, and go by the journal. `picture.rs` watches the screen and knows if there was a moment without a picture.
2. Add the name to `ALL` in `xtask/src/scenarios.rs`. A scenario has one minute. `Needs` in the same file is for those that take longer, and for those that have Mrrp start with the computer, after a boot splash. `MEMORY` is for those that `cargo xtask memory` runs.
3. Try it with `cargo xtask test NAME`, or by hand in `cargo xtask vm --shell` with `mrrp-scenarios NAME`.

The `shells` scenario needs the shells it is about: it says which of bash, zsh, fish and tcsh this computer does not have.

`etc/udev/rules.d/90-mrrp-vm.rules` makes a connector that is switched off in `/sys` look like a monitor that was unplugged.

Each scenario boots a VM of its own. Its files are in `target/vm/test/NAME`.
