# Testing

Decisions are tested as pure functions in milliseconds, pictures as images, and everything that involves VTs, PAM or logind in the VM. Real hardware is left with what only it can show: drivers, monitors and suspend.

| Layer | Runs | Covers | Tools |
| --- | --- | --- | --- |
| Unit tests | Host, every commit | Configuration, session files, `Exec` quoting, options, messages | `cargo test` |
| Property tests | Host, every commit | The seat's state machine under events in any order | `proptest` |
| Fuzzing | Host, nightly | Configuration, session files, messages, greetd's JSON | `cargo-fuzz` |
| Golden images | Host, every commit | Bundled themes in 3 sizes and every phase | `mrrp-preview --screenshot` |
| VM scenarios | On a machine with KVM, not in CI yet | Real logins with the real kernel, logind, PAM and a compositor | `cargo xtask test` |
| Memory | With the VM scenarios | The [budget](../design/memory.md#budget), and growth over 200 logins | `cargo xtask memory` |
| Real hardware | Before each release | GPUs, several monitors, hotplug, suspend | A checklist |

## Seeing a gap

A gap of 10 ms is visible to the eye and invisible to a screenshot. The scenarios therefore run a small monitor in the VM. Every 0.4 ms it asks the kernel which framebuffer is on screen and which VT is active, and it logs each change. A scenario fails if a sample shows no framebuffer, or the console's, where a picture was expected. `/sys/kernel/debug/dri/0/framebuffer` says which program has made a framebuffer.

The monitor runs as a real-time thread. If it has not looked for 10 ms all the same, the scenario fails too, because a gap may have gone unnoticed. "Nobody has looked for 14 ms" therefore says that the computer was busy: run that scenario again. The monitor cannot see what a program has painted into its framebuffer: a black picture by Mango counts as a picture.

The monitor must give up DRM master right after opening the card (`DRM_IOCTL_DROP_MASTER`). The first process to open it becomes master, and the greeter could not draw.

## Scenarios

| Scenario | Passes when |
| --- | --- |
| `lost-switch` | A VT switch that the kernel forgot is asked for again and succeeds |
| `package` | The package's files, each in its place, are enough: `mrrp doctor` finds nothing wrong after `systemctl enable`, and the user gets in. A missing PAM file, a restricted service and an update that waits for a restart are found |
| `login` | The session is active on `seat0` with class `user` and type `wayland`, and there was no gap |
| `shells` | Variables from `/etc/profile`, `~/.profile` and the shell's own file reach the desktop with every installed shell; a shell that fails keeps nobody out |
| `choose-session` | The sessions that are installed and not hidden are offered, and user and session are remembered |
| `wrong-password` | The message appears within 50 ms, the next attempt waits for PAM's delay, `pam_faillock` has one record |
| `dbus` | "Switch user" on D-Bus: the bus starts `mrrp-dbus`, the user in front gets the login screen, nobody else does, and it is gone after 30 s |
| `keyring` | An autologin opens GNOME's keyring with the passphrase of the disk if that is the password too, and works without one |
| `distributions` | The PAM files for Debian, Fedora and openSUSE take the right password and not a wrong one, do an autologin, and nothing in them is unknown to PAM. Copies stand in for what those have in their shared files |
| `fingerprint` | Another method waits beside the password. The wrong finger is refused and the right one logs in, the password still works and ends the wait, and without PAM rules for it nothing changes. A script stands in for the reader |
| `abandon` | Choosing another user ends the first worker and leaves no `pam_faillock` record |
| `exit-at-once`, `crash-late` | The login screen is back and says why |
| `logout`, `log-in-again` | The right VT is in front, the greeter comes and goes |
| `switch-user` | Two users have a desktop each. `mrrp switch` goes to the login screen and to either of them, only for those who may. `mrrp status` shows each user their own session. A login screen that nobody needs leaves after `idle_exit` |
| `autologin` | The desktop is there without a password, once, or after each logout too |
| `broken-config` | The login screen, the journal and `mrrp check` say where the mistakes are, and logging in works |
| `root` | Root stays out, unless `users.allow_root` says otherwise |
| `daemon-kill`, `daemon-restart`, `daemon-stop-start` | The session never notices, twice in a row, and its later end is still seen. `daemon-kill` and `worker-kill` do the same to a session that has only just started, or only just drawn something |
| `worker-kill` | The desktop goes on, also when the daemon is killed after the worker, and the login screen comes when it ends |
| `broken-service` | A text login on tty1 after five failures |
| `x11-session` | An X11 session gets a server that runs as the user and has a key. It reads the files that X11 desktops expect, and ends with its desktop, with its server, and when somebody ends it. The next one works |
| `graphical-login` | The first frame of the graphical login screen comes within 400 ms of its start. A wrong password, a right one, a session that ends at once and a logout each leave it ready for the next login |
| `accent` | A password with a dead key and a Latin-9 keyboard (`pêche`) is accepted |
| `vt-switches` | 50 switches away and back, half of them as fast as the kernel can. It is the same greeter, with the same number of open files, and it takes the password |
| `hotplug` | Another card and its monitor come and go, then there is no monitor at all, then one again |
| `suspend` | The VM sleeps, and the greeter notices and goes on. Only once per boot: QEMU's PC does not sleep a second time |
| `hanging-greeter`, `crashing-greeter` | The default theme, then the text greeter takes over and lets the user in |
| `themes` | The theme from `mrrp.toml` is shown in its sandbox, mistakes in its options are in the journal, Ctrl+Alt+Backspace brings the default theme for one login, and `mrrp theme apply` changes one name |
| `broken-theme`, `no-fonts` | The login screen is there at once, with the default theme or the built-in font, and takes the password |
| `language` | The login screen is in the language of `/etc/locale.conf`: PAM's question, Mrrp's texts, and what the theme has translated |
| `frozen-theme` | A theme that hangs from the start or after a key press is replaced by the default one within 20 s |
| `power` | The login screen's buttons do what `greeter.power` allows, and nothing else |
| `greeter-command` | A greetd greeter logs in with a wrong and a right password, and the default theme replaces one that fails |
| `no-picture` | A session that draws nothing for `start_timeout` is left, goes on, and is there again after the next login |
| `plymouth`, `plymouth-autologin`, `plymouth-failure` | No gap between the splash and the login screen, the desktop, or the message that autologin has failed, and the splash is gone |
| `plymouth-text`, `plymouth-hanging`, `plymouth-early` | The text greeter can be read, a splash that hangs keeps nobody out, and one that has not shown anything yet never does |
| `stall` | Each process in turn is stopped for 2 s at each step of the handoff; every run ends on a login screen or in a session |
| `hundred-logins` | 100 logins and logouts, and never a gap on the way to the desktop |

`stall` is the test that would have found SDDM's black screen. At the end of a session it stops the worker just before the daemon asks for the switch, makes sure that the switch waits, and expects the login screen 2 s later.

## Real hardware

[Hardware tests](../hardware.md) has the checklist and the list of machines. The checklist covers the first login after boot, logout, user switch, wrong password, suspend and monitors that come and go on the login screen and in a session, the keyring, `sudo` and polkit, 50 VT switches and a restart of Mrrp. A phone filming at 240 frames per second shows any gap the monitor program cannot see.

## The test VM

The VM boots the laptop's own kernel and `/usr`, read-only, with a small `/etc` of its own. There is no disk image to build, nothing to download and no root needed. From power-on to the test service takes about 3 s, and most scenarios 5 to 25 s with the boot. `stall` takes 4 minutes, `hundred-logins` 3, and all of them together 14. [`tests/vm/README.md`](../../tests/vm/README.md) says how to log in and how to add a scenario.

This is what `cargo xtask test lost-switch` starts, in `target/vm/test/lost-switch`:

```bash
qemu-system-x86_64 -name Mrrp -nodefaults -no-user-config -no-reboot \
  -machine q35,accel=kvm -cpu host -smp 4 -m 4G -nic none \
  -kernel "/usr/lib/modules/$(uname -r)/vmlinuz" -initrd initrd.img \
  -append "console=ttyS0 loglevel=4 panic=-1 systemd.show_status=0 plymouth.ignore-serial-consoles systemd.getty_auto=no systemd.wants=mrrp-scenario@lost-switch.service" \
  -fsdev local,id=usr,path=/usr,security_model=none,multidevs=remap,readonly=on \
  -device pcie-root-port,id=port0,chassis=0 \
  -device virtio-9p-pci,fsdev=usr,mount_tag=usr,bus=port0,x-pcie-pm-no-soft-reset=on \
  -fsdev local,id=share,path=share,security_model=none,multidevs=remap,readonly=on \
  -device pcie-root-port,id=port1,chassis=1 \
  -device virtio-9p-pci,fsdev=share,mount_tag=share,bus=port1,x-pcie-pm-no-soft-reset=on \
  -fsdev local,id=out,path=out,security_model=none,multidevs=remap \
  -device pcie-root-port,id=port2,chassis=2 \
  -device virtio-9p-pci,fsdev=out,mount_tag=out,bus=port2,x-pcie-pm-no-soft-reset=on \
  -device pcie-root-port,id=port3,chassis=3 \
  -device virtio-vga,xres=1920,yres=1080,bus=port3,x-pcie-pm-no-soft-reset=on -display none \
  -device pcie-root-port,id=port4,chassis=4 \
  -device virtio-keyboard-pci,bus=port4,x-pcie-pm-no-soft-reset=on \
  -device pcie-root-port,id=port5,chassis=5 \
  -device virtio-mouse-pci,bus=port5,x-pcie-pm-no-soft-reset=on \
  -qmp unix:qmp.sock,server=on,wait=off -serial file:serial.log
```

- `x-pcie-pm-no-soft-reset` lets the virtual devices remember everything while the VM sleeps, or it would wake up without its `/usr`. It needs a PCI Express port for each.
- `cargo xtask vm` uses `target/vm` itself, and `-display gtk` for the window. With `--shell`, the serial port is on the terminal (`-serial mon:stdio`).
- `systemd.wants=` chooses what the VM is for: a scenario, the root shell, or Mrrp on VT 1.
- `share` holds the package as `cargo xtask dist` lays it out, the `/etc` skeleton with some of its files in it, the host's font configuration and font cache, and the new binaries, and `out` receives logs: `journal.log` when a shell or a scenario ends, and from a scenario also `scenario.log` and `result`.
- If an update has removed the running kernel's files, the newest installed kernel is booted.
- The initramfs contains one static Rust program and four kernel modules (`netfs`, `9pnet`, `9pnet_virtio`, `9p`). A module that is built into the kernel is left out.
- Scenarios type on a keyboard that they create inside the VM with `uinput`, so they can time what follows a key. It sends key positions, so the guest's keyboard layout matters. QMP's `send-key` does the same from outside.
- Pictures come from QMP's `screendump`, which works with `virtio-vga` but writes no file with `virtio-vga-gl`. That one is therefore only used with `--gpu`, with `-display egl-headless,rendernode=/dev/dri/renderD128` when there is no window.
