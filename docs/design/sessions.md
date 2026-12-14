# Users and sessions

Mrrp lists sessions from the same `.desktop` files as every display manager, and lists users from the system's user database. Both lists are only for display: what actually runs is looked up again by the worker, and PAM decides who may log in.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## Session files

- The folders are `wayland-sessions` and `xsessions` under `/usr/local/share` and `/usr/share`, in that order. The first file with a given name wins.
- A session's id is its file name without `.desktop`. X11 sessions get the prefix `x11:`, so `plasma` and `x11:plasma` can coexist.
- The keys used are `Name` (in the system's language), `Exec`, `TryExec`, `DesktopNames`, `Hidden` and `NoDisplay`. A session whose `TryExec` is missing is left out.
- `Exec` is split with the quoting rules of the Desktop Entry specification, and field codes such as `%U` are dropped. The command never goes through a shell.
- A session with `NoDisplay=true` is not offered, but `sessions.default` may name it. X11 sessions are not offered before [M8](../development/milestones.md#m8--hardening-and-10).

The greeter sends only the id. The worker reads the file again, as root, from folders only root can write.

## The session's environment

| Variables | Set by |
| --- | --- |
| `XDG_SESSION_ID`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS` | `pam_systemd`, when the session opens |
| `XDG_SEAT`, `XDG_VTNR`, `XDG_SESSION_TYPE`, `XDG_SESSION_CLASS`, `XDG_SESSION_DESKTOP` | The worker, before it opens the session, because `pam_systemd` reads them |
| `XDG_CURRENT_DESKTOP`, `DESKTOP_SESSION` | The worker, from the session file: `DesktopNames=mango;wlroots` becomes `mango:wlroots` |
| `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH` | The worker, from the user database |
| Everything in `/etc/profile`, `~/.profile` and the shell's own files | The login shell |

The last row needs care. People expect variables from their shell's login files to reach the desktop, and shells differ: fish does not read `/etc/profile`, and tcsh accepts `-l` only on its own. Mrrp solves this with `mrrp-exec`, a small program that runs as the user in three steps:

```rust
let error = match std::env::args().nth(1).as_deref() {
    // 1. Shells that do not read /etc/profile get it from sh first.
    None if !reads_profile(&shell) => Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"[ -r /etc/profile ] && . /etc/profile
                [ -r "$HOME/.profile" ] && . "$HOME/.profile"
                exec "$0" "$@""#)
        .args([&me, "shell", &shell])
        .exec(),
    // 2. A "-" in front of argv[0] makes any shell a login shell.
    None | Some("shell") => Command::new(&shell)
        .arg0(format!("-{shell_name}"))
        .args(["-c", &format!("exec {} session", me.display())])
        .exec(),
    // 3. The session itself, from its .desktop file.
    _ => Command::new(&session.program).args(&session.args).exec(),
};
```

The only text a shell ever sees is a fixed string without special characters, so there is nothing to quote. If `mrrp-exec` itself is in a folder whose name a shell could misunderstand, it refuses. The worker names the session in `MRRP_SESSION`, and the third step removes that variable again, together with what the shells leave behind (`SHLVL`, `OLDPWD`).

The `shells` scenario logs in with every shell that is installed out of bash, zsh, fish and tcsh. With bash, zsh and fish *(VM)*, variables from all the files arrived, in 23 ms *(laptop)*. tcsh is still to be tried.

| `sessions.environment` | Steps |
| --- | --- |
| `login-shell` | All three |
| `profile` | `sh` reads the two profile files, then the third step. The user's own shell is not involved |
| `clean` | Only the third step |

The login screen offers `clean` when a session dies at once, since a broken `config.fish` would otherwise lock its owner out. In the text greeter that is Ctrl+E.

## Users

- The greeter lists users itself, with `getpwent`, before it enters its sandbox. The daemon never asks: the lookup loads plug-ins (`nss_systemd`, `sssd`) that would stay in its memory.
- `nobody` (65534) is always hidden, and root cannot log in here unless `users.allow_root = true`.
- Pictures come from `/var/lib/mrrp/avatars`, then AccountsService, then `~/.face.icon` and `~/.face`. They are opened as the `mrrp` user, without following links, and must be regular files under 4 MiB. On Arch, home folders are closed to other users, so `mrrp avatar set picture.png` will be the dependable way; it is [not there yet](state-and-control.md#control-socket).

## Logging in twice

When the user already has a session, Mrrp unlocks it and switches to it. The worker asks logind for it right after the password was accepted (`loginctl show-user`, then `show-session`), so sessions that something else has started are found too, and the daemon speaks no D-Bus. It must be graphical, on `seat0` and not `closing`. After an autologin Mrrp only switches: a session that somebody has locked still takes a password.

Two graphical sessions of one user share a single `systemd --user` and one D-Bus, which most desktops do not support. `sessions.reuse = false` allows it anyway.

## The session worker

The worker turns an accepted password into a running session, and is the only Mrrp process with a reason to stay next to it. The order below was tested *(VM)*; most other orders show a console or lose the session.

### Opening a session

| Step | What | Why here |
| --- | --- | --- |
| 1 | Block `SIGCHLD`, `SIGTERM`, `SIGHUP` and two real-time signals, and read them from a `signalfd` | Nothing may arrive before there is someone to answer |
| 2 | Authenticate, check the account | |
| 3 | Receive a free VT number from the daemon (`VT_OPENQRY`) and open `/dev/ttyN` | An open VT counts as busy, so logind starts no getty on it |
| 4 | Clear it, hide the text cursor, then `KD_GRAPHICS` and `VT_PROCESS` | No text is ever drawn, and the kernel asks this process before switching away |
| 5 | Set `PAM_TTY` and the `XDG_*` variables | `pam_systemd` reads them in step 7 |
| 6 | `initgroups`, then `pam_setcred` | Modules may add groups of their own |
| 7 | `pam_open_session` | logind creates the session: 132 to 193 ms, mostly the user's service manager starting |
| 8 | Wait for `Go` | The daemon has made the VT active |
| 9 | Fork. The child becomes a session leader with the VT as its terminal, drops to the user, checks that it cannot go back, resets its signal mask and runs `mrrp-exec` | |
| 10 | Wipe the conversation, call `malloc_trim(0)`, sleep in `poll` | From here on the worker only waits |

The signals of step 1 stay blocked in everything the worker forks, and a PAM module may start a program of its own. `gnome-keyring-daemon` came up with `SIGTERM` blocked and held up the shutdown until systemd killed it *(VM)*. A `pthread_atfork` handler therefore resets the signals in every child.

The compositor takes the VT over through logind shortly after it starts. Until then the worker answers the kernel's questions, so Ctrl+Alt+F1 works even while a desktop is starting or stuck.

The child's output goes to the journal under the name `mrrp-session`. `journalctl -t mrrp-session` replaces the log file that other display managers leave in the home folder.

### Closing it

1. The session's first process exits. The worker reports the status to the daemon at once.
2. The kernel has hung up the terminal, so every call on the old descriptor fails with `EIO`. The worker opens `/dev/ttyN` again and puts it back into `KD_GRAPHICS` and `VT_PROCESS`.
3. It stays alive to answer the kernel when the daemon switches away.
4. Once the VT is in the background, it sets `KD_TEXT` and `VT_AUTO`, closes the PAM session, and exits. If the daemon has asked for them, it sends the last lines of the log just before it exits. The daemon does so after a session that did not work, which only it can tell: what counts is how long there was something to see.

logind also resets the VT when the session ends, at nearly the same moment. Whoever comes last wins, and a switch requested in between can be lost. The daemon simply asks again, as [the handoff](handoff.md#rules) describes.

The two can also take turns and leave the VT in graphics mode with automatic switching, in which the kernel refuses every switch. The worker looks for that every 20 ms until it is released, and takes the VT again.

logind may go on listing the session as `closing`. That is not Mrrp's doing: `gnome-keyring-daemon`, started by its PAM module, does not end with the session.

### X11 sessions

X11 is needed only for the session itself. `mrrp-exec` starts a rootless Xorg as the user on the session's VT, with `-displayfd` to learn the display number, then the window manager. When that exits, it stops the server. The worker sees one process and needs no X11 code.
