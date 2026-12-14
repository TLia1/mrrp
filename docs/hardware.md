# Hardware tests

The test VM checks every decision that Mrrp makes, but only with a virtual graphics card. What real drivers, monitors and sleep do is checked here, on real machines, before each release. 1.0 needs at least three: a recent laptop, an older desktop, and one with a HiDPI screen.

## Testing a machine

Install the package and make Mrrp the default ([Installing](install.md#making-it-the-default)). Try [the way back in](troubleshooting.md#getting-back-in) once before you need it. Then `mrrp doctor` has to end with "No problems.", and the computer has to be started anew.

If the machine has more than one graphics card, go through the list once for each card with a monitor on it. On a laptop, that is once with the panel alone and once with an external monitor.

| | What to do | Passes when |
| --- | --- | --- |
| 1 | Start the computer and log in | There is a picture from the boot splash to the desktop, with no black screen and no text |
| 2 | Log out, and log in again | The login screen is there at once, with your name and session selected |
| 3 | Type a wrong password, then the right one | It says so at once, and the right one works after the delay |
| 4 | Run `mrrp switch`, log in as somebody else, and go back | Both desktops are as they were left |
| 5 | Suspend on the login screen, and in a session | Each comes back with its picture, and the keyboard works |
| 6 | Plug a monitor in and out on the login screen, and in a session | The login form is always on a monitor that is there |
| 7 | Look at the desktop's keyring after a login | It is open, without another password |
| 8 | Use `sudo`, and something that polkit asks about | Both take the password |
| 9 | Switch VTs 50 times | The login screen and the desktop are still there, and take keys |
| 10 | Restart Mrrp from within a session | The session does not notice |
| 11 | Film a login and a logout with a phone, at 240 frames per second | No frame is black or has text between Enter and the desktop |

For 4, a second user is needed: `sudo useradd --create-home mrrptest && sudo passwd mrrptest`.

For 5, this suspends 20 times for 15 s each, on the login screen:

```bash
sudo sh -c 'chvt 1; sleep 2; for i in $(seq 20); do rtcwake --mode no --seconds 15 && systemctl suspend; sleep 20; done'
```

For 9, this goes to the login screen and back, and ends where it was started:

```bash
sudo sh -c 'here=$(fgconsole); for i in $(seq 50); do chvt 1; sleep 1; chvt "$here"; sleep 1; done'
```

For 10:

```bash
sudo systemctl restart mrrp.service
```

After 1 and 2, note how long things took. `mrrp log` has the time from the password to the desktop's first frame, and this has the login screen's own:

```bash
journalctl --boot --identifier=mrrp-greeter --grep='first frame'
```

Record the result below, with the version of the package (`pacman -Q mrrp-git`). What has failed gets a [scenario](../tests/vm/README.md#adding-a-scenario) in `tests/vm`, if the VM can show it, before it is corrected.

## On a spare VT

Two things can be checked before Mrrp is the default, while it runs [on a spare VT](install.md#trying-it-on-a-spare-vt). They are the gates of [M3 and M4](development/milestones.md#m3--graphical-greeter).

M3 asks for 50 VT switches and 20 suspends. Both commands begin with Mrrp's VT, and the first one ends on the VT where it was started:

```bash
sudo sh -c 'here=$(fgconsole); for i in $(seq 50); do chvt 8; sleep 1; chvt "$here"; sleep 1; done'
```

```bash
sudo sh -c 'chvt 8; sleep 2; for i in $(seq 20); do rtcwake --mode no --seconds 15 && systemctl suspend; sleep 20; done'
```

M4 asks for a film of a login: from Enter to the desktop, with a phone that takes 240 frames per second, once with the panel alone and once with an HDMI monitor. The login screen's last picture has to stay until the desktop is there. `journalctl` says how long that took ("has drawn its first frame after").

## Machines

| Machine | Graphics and monitor | Version | Result |
| --- | --- | --- | --- |
| HP Victus 15-fa1xxx, laptop | Intel Alder Lake-P (i915), panel 1920 × 1080 | | Open |
| The same | NVIDIA RTX 4060 Mobile (nvidia 620.85.02), HDMI 2560 × 1440 | | Open |

Add a row for each machine and driver, and keep the old ones when an update changes the result.

## Quirks

What a machine has needed, so that the next one like it is quick to diagnose: the machine, what went wrong, and what has helped.

*(None yet.)*
