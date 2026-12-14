# Robustness and fallbacks

The rule is that there is always a way to log in. Each layer has a simpler one below it, and the last one is systemd's own text login. [Troubleshooting](../troubleshooting.md) has the same from the side of whoever sits in front of it.

| What fails | What happens |
| --- | --- |
| `mrrp.toml` missing or broken | Built-in defaults, and a banner with the line number |
| Theme broken or missing | The default theme and a banner |
| GPU renderer does not start ([not there yet](rendering.md#cpu-or-gpu)) | CPU renderer |
| Greeter crashes, hangs, or draws nothing | Started again with the default theme. The daemon pings it every 5 s and waits 10 s for an answer, because a greeter that hangs would also block Ctrl+Alt+F-keys |
| A foreign greeter ends by itself | The default theme, with a banner that says so |
| The default theme fails too, or there is no usable display | Mrrp's text greeter on VT 1, until the next `systemctl reload mrrp` |
| No keyboard | The login screen waits; one that is plugged in works at once |
| PAM file missing | The login screen says which file, and `mrrp doctor` explains |
| Worker crashes before the session exists | The login screen reports it and is ready for another try |
| Worker crashes during a session | The desktop keeps running, although logind lists its session as closing. The daemon notices when it ends and shows the login screen |
| `mrrpd` crashes, is restarted or stopped | Running sessions do not notice. A new daemon takes them back |
| `mrrpd` cannot start at all | After five attempts in 30 s, systemd starts a text login on tty1 |
| Everything looks fine but the theme is unusable | Ctrl+Alt+Backspace |

Each step down takes as long as it takes to notice *(VM)*. A greeter that crashes is replaced at once, one that hangs after 14.6 to 15.1 s. So a theme that hangs costs 15 s, and if the default theme hangs as well, the text greeter is there after 30. Each step lasts until the next `systemctl reload mrrp`, so a theme that fails does not cost 15 s at every logout. After Ctrl+Alt+Backspace, the next login screen has the theme from `mrrp.toml` again.

Three more rows were tested *(VM)*, with the unit file shown under [Packaging](../development/packaging.md#the-unit):

- `kill -9` on the daemon, `systemctl restart`, and `stop` followed by `start` all left Mango running.
- A daemon that always fails led to a text login.
- `kill -9` on the worker left Mango running as well, and switching to another VT and back still worked. logind ends the desktop in that case only if it is set to `KillUserProcesses=yes`.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## How a session outlives the daemon

1. The daemon gives systemd a copy of each worker's socket (`FDSTORE=1`), before the session's VT comes to the front. `FileDescriptorStorePreserve=yes` keeps it even while the service is stopped.
2. Workers belong to their session's scope and not to the service, so stopping the service does not touch them.
3. A worker whose daemon has gone simply goes on waiting for its session.
4. The new daemon receives the sockets, asks each worker who it is and which process it started, and continues.

The daemon also holds a pidfd for each session's first process. It normally hears from the worker that a desktop has ended, and the pidfd tells it when the worker cannot. Once a worker has died, systemd keeps the pidfd in place of the socket, so the next daemon still notices the desktop's end.

The next daemon cannot know whether a session has drawn anything yet, so it takes each one for a session that works. Whoever goes back to one that is still starting may see a moment of black.

What does not survive is the login screen. It ends with its daemon, and the next one starts another if it is needed. A password that was being typed has to be typed again.

If the daemon and a worker die at the same moment, the next daemon knows nothing of that desktop. It goes on, but its end is not noticed.

The question "who are you?" and its answer never change, and a test compares their bytes. The answer has the version of all other messages in it, so a new daemon can talk to a worker that started before an upgrade.

## The text greeter

`mrrpd text-greeter` asks for a name and a password on a plain console, over the same protocol as the graphical one. It needs no library, no font and no graphics driver. It is the first greeter to be written (M1), and afterwards it stays as the fallback. `mrrpd --text` uses nothing else.

[Commands and keys](../commands.md#keys-on-the-login-screen) has its keys.

Which users and sessions are offered, and which of them are selected, is decided in `mrrp-core` (`offer`), so that every greeter agrees.

## Logging

- Daemon, worker and greeter write to the journal, which adds the time to each line.
- Every change of a VT's mode or owner is logged. Black screens are impossible to debug without it.
- [`mrrp log`](../commands.md#mrrp-log) puts the last login together from the journal.
