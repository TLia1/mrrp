# Security

Root's share of Mrrp is small, and it reads nothing complicated that anyone but root has written. Everything complicated, such as themes, fonts, images and keyboard tables, is handled by a process that has no rights worth stealing.

## Threat model

| Who | Could try to | What stops it |
| --- | --- | --- |
| Someone at the keyboard | Guess passwords | PAM's delay, which the daemon enforces, and `pam_faillock` |
| Someone at the keyboard | Get a shell from the login screen | No part of it can start a program. Other VTs ask for a password too |
| A hostile theme | Read files, start programs, send the password away | Slint gives themes no function for it, except `open-url`, which does nothing in Mrrp. The sandbox forbids it to the whole process as well |
| A greeter taken over through a broken font or image | Become root, or change what is started | It runs as `mrrp`, its messages are typed and limited in size, and it can only name installed sessions |
| A local user | Make root read or write the wrong file | Root opens nothing in a folder that others can write to |
| Someone who takes the disk out | Read it | Out of scope: use disk encryption |

A theme does see the password while it is typed, as any login screen must. It cannot send it anywhere, but it could show it. Install themes from people you trust.

## The greeter's sandbox

The greeter opens what it needs, then gives up the rest, before it loads the theme:

- **landlock** allows reading the theme, `/usr/lib` and `/usr/share`, the settings for fonts, keyboards and libinput in `/etc`, `/run/udev` and `/sys`, and writing only to `/var/cache/mrrp`. TCP is forbidden, and so are abstract sockets and signals to other programs. A unit test tries to read `/etc/passwd` and a home folder, to write, to connect and to start a program, and all of it is refused.
- **`no_new_privs`** makes setuid programs harmless.
- **seccomp** allows a list of about 120 system calls, in `crates/mrrp-greeter/src/sandbox.rs`. There is no `execve`, no `ptrace` and no `connect` on it, and the only sockets it can open are those that tell of new devices. All else fails with `ENOSYS`, as on an older kernel, so a library that tries something new falls back instead of ending the login screen. The kernel logs every refusal: `journalctl --boot --grep 'comm="mrrp-greeter"'`.
- Files outside the theme, such as avatars or a wallpaper named in `[theme_options]`, are opened before the sandbox closes and decoded after it.

A kernel without some of this gives as much as it can, and the greeter logs what is missing. The sandbox closes after the seat is open, because libseat needs its socket, and before the first file of the theme is read.

Landlock rules did not match files on the VM's shared folder (9p), so the VM copies themes to its own `/etc/mrrp/themes` first.

## Why the service itself is not sandboxed

Every session is a descendant of `mrrp.service` and inherits its restrictions. `NoNewPrivileges=` would break `sudo` on the desktop, and `PrivateTmp=` or `ProtectSystem=` would change what users see. Mrrp restricts the greeter and drops rights in the worker's child instead.

## SELinux

The daemon, its workers and the login screen run in `xdm_t`, as every display manager does, and `pam_selinux.so` sets the domain of the user for the next program that a worker starts, which is `mrrp-exec`. [`packaging/selinux`](../../packaging/selinux) labels the files for that. This is written after the policy of Fedora and [has not been tried](../install.md#selinux).

## Lessons from other display managers

| Flaw | What went wrong | Rule for Mrrp |
| --- | --- | --- |
| CVE-2026-25704, cosmic-greeter | A root daemon read files in home folders after dropping only part of its rights, and followed links | Root never reads home folders. Whoever drops rights drops groups, GID and UID, then checks |
| CVE-2026-25710, plasma-login-manager | A root helper changed and deleted files in a folder owned by the login screen's user | No folder of the `mrrp` user is ever opened by root |
| CVE-2025-62876, lightdm-kde-greeter | A root helper let the login screen's account rewrite LightDM's configuration, and so become root | All configuration and state belong to root, and the greeter has no way to change them |

Every file that comes from a user is opened with `O_NOFOLLOW | O_NONBLOCK`, checked with `fstat` on the open descriptor, and read up to a limit. Without those, a link, a FIFO or `/dev/zero` can stand in for a picture.

## Hygiene

- Passwords exist in two processes, the greeter and the worker, for as short a time as possible, in buffers that are wiped. They are never logged, and neither process can write a core dump.
- Slint keeps its own copy of the text field's contents, which Mrrp can clear but not wipe. The greeter's exit after login is what ends that.
- Parsers that read foreign input (session files, configuration, messages, greetd's JSON) are fuzzed from M2 on.
- Root has no permission to log in from the login screen unless the configuration says so.
