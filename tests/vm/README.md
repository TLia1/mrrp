# The test VM

`cargo xtask vm` and `cargo xtask test` boot this computer's own kernel and `/usr`, read-only, with the small `/etc` in this folder. Everything else in the VM is in its memory and gone afterwards. It has no network.

| Folder | What it is |
| --- | --- |
| `init/` | The VM's first process: mounts `/usr`, copies `/etc`, starts systemd |
| `etc/` | The VM's `/etc`. `xtask` adds Mrrp's unit, PAM files and user from `packaging/`, and `ld.so.cache` from the host |
| `scenarios/` | The program that `cargo xtask test` runs in the VM |

Inside the VM, `/share/bin` has the freshly built programs, and what is written to `/out` ends up in `target/vm/out` on the host. The VM's log is written there as `journal.log` when a root shell or a scenario ends.

## Logging in

`cargo xtask vm` shows Mrrp's login screen. Enter takes the user in brackets. The user is `tester`, the password `mrrp`, and `sudo` takes the same. The keyboard layout is `us`. Super+M leaves Mango (`etc/mango/config.conf`). Root has no password and cannot log in; use `cargo xtask vm --shell` for a root shell. `exit` ends the VM, and Ctrl+A X does when it hangs.

The system users that packages need are not in `etc/passwd`: `systemd-sysusers` adds them at each boot.

The VM has only been tried on Arch, and `etc/pam.d` is Arch's. Another distribution needs its own PAM files at least.

## Adding a scenario

1. Write it in `scenarios/src/` and add its name in `scenarios/src/main.rs`. It runs as root, and fails by returning an error. `seat.rs` starts Mrrp, types on a virtual keyboard, reads what the login screen shows and asks logind about sessions.
2. Add the name to `ALL` in `xtask/src/scenarios.rs`.
3. Try it with `cargo xtask test NAME`, or by hand in `cargo xtask vm --shell` with `mrrp-scenarios NAME`.

The `shells` scenario needs the shells it is about: it says which of bash, zsh, fish and tcsh this computer does not have.

Each scenario boots a VM of its own. Its files are in `target/vm/test/NAME`.
