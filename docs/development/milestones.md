# Milestones

The steps of each milestone in the [roadmap](roadmap.md). All that can be built and tried in a VM is there, up to [M8](#m8--hardening-and-10). What M3, M4, M7 and M8 ask for on real computers, and from other people, is [still open](roadmap.md#what-is-left-for-10).

The steps inside a milestone are in working order: each one can be tested before the next begins. "Watch out" lists what went wrong in the prototypes.

## M0 · Foundations

An empty project that builds, and a VM that boots your own system in seconds. The VM comes first because everything later is tested in it.

1. Create the workspace and the crates from [Repository layout](README.md#repository-layout), with this root `Cargo.toml`:

    ```toml
    [workspace]
    resolver = "3"
    members = ["crates/*", "tests/vm/init", "tests/vm/scenarios", "xtask"]

    [workspace.package]
    version = "0.1.0"
    edition = "2024"
    rust-version = "1.100"
    license = "GPL-3.0-or-later"
    publish = false

    [workspace.dependencies]
    mrrp-sys = { path = "crates/mrrp-sys" }
    anyhow = "1.0.105"
    libc = "0.2.191"
    rustix = { version = "1.1.6", default-features = false, features = ["std"] }

    [workspace.lints.rust]
    unsafe_op_in_unsafe_fn = "deny"
    missing_debug_implementations = "warn"

    [workspace.lints.clippy]
    # Every `unsafe` block carries a `// SAFETY:` comment (docs/development/README.md, Build rules).
    undocumented_unsafe_blocks = "deny"
    multiple_unsafe_ops_per_block = "warn"

    # The resident daemon and worker: small, no unwinding.
    [profile.release]
    panic = "abort"
    lto = true
    opt-level = "s"
    codegen-units = 1
    strip = true
    ```

2. Write the VM's init in `tests/vm/init`: a static Rust program of about 80 lines. It loads the 9p modules, mounts a tmpfs as the new root with the host's `/usr` read-only inside, copies the `/etc` skeleton, and runs systemd.
3. Write the `/etc` skeleton in `tests/vm/etc`: `passwd`, `group`, `shadow` and `gshadow` with root and a test user, `nsswitch.conf`, `pam.d`, `os-release`, `machine-id`, `hostname`, `locale.conf`, `vconsole.conf`, `shells`, `profile`, and the units the tests need. `xtask` adds the host's `ld.so.cache`, and `systemd-sysusers` adds the system users at each boot.
4. Write `cargo xtask vm` and `cargo xtask test`: pack the initramfs, start QEMU with the command from [The test VM](testing.md#the-test-vm), collect the `out` folder.
5. Write `mrrp-sys::vt`: open a VT, set its display mode and switching mode, request a switch, answer the kernel, find a free VT, read the active one, and `switch_to` from [Rules](../design/handoff.md#rules). Write `mrrp-sys::signals`, the `signalfd` on which the kernel's questions arrive.
6. Write the first scenario, `lost-switch`, in `tests/vm/scenarios`. A VT's owner resets its mode while a switch is pending; the switch must be lost, a second request must work, and `switch_to` must recover by itself. This proves that the VM can test VTs at all.
7. Set up CI: `cargo xtask lint` (formatting, Clippy, the allow-list for `mrrpd`'s dependencies) and the unit tests. The VM scenarios run only locally for now.

**Done when** `cargo xtask vm --shell` gives a root prompt in under 10 s, and `lost-switch` passes.

**Watch out**

- The busybox in Arch's mkinitcpio has no `mount`, `insmod` or `switch_root`, hence Mrrp's own program. Link it statically with `-C target-feature=+crt-static`.
- Arch compresses kernel modules with zstd. Unpack them before packing the initramfs.
- systemd waits 5 s before a forced poweroff when the unit has failed. A shell ends with the status of its last command, so the shell's unit ignores it (`ExecStart=-`).

## M1 · First login

A complete login without any graphics: password, PAM, logind session, VT switch, Mango, logout. Most of the security-relevant code is written here.

1. Write `mrrp-sys::pam`: the 13 functions, the `Transaction` type, the conversation, and the `PAM_FAIL_DELAY` callback. Test it in the VM against a right, a wrong and an abandoned password.
2. Write the messages in `mrrp-core`, with a version number in the first one.
3. Write `mrrpd worker`, following [Opening a session](../design/sessions.md#opening-a-session) step by step. Let it run one fixed command for now.
4. Install the PAM files, the unit, and the sysusers and tmpfiles entries in the VM.
5. Write `mrrpd text-greeter`. It runs as `mrrp`, in a logind session of class `user-light`, on VT 1.
6. Write the daemon's loop: `epoll`, a `signalfd`, workers started from `/proc/self/exe` with their socket as descriptor 3, and a pidfd for each.
7. Add the VT switch with its deadline and its repeated request.
8. Add [Closing it](../design/sessions.md#closing-it): reopen the VT, hold it, release it in the background, close the PAM session.
9. Write the scenarios `login`, `wrong-password`, `abandon`, `exit-at-once`, `logout` and `broken-service`.

**Done when** `loginctl session-status` in the VM shows an active `wayland` session of class `user` on `seat0`, `sudo` and polkit work inside it, and the same works on a spare VT of the laptop.

**Watch out**

- Start the daemon as a service, never from a terminal. In a terminal it belongs to your session, and logind refuses to open another one for it.
- After dropping to the user, check that `setuid(0)` fails, and stop if it does not.
- Every descriptor needs close-on-exec. A leaked worker socket would hand the user a line to the daemon.
- Unblock all signals in the child before `exec`, or the desktop starts with them blocked. The same goes for what PAM modules fork.
- Write each line of the log in one piece. The daemon and its workers share a stream to the journal, and journald cuts a line where another process goes on.
- When a session is terminated, systemd sends its processes `SIGHUP` as well as `SIGTERM`. A worker that blocks only the second dies before it has closed the session.
- Mango changes `XDG_CURRENT_DESKTOP` for the programs it starts. To see what Mrrp has set, read Mango's own `/proc/PID/environ`.

## M2 · Configuration, users and sessions

Everything fixed in M1 becomes configurable, and the daemon's decisions move into one testable place.

1. Write `mrrp-core::config`: the layers, the typed getters, the list of problems with line and column. Add `mrrp check`.
2. Write the reader for session files. Test it with the files of Mango, Sway, Hyprland, Plasma, GNOME and uwsm.
3. Write `mrrp-exec` with its three steps, and test it with bash, zsh, fish and tcsh in the VM.
4. Move the decisions into `Seat::on` in `mrrp-core` and write the property tests.
5. List and filter users in the greeter, and add `state.toml`.
6. Go back to a running session when its user logs in again: `loginctl unlock-session`, then switch.
7. Add autologin and its PAM file.
8. Add `mrrp import-sddm`.
9. Add fuzz targets for configuration, session files and messages.

**Done when** no user, session or path is hard-coded, a user with fish gets the variables from `/etc/profile`, and the property tests run in CI.

**Watch out**

- `DesktopNames` is separated by semicolons and `XDG_CURRENT_DESKTOP` by colons.
- User lookups can block on the network when accounts come from a server. They belong in the greeter and the worker, never in the daemon.

## M3 · Graphical greeter

The login screen on a real display, with the built-in theme only.

1. Open the seat with `libseat`, wait for it to be enabled, and open the cards. Apply the `simpledrm` rule from [Finding the screens](../design/rendering.md#finding-the-screens).
2. Set up outputs: connectors, modes, CRTCs, two dumb buffers each. Show a plain colour first.
3. Implement Slint's `Platform` trait, with a `MinimalSoftwareWindow` per monitor and a pixel type for `XRGB8888`.
4. Draw into ordinary memory, copy the changed rectangles, flip pages.
5. Add input: libinput, xkbcommon with Compose, key repeat, lights, and Ctrl+Alt+F-keys.
6. Add the hardware cursor.
7. Connect the conversation: prompts in, answers out. Compile the built-in theme into the binary, along with a small font that goes into Slint's font collection.
8. Handle losing and regaining the seat, suspend, and hotplug. After each, set the mode again and redraw everything.
9. In the daemon: ping the greeter every 5 s. If it crashes twice, draws nothing or does not answer for 10 s, start the text greeter.

**Done when**, on a spare VT of the laptop, the first frame appears in under 400 ms, a password with an accent can be typed, an HDMI monitor can be plugged in and out, and 20 suspends and 50 VT switches leave it working.

**Watch out**

- When the VT is switched away, the next `page_flip` fails with `EACCES`, often before libseat reports it. Treat it as "paused".
- libseat must be told that the seat was released (`disable()`), or the VT switch hangs.
- Slint's `Platform` blinks the text cursor once a second by default (`cursor_flash_cycle`). Stop it while the display is off.
- libseat can miss a VT switch that is undone within about 50 ms ([Input and the event loop](../design/input.md)).
- `timerfd_settime` with `TFD_TIMER_CANCEL_ON_SET` fails with `ECANCELED` if the clock has jumped since the last call, as it does after a suspend. The timer is set nevertheless, but the news is used up.
- A text field in Slint loses the keyboard when it becomes invisible, and does not get it back by itself.
- logind hands out a device again only if the old descriptor was given back. Closing it is not enough.

## M4 · Handoff

The part that makes Mrrp feel different. Read [The handoff](../design/handoff.md) again before starting.

1. Write the gap monitor and make `login` fail on any gap. It will fail at first.
2. Prepare the session's VT before switching: clear, hide the cursor, graphics mode, `VT_PROCESS`.
3. Keep the greeter alive through the switch, with its last frame. Add the `starting` phase and `FarewellShown`.
4. Detect the session's first frame in the greeter and report `Covered`.
5. Add the settling time and the way back: switch, reason, the last lines of the log.
6. Take over from Plymouth, and end it on every path, autologin and failures included. Add the `plymouth` scenario.
7. Let the daemon own VT 1 while no greeter runs.
8. Write `stall`: stop each process with `SIGSTOP` for 2 s at every step.
9. Film a login on the laptop with a phone in slow motion.

**Done when** 100 logins in the VM show no gap, `stall` passes completely, and the film shows none on the laptop.

**Watch out**

- Send `FarewellShown` only after the last page flip has completed. The request alone is not enough.
- At logout, logind resets the VT at the same moment as the worker. The first switch request is sometimes lost, which is normal and covered by the repeat.
- Reap exited children immediately. A zombie that owned a VT blocks every switch.
- If the console shows up where the desktop's last frame should be, look for a `plymouthd` that is still running.
- A framebuffer that the greeter does not know may be the boot splash's and not the session's. The greeter has to look at what is on screen before the VT is switched.
- `plymouth deactivate` never returns if `plymouthd` hangs. The daemon must not wait for it without a limit.
- Whoever follows the journal hears of a line up to 250 ms late, because journald wakes its readers no more often than that. `stall` first stopped every process too late and passed without testing much. It now gets each line at once, through `ForwardToSyslog=yes`.
- A program that stops another one in a test may find the wrong one: between `fork` and `exec`, a child has its parent's name.

## M5 · Themes

From one built-in look to the engine described in [Themes](../themes.md).

1. Write `mrrp-theme`: the two-line root file, `@mrrp` served from memory, the edition, the list of problems.
2. Add options: read names and types from the compiled theme, convert values from TOML, report mismatches with their line.
3. Add `theme.toml` and the `[images]` step: scaling, blur, cache.
4. Write `@mrrp-widgets` and the two bundled themes, `default` and `side-panel`.
5. Write `mrrp-preview`, with reload on save, made-up data and `--screenshot`. Set up golden images.
6. Enter the sandbox before the theme is loaded. Test that reading, networking and starting programs fail.
7. Add the fallback to the default theme and Ctrl+Alt+Backspace. Write `broken-theme`, `frozen-theme` and `no-fonts`.
8. Port the Penumbra theme, with [Porting an SDDM theme](../porting-sddm-themes.md) as a guide.
9. Write `mrrp-greetd` and try it with tuigreet, ReGreet and a Quickshell greeter.
10. Add the GPU renderer, last, and only if a theme needs it.

**Done when** changing the theme is one line, the Penumbra port next to the SDDM original differs only in the clock's digit spacing, and no theme can prevent a login.

**Watch out**

- fontconfig needs `/var/cache/fontconfig` on the sandbox's reading list, or every start searches all fonts again.
- Options must be set before the first frame, and on every monitor's instance.
- Slint wants its fonts before its platform, and one platform per process. In the other order, the error speaks of "another thread".
- Slint's compiler removes a function that does nothing. The first theme written for `frozen-theme` did not freeze.
- A font's own tricks need neighbours. Inter raises a colon between two digits, so a colon alone in a box has to be raised by the theme.
- A second VT switch that is asked for while the kernel still draws the console of the first one is forgotten. `greeter-command` waits in between.
- Not done: ReGreet was not tried, and there is no GPU renderer.

## M6 · Small and permanent

The login screen now leaves after its work, and nothing can take a session down with it.

1. End the greeter after the settling time, and after `idle_exit` seconds when someone is logged in.
2. Start it on demand: VT 1 comes to the front, `mrrp switch`, or the last session ends.
3. Store each worker's socket with systemd, and take workers back at start. Hold a pidfd for each session's first process, for the case that its worker dies.
4. Make the worker drop everything it no longer needs, then compare its `smaps` with the budget.
5. Write `cargo xtask memory` and the run with 200 logins.
6. Write the control socket, `mrrp status`, `mrrp switch` and `mrrp log`.
7. Write the scenarios `daemon-kill`, `daemon-restart`, `daemon-stop-start`, `worker-kill`, `switch-user` and `log-in-again`.

**Done when** the budget holds in the VM, the daemon grows by less than 64 kB over 200 logins, and killing the daemon or the worker at any moment of a running session never ends it.

**Watch out**

- Nothing had to be trimmed for the budget: the worker has dropped its conversation and called `malloc_trim(0)` since M1. `cargo xtask memory` is there so that it stays this way.
- systemd closes a stored socket when the other end is gone, so a worker that has finished cleans up after itself.
- Keep the messages between daemon and worker stable. An upgraded daemon will meet workers started by the old one.
- systemd would close a stored pidfd as well, as soon as its process has ended, and the next daemon would never learn of it. `FDPOLL=0` keeps it.
- logind lists a session whose worker was killed as `closing`, and starts another one at the next login. For somebody who comes back, the daemon's own list counts.
- The seat's property test runs 2,000 cases each time, which is too few for a rare order of events. After a change to the seat, run millions, with a release build: `PROPTEST_CASES=1000000 cargo test --release -p mrrp-core seat::` takes a few minutes. That found a login screen that was sent away because of a worker that hung at the end of its session.
- `runuser` and `su` need files in `/etc/pam.d` as well. Without them they fail before they start anything, which a scenario that expects a refusal may take for one.

## M7 · Daily driver

Mrrp replaces SDDM on the laptop. Two weeks of real use find what no list of tests contains.

1. Write the `PKGBUILD` for `mrrp-git`.
2. Write `mrrp doctor`.
3. Go through the [hardware checklist](../hardware.md) on the laptop, with the panel alone and with an HDMI monitor on the NVIDIA GPU.
4. Replace SDDM, as described under [Installing](../install.md#making-it-the-default), and keep it installed.
5. Use it every day. Each surprise becomes a scenario before it is fixed.

**Done when** Mrrp has been the laptop's only display manager for two weeks, without going back.

Steps 1 and 2 are done. Steps 3 to 5 are open: they need the laptop and its user.

**Watch out**

- pacman refuses to install a file that is there already and belongs to no package. Whoever has tried Mrrp on a spare VT has three such files in `/etc/pam.d`.
- After an update, an old daemon starts the new login screen. If the messages between the two have changed, that refuses to talk to it, and so does the default theme: what is left is the text greeter. A restart of the service is enough, and sessions go on.
- The libraries of a package that was built here may be replaced by later versions with other names. Then nothing but the text greeter starts, until the package is built again. `mrrp doctor` asks `ldd`.
- `mrrp doctor` must not tell anybody to switch off another display manager while Mrrp's unit is not there.
- `systemctl list-unit-files` reads every unit there is, which took 7 s on the VM's shared folder. The links that `systemctl enable` makes say the same at once.

## M8 · Hardening and 1.0

From a display manager that works for one person to one that strangers can trust.

1. Add seccomp to the greeter.
2. Support X11 sessions through a rootless Xorg.
3. Run several PAM methods at once, for fingerprint readers.
4. Write `mrrp-dbus`.
5. Let autologin on encrypted disks open the keyring.
6. Translate Mrrp's own messages, and document `@tr` for themes.
7. Write PAM files for Fedora, Debian and openSUSE, and test with SELinux.
8. Write the theme guide and the manual pages.
9. Ask someone outside the project to review `mrrp-sys`, the daemon and the worker.
10. Run the checklist on at least three machines: a recent laptop, an older desktop, and one with a HiDPI screen.

**Done when** every machine in the list passes, the review's findings are fixed, and a theme author who has never seen the code has made a theme from the guide alone.

Steps 1 to 6 and 8 are done, and tried in the VM. So are the PAM files of step 7, with copies of what the other distributions have in their shared files. Open are SELinux, for which there are rules that nobody has compiled, and steps 9 and 10. There are [notes for the reviewer](review.md).

**Watch out**

- A system call that is not on the greeter's list must fail with `ENOSYS`, not end the process: a library that tries a new one first then takes the old one. After an update of Slint, libinput or the C library, look for refusals in the journal.
- Xorg does not need root if logind gives it the devices, and logind does that only for the VT that the server keeps as its terminal. Hence `-keeptty`. Its standard input is the VT for another reason: many distributions have a script in front of Xorg that lets only people at the console in.
- `pam_fprintd` in the password's own rules makes people wait for the reader before they can type. `mrrp doctor` says so.
- A method beside the password needs a worker of its own: a PAM module that waits for a finger cannot be interrupted, only killed.
- sd-bus replaces the text of an `AccessDenied` error with its own. What a user should read has to go out under another name.
- The kernel keeps the passphrase of the disk for a few minutes only. An autologin that comes later finds the keyring closed.
- `@include` in a PAM file is an addition of Debian's. Any other libpam takes it for a broken line and refuses everyone.
- Half of a setting from one file and half from another is worse than either. Where distributions put the locale in different files, the first one that says anything counts.
- `cargo xtask test distributions` cannot see what `pam_selinux.so` does: there is no SELinux in the VM.
- Not done: KWallet was not tried, and the German, Spanish and French texts have not been read by anybody who speaks these languages from birth.
