# Memory

While a user is logged in, Mrrp is two sleeping processes. The target is at most 1 MiB of private memory for the daemon and 1.5 MiB for each session's worker. The greeter's share is zero, because it no longer exists.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## Budget

"Private" is the `Anonymous` line of `smaps_rollup`: memory that belongs to one process and cannot be dropped. PSS adds a fair share of files, such as program code, that the kernel can drop when it needs the space.

| Process | Target, private | Prototype *(VM)*: private | PSS | RSS |
| --- | --- | --- | --- | --- |
| `mrrpd` | 1,024 kB | 164 kB | 449 kB | 2,692 kB |
| Worker, per session | 1,536 kB | 840 kB | 4,815 kB | 8,296 kB |
| Greeter, login screen shown | 40,000 kB | 20,100 kB | 31,700 kB | 34,900 kB |
| Greeter, user logged in | 0 | 0 | 0 | 0 |

The prototype daemon had no config, no control socket and no state, so the targets leave room. This is what M8 has, as `cargo xtask memory` measures it *(VM)*:

| Process | Private | PSS | RSS |
| --- | --- | --- | --- |
| `mrrpd`, 10 s after a login | 188 kB | 639 kB | 2,868 kB |
| Worker, 10 s after a login | 856 kB | 5,036 kB | 8,848 kB |
| Greeter, login screen shown | 17,492 kB | 28,316 kB | 31,848 kB |
| The greeter's own worker | 372 kB | 1,551 kB | 4,616 kB |

The greeter's figures are for one monitor: the prototype's at 1080p with a wallpaper, M8's with the default theme. Two screen buffers of 8.3 MB come on top, in the graphics driver.

## Compared with SDDM

All measured in the same VM, with Mango running:

| Display manager | What stays | Private | PSS |
| --- | --- | --- | --- |
| SDDM, `DisplayServer=x11` | `sddm`, `sddm-helper`, `Xorg` | 32,816 kB | 78,831 kB |
| SDDM, `DisplayServer=x11-user` | `sddm`, `sddm-helper` | 5,180 kB | 24,707 kB |
| Mrrp prototype | `mrrpd`, worker | 1,004 kB | 5,264 kB |

At the login screen, SDDM's X server and greeter used 186,599 kB (PSS), against 31,700 kB for Mrrp's greeter.

## How it stays small

- **The greeter exits.** No amount of trimming competes with a process that is gone. Fonts, images, Slint and the keyboard tables go with it.
- **The daemon links libc and libpam, and nothing else.** It loads no PAM module and no NSS plug-in, and has no D-Bus library and no async runtime.
- **The worker is a new process, not a fork.** It inherits nothing from the daemon's heap.
- **The worker tidies up.** After starting the session it drops everything but the PAM handle and calls `malloc_trim(0)`.
- **One thread each.** One stack and one allocator arena.
- **Rare work is done by programs that end.** The daemon runs `systemctl poweroff`, `loginctl unlock-session`, or `busctl` to ask whether suspend is possible. Each costs a few milliseconds and leaves nothing.

Two ideas that do not help: a different allocator costs more than it saves at this size, and a static musl build cannot load PAM modules.

## The greeter's hidden companion

logind starts a `systemd --user` for every session of class `user` or `greeter`. For a login screen it is pure cost: 12.4 MB (RSS), until 10 s after the greeter has gone, and a later first frame.

Since version 258, systemd has a session class without it, `user-light`. The greeter still gets its devices and its runtime folder, and nothing else is started:

| Class of the greeter's session | `mrrpd` starts → login screen drawn *(VM)* |
| --- | --- |
| `greeter` | 340 to 390 ms |
| `user-light` | 227 to 238 ms |

The class is set in one line of `/etc/pam.d/mrrp-greeter`. Its side effect is that logind counts the login screen as a user's session, so a desktop may list `mrrp` among the logged-in users while one is shown.

## Keeping it that way

```bash
sudo grep -E '^(Rss|Pss|Anonymous):' /proc/$(pidof -s mrrpd)/smaps_rollup
```

`cargo xtask memory` logs in inside the VM, waits 10 s, reads these lines for every Mrrp process and fails above the budget. A second run logs in and out 200 times and fails if the daemon has grown by more than 64 kB, or has more files open, or if systemd keeps more for it than after the first login.

The daemon grew by 16 kB in the last run *(VM)*: 188 kB after the first login, 204 after 50, and still 204 after 200. In two runs before that it was 28 kB.
