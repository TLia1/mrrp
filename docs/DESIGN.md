# Mrrp Display Manager — Design Document

*As of 2026-12-13*

## Contents

1. [Vision and goals](#vision-and-goals)
2. [Key decisions](#key-decisions)
3. [What has been tried](#what-has-been-tried)
4. [Architecture](#architecture)
5. [Repository layout](#repository-layout)
6. [Configuration system](#configuration-system)
7. [Users and sessions](#users-and-sessions)
8. [Authentication](#authentication)
9. [The session worker](#the-session-worker)
10. [The handoff](#the-handoff)
11. [Memory](#memory)
12. [Rendering stack](#rendering-stack)
13. [Theme engine](#theme-engine)
14. [Input and the event loop](#input-and-the-event-loop)
15. [Persistence and control](#persistence-and-control)
16. [Security](#security)
17. [Robustness and fallbacks](#robustness-and-fallbacks)
18. [Tooling](#tooling)
19. [Testing strategy](#testing-strategy)
20. [Roadmap](#roadmap)
21. [Implementation steps](#implementation-steps)
22. [Switching from SDDM](#switching-from-sddm)
23. [Risks and open questions](#risks-and-open-questions)
24. [References](#references)

---

## Vision and goals

Mrrp is a display manager for Linux, written in Rust. It draws the login screen, checks who you are, starts your session and then gets out of the way. Its look comes from theme files, and almost none of it stays in memory while you work.

It keeps what makes SDDM pleasant, themes that can look like anything, and changes three things. The login screen is a separate program that exits once the desktop is on screen. Themes run in a sandbox and cannot break the login. The change from login screen to desktop never shows a black screen or a flash of text console.

**Goals**

- Theme everything: layout, colours, fonts, images, animations and text. A theme is a folder, and changing it is one line.
- Offer three levels of customisation: options in a TOML file, a theme of your own, or a completely different greeter program.
- Stay under 3 MiB of private memory while one user is logged in.
- Always have a picture on screen, from the boot splash to the desktop.
- Survive its own crashes and updates: they never end a running session.
- Never lock anyone out: a broken theme, config or driver degrades to something you can still log in with.
- Start Wayland and X11 sessions, without using an X server or a compositor for the login screen.
- Use the standard parts (PAM, logind, `.desktop` session files), so desktops, polkit, keyrings and screen lockers work unchanged.
- Be testable without rebooting: themes in a window, the whole login path in a virtual machine.

**Non-goals for 1.0**

- Systems without systemd. Mrrp relies on logind, the journal and the file descriptor store.
- Remote login (XDMCP, VNC, RDP).
- More than one seat. Data structures are per seat from the start, but only `seat0` is supported.
- Running SDDM's QML themes. They can be ported (see [Porting an SDDM theme](#porting-an-sddm-theme)).
- A lock screen, although the theme engine is built so that one can reuse it later.

**Where the numbers come from.** A number marked *(laptop)* was measured on your machine. One marked *(VM)* comes from small prototypes of Mrrp, run in a virtual machine that boots the laptop's own kernel, systemd, PAM and Mango. A *target* has not been measured. Memory is in kB as `/proc` reports it (1 kB = 1024 bytes).

## Key decisions

Mrrp is a small root daemon with one worker process per session, plus a login screen that draws straight on the display hardware and then exits. Each row below is settled for 1.0 unless the open questions say otherwise.

| Area | Decision | Why | Rejected |
| --- | --- | --- | --- |
| Language | Rust, with `unsafe` confined to one small crate on the root side | A root program that handles passwords and reads files written by others | C++ and Qt, as SDDM |
| Platform | Linux with systemd 254 or later; tested on 262 | `RestartMode=direct` and a persistent descriptor store make crashes harmless | elogind (after 1.0) |
| Processes | A resident daemon, one worker per session, a greeter that exits | Only the two small ones stay in memory | A daemon that exits completely: nobody would be left to answer a logout or a user switch |
| Concurrency | One thread and one `epoll` loop per process | Little memory, no ordering surprises | tokio, as greetd |
| Own messages | `SOCK_SEQPACKET` socket pairs carrying `postcard` | Whole messages, no socket file to protect, no text to parse as root | D-Bus, JSON over a stream |
| Login screen output | The greeter drives KMS itself | No X server or compositor to start, crash or leave behind | Xorg (SDDM's default), a Wayland compositor |
| Theme language | Slint 1.19, interpreted at run time | A real layout language with animations, usable from Rust, with a CPU renderer and no file or network access for themes | QML (see [Memory](#memory)); HTML; Catnip's fixed widget set, too limited for what SDDM themes do; egui and iced, which have no themes loadable at run time |
| Renderer | CPU by default, GPU on request | Earlier first frame, a third of the memory, no graphics driver in the login path | GPU only |
| Virtual terminals | The greeter has VT 1, each session has its own | The login screen's last picture can stay until the desktop draws | One shared VT, as greetd: the kernel puts the console back each time it is reused |
| Authentication | Linux-PAM through a hand-written binding of 13 functions, only in the worker | The existing crates are old or much larger than needed | PAM in the daemon: modules are arbitrary code and stay loaded |
| Config format | TOML | Readable, has comments, same as Catnip | INI as SDDM, KDL |
| Foreign greeters | greetd's protocol, spoken by a bridge process | tuigreet, ReGreet, gtkgreet and Quickshell's `Greetd` service already speak it | A public protocol of Mrrp's own |
| D-Bus | Not in the daemon | Saves memory in the process that never exits | `zbus` in the daemon |
| Session output | The journal | Rotated, searchable, no root process writing in home directories | `~/.local/share/…/session.log` |
| Licence | GPL-3.0-or-later | Same as Catnip; Slint is used under its GPL-3.0 option | MIT or Apache-2.0: the greeter binary would still be GPL |
| Names | Command `mrrp`, package `mrrp` | | |

## What has been tried

The risky parts of this design were built as throwaway prototypes before this document was written, about 1,750 lines in all. They showed that the design works, and they changed it in several places: the CPU renderer became the default, and the greeter lost the right to decide when it exits.

| Question | Result | Where |
| --- | --- | --- |
| Can the resident part stay small? | Daemon 164 kB and worker 840 kB of private memory during a Mango session | VM |
| Can the change to the desktop be seamless? | Yes: the login screen's last frame stayed 373 to 578 ms, until Mango's first frame | VM |
| What if Mrrp is killed, restarted or stopped? | Mango kept running each time, even without its worker, and a new daemon took the session back | VM |
| Is Slint's CPU renderer fast enough? | Yes: 5 to 7 ms for a full 1080p frame, 0.3 ms for a key press | Laptop, off-screen |
| Does a sandboxed Slint greeter work directly on KMS? | Yes: typed password, Mango started, 31,700 kB (PSS), first frame 141 to 167 ms after its start | VM |
| Can logout and user switching be clean? | Yes: 226 to 241 ms from logout to login screen, 155 to 177 ms when switching, no console text | VM |
| Does the Plymouth splash stay until the login screen? | Yes, with no gap | VM |
| Why did SDDM leave a black screen on 13 December? | Reproduced and explained, see [Why logins can go black](#why-logins-can-go-black) | VM |

Not tried yet: drawing on your real GPUs, X11 sessions and fingerprint readers. Several monitors, hotplug and suspend work with the VM's virtual hardware since M3, which says little about real drivers. [Risks and open questions](#risks-and-open-questions) lists what each could break.

## Architecture

Three processes matter: `mrrpd` decides, the session worker talks to PAM, and the greeter draws. Only the first two run as root, and only they stay while a user is logged in.

```mermaid
flowchart LR
    sys["<b>The system</b><br/>systemd, logind<br/>PAM<br/>virtual terminals<br/>KMS, libinput"]
    daemon["<b>mrrpd</b> (root)<br/>event loop<br/>VT switching<br/>starts the others"]
    worker["<b>mrrpd worker</b> (root)<br/>one per session<br/>PAM transaction<br/>starts the session"]
    greeter["<b>mrrp-greeter</b> (user mrrp)<br/>KMS output, input<br/>sandbox<br/>exits after login"]
    theme["<b>mrrp-theme</b><br/>Slint loader<br/>@mrrp interface<br/>options, images"]
    core["<b>mrrp-core</b> (no unsafe)<br/>config, session files<br/>messages<br/>seat state machine"]
    preview["<b>mrrp-preview</b><br/>theme in a window<br/>hot reload<br/>screenshots"]
    cli["<b>mrrp</b><br/>check, doctor<br/>themes<br/>status"]

    daemon --> sys
    worker --> sys
    greeter --> sys
    daemon --> core
    worker --> core
    greeter --> theme
    theme --> core
    preview --> theme
    cli --> theme

    style daemon stroke-width:3px
```

Arrows point from a part to what it uses. The greeter and the previewer share the theme code, so a theme that works in the window works at login.

### Processes

| Process | Runs as | Lives | Does | Never does |
| --- | --- | --- | --- | --- |
| `mrrpd` | root | Always | Watches the seat, switches VTs, starts workers and greeters, runs power actions | Reads themes, images or fonts; loads PAM or NSS modules; sees a password; speaks D-Bus |
| `mrrpd worker` | root | From the first password prompt to logout | One PAM transaction, one logind session, the session's first process | Serves a second user |
| `mrrp-greeter` | `mrrp` | While a login screen is needed | Runs the theme, draws, reads keyboard and pointer | Anything as root |
| `mrrp-exec` | The user | Tens of milliseconds | Builds the login-shell environment, then becomes the session | |
| `mrrp-greetd` | `mrrp` | While a foreign greeter runs | Translates greetd's protocol into Mrrp's | |
| `mrrp-dbus` | `mrrp-dbus` | Seconds, on demand | Answers `org.freedesktop.DisplayManager` for desktops that use it | |

The daemon and the worker are one executable of about 830 kB: the daemon starts `/proc/self/exe worker`. They share their code pages, and a running daemon keeps starting matching workers after the package was upgraded.

There is one worker per session for three reasons:

- logind ties a session to one process. A process that is already in a session cannot open a second one (`EBUSY`).
- PAM modules are arbitrary code that allocates, leaks and sometimes crashes. All of that ends with the worker.
- Abandoning a login must kill the process that asks for the password, as [Authentication](#authentication) explains.

### Messages

Each pair of processes shares an unnamed socket, so there is nothing on disk to connect to. The greeter's conversation with PAM has its own socket: the daemon creates the pair, gives one end to the worker and the other to the greeter, and keeps neither. Passwords therefore never pass through the process that lives forever.

```rust
/// Greeter to daemon. Each value is one datagram.
#[derive(Serialize, Deserialize)]
pub enum FromGreeter {
    FirstFrame,                                  // the boot splash may end
    Begin { attempt: u32, user: String, session: SessionId, clean: bool }, // open a PAM conversation
    Cancel,                                      // the daemon kills that worker
    FarewellShown,                               // the last frame is on screen
    Covered,                                     // the session has drawn its first frame
    Power(PowerAction),                          // mrrp.toml says whether it may
    DefaultTheme,                                // Ctrl+Alt+Backspace
    Alive,                                       // the answer to Ping
    BeginForeign { attempt: u32, user: String }, // from another greeter, see below
}

/// Daemon to greeter.
#[derive(Serialize, Deserialize)]
pub enum ToGreeter {
    Hello { version: u32, remembered: State },   // the first message; last user and sessions
    Conversation { attempt: u32 },               // carries the socket to the worker
    Starting { session: String, vt: u32 },       // accepted: play the farewell, then watch that VT
    Failed { reason: String, log: Vec<String> }, // the session died: say why
    Autologin { user: String, splash: bool },    // nobody has to type anything; Cancel stops it
    LoggedIn(Vec<String>),                       // who has a running session
    Notice(String),                              // why this is not the expected login screen
    Ping,                                        // every 5 s while a login screen is shown
    Exit,
}

/// Worker to greeter, on their own socket.
#[derive(Serialize, Deserialize)]
pub enum Prompt {
    Secret(String),
    Visible(String),
    Info(String),
    Error(String),
    Denied { retry_after_ms: u32 },
    Program,                                     // accepted: what shall it be? Only after BeginForeign
}
```

The greeter numbers its attempts. A `Conversation` may still be on its way when the user has already gone back to the name, and the number tells it apart from the next one.

These are all the messages of 1.0.

A session is named by its id, never by a command. [Other greeters](#other-greeter-programs) are the exception, and the daemon refuses `BeginForeign` from any other. A greeter that has been taken over can then start only what is installed in `/usr/share/wayland-sessions` and `/usr/share/xsessions`.

### The seat is a state machine

Every decision of the daemon lives in `mrrp-core`, as a pure function: events go in, actions come out. It opens no file and makes no system call, so it runs in unit tests and property tests without root.

```rust
impl Seat {
    /// The only place that decides what happens next.
    pub fn on(&mut self, event: Event, now: Instant) -> Vec<Action>;
}
```

Property tests feed it events in random order and check what must always hold:

- The VT in front always has a living owner.
- The greeter is never told to exit before the session covers the screen and has then survived its settling time.
- Whatever fails, the next state shows a login screen or a session.
- The login screen's VT is never without an owner, and the boot splash never outlives the first other picture.
- All of this stays true if, between any two events, the daemon is replaced by a new one that knows only what systemd has kept.

They found three flaws that no one had thought of. The kernel can give a VT's number to a new session before the old one's worker is gone, so "the session on VT 3 has ended" may be about the wrong one. When a switch back to a running session fails, the VT in front may have lost its session meanwhile, with nobody left to leave it. And the log of a session that has crashed may arrive when the next login is already under way, and must not be mistaken for that one's.

### Login flow

```mermaid
flowchart TD
    boot["systemd starts mrrpd"] --> auto{"Autologin?"}
    auto -- "no" --> greeter["Greeter starts on VT 1"]
    greeter --> prompt["Worker runs PAM,<br/>greeter shows its prompts"]
    prompt -- "wrong password" --> prompt
    prompt -- "accepted" --> already{"Already logged in?"}
    auto -- "yes" --> open
    already -- "no" --> open["Worker prepares a new VT<br/>and opens the session"]
    already -- "yes" --> back["Unlock that session<br/>and switch to it"]
    open --> handoff["Handoff: the login screen's last frame<br/>stays until the session draws"]
    handoff -- "session dies early" --> failed["Back to the greeter,<br/>with the reason"]
    failed --> prompt
    handoff -- "session is up" --> quiet["Greeter exits<br/>Daemon and worker sleep"]
    back --> quiet
    quiet -- "logout or user switch" --> greeter

    style quiet stroke-width:3px
```

Mrrp spends nearly all its life in the marked box, which is why the memory goal is about that state only.

## Repository layout

Mrrp is one Cargo workspace with nine small crates, plus `xtask` and the two programs that run in the test VM. The crates are separate mainly to keep dependencies apart: what the greeter needs must never end up in the daemon.

```text
mrrp/
├── Cargo.toml              # workspace, shared lints and profiles
├── rust-toolchain.toml     # pinned toolchain
├── crates/
│   ├── mrrp-core/          # config, session files, messages, seat state machine; no unsafe
│   ├── mrrp-sys/           # PAM, VTs, signalfd, pidfd, descriptor store
│   ├── mrrpd/              # daemon, worker, text greeter; also builds mrrp-exec
│   ├── mrrp-theme/         # Slint loader, @mrrp interface, options, image scaling
│   ├── mrrp-greeter/       # KMS output, input, sandbox
│   ├── mrrp-preview/       # a theme in a desktop window, screenshots
│   ├── mrrp-cli/           # the `mrrp` command, and the template for new themes
│   ├── mrrp-greetd/        # bridge for foreign greeters
│   └── mrrp-dbus/          # org.freedesktop.DisplayManager front end
├── themes/                 # bundled themes: default, side-panel, penumbra
├── packaging/              # unit, PAM files, sysusers, tmpfiles, PKGBUILD
├── fuzz/                   # fuzz targets, a workspace of its own
├── xtask/                  # cargo xtask vm | test | lint | deps | golden | memory, later dist
├── tests/
│   ├── golden/             # pictures of the bundled themes
│   └── vm/
│       ├── init/           # the VM's first process
│       ├── etc/            # the VM's /etc skeleton
│       └── scenarios/      # what cargo xtask test runs in the VM
├── .github/workflows/      # CI
└── docs/
```

A crate gets its dependencies in the milestone that first uses them. These are the ones planned:

| Crate | Main dependencies |
| --- | --- |
| `mrrp-core` | `serde`, `toml`, `postcard`, `zeroize`; `proptest` for its tests |
| `mrrp-sys` | `libc`, `rustix`, `zeroize`, and the system's libpam |
| `mrrpd` | `mrrp-core`, `mrrp-sys`, nothing else |
| `mrrp-theme` | `slint`, `slint-interpreter`, `image` |
| `mrrp-greeter` | `mrrp-theme`, `drm`, `input`, `xkbcommon`, `libseat`, `udev`, `xcursor`, `landlock` |
| `mrrp-preview` | `mrrp-theme`, `winit`, `softbuffer`, `clap` |
| `mrrp-cli` | `mrrp-core`, `mrrp-sys`, `mrrp-theme`, `clap`, `serde_json` |
| `mrrp-greetd` | `mrrp-core`, `mrrp-sys`, `greetd_ipc`, `serde_json` |
| `mrrp-dbus` | `zbus` |

The previewer does not use Slint's own winit backend: that would bring another renderer and the desktop's scale. It draws with the greeter's code and only puts the result in a window.

Build rules that matter from day one:

- `mrrp-core` has `#![forbid(unsafe_code)]`. In `mrrp-sys`, every `unsafe` block carries a `// SAFETY:` comment, enforced by Clippy's `undocumented_unsafe_blocks`, and `unsafe_op_in_unsafe_fn` is denied everywhere. The greeter has a single one, in `seat.rs`, because libseat hands out descriptors as plain numbers. `cargo xtask lint`, which CI runs, turns every warning into an error.
- `cargo xtask deps`, a part of `lint`, reads `cargo tree` for `mrrpd` and fails when a crate outside the short allow-list in `xtask/src/deps.rs` appears.
- Release profile: `panic = "abort"`, `lto = true`, `opt-level = "s"`, `codegen-units = 1`. `mrrpd` comes out at about 830 kB, the greeter at 14.7 MB, font and default theme included.
- The fuzz targets need a nightly compiler to run, but `cargo xtask lint` checks with the stable one that they still build.
- Slint is pinned to an exact version (`=1.19.1`). Themes depend on its behaviour, so upgrading it is a deliberate change with new golden images.
- File descriptors are always `OwnedFd` or `BorrowedFd`. One stray `close(4)` in the prototype closed the worker's own signal descriptor and hung every VT switch.

## Configuration system

Behaviour lives in `mrrp.toml`, looks live in a theme folder, and what Mrrp remembers lives in its own state file. No part of Mrrp changes a file you edit by itself: only `mrrp theme apply` does, when you run it. The `mrrp` user can write to none of them.

### Files

| Path | Contents | Written by |
| --- | --- | --- |
| `/etc/mrrp/mrrp.toml` | Behaviour and theme options | You |
| `/etc/mrrp/conf.d/*.toml` | Fragments, read after it in name order | You, other packages |
| `/etc/mrrp/themes/<name>/` | Your own themes; they win over packaged ones | You |
| `/usr/share/mrrp/themes/<name>/` | Packaged themes | Packages |
| `/usr/lib/mrrp/mrrp.toml` | Every key with its default and a comment, to read and copy from. Mrrp does not read it: the defaults are built in, and a test compares the two | The Mrrp package |
| `/etc/pam.d/mrrp`, `mrrp-greeter`, `mrrp-autologin` | PAM stacks | The package, the administrator |
| `/var/lib/mrrp/` | Last user and session, avatars set with `mrrp avatar` | `mrrpd`, as root |
| `/var/cache/mrrp/` | Wallpapers scaled to each monitor | The greeter only; root never opens it |
| `/run/mrrp/` | Control socket, last crash report, a note that autologin has had its turn | `mrrpd`, as root |

Later files win key by key. Arrays are replaced, not joined, so the result is easy to predict. `systemctl reload mrrp` reads everything again and applies it to the next login screen; one that is being used is left alone.

### mrrp.toml

```toml
# /etc/mrrp/mrrp.toml
version = 1                    # config format version, for future migrations

[greeter]
theme = "default"              # a folder in one of the two themes directories
renderer = "auto"              # auto (what the theme asks for) | cpu | gpu
power = ["suspend", "restart", "power-off"]   # offered before login; [] hides them
idle_exit = 30                 # seconds before an unused login screen goes away
                               #   while someone is logged in
# command = ["cage", "-s", "--", "my-greeter"]   # a greetd greeter instead of a theme

[theme_options]                # whatever the theme declares; see `mrrp theme options`
accent = "#cba6f7"
wallpaper = "wallpaper.png"    # relative to the theme, or an absolute path

[display]
scale = "auto"                 # auto | 1 | 1.5 | 2
primary = "auto"               # the monitor with the login form: auto | "eDP-1"
blank_after = 300              # seconds without input; 0 = never

[display.output.HDMI-A-1]      # per monitor, every key optional
mode = "2560x1440@144"
scale = 1
enabled = true

[cursor]
theme = "default"
size = 24

[input]
layouts = "system"             # "system" = set by localectl; or ["fr:latin9", "us"]
numlock = "keep"               # keep | on | off
repeat = { delay = 400, rate = 30 }
tap_to_click = true

[clock]                        # strftime formats, in the system's language
time = "%H:%M"
date = "%A %-d %B"

[users]
min_uid = 1000
max_uid = 60513
hide = []
hide_shells = ["/usr/bin/nologin", "/usr/bin/false"]
list = "auto"                  # auto (up to 7 users) | always | never (type the name)
remember = true                # preselect the last user and their last session
allow_root = false

[sessions]
default = "@last"              # "@last" or a session id such as "mango"
hide = []
environment = "login-shell"    # login-shell | profile (/etc/profile and ~/.profile) | clean
reuse = true                   # logging in again returns to the running session
start_timeout = 30             # seconds to wait for the session's first frame, 0 = forever

[autologin]
# user = "alice"
# session = "mango"
again = false                  # after a logout too, not only at boot
```

### Parser

- Parse in two passes, as in Catnip: text to a table with positions (`toml::de::DeTable`), then typed getters with defaults. The second pass collects every problem instead of stopping at the first.
- An unknown key is a warning, with a did-you-mean suggestion. A key of the wrong type is an error for that key only: its default applies, and so does the rest of the file.
- `mrrp check` runs the same code and prints the same messages, with the whole path of each file. It fails if there is an error, not if there are only warnings.
- The daemon needs about ten keys and drops the rest after reading. The greeter reads the files itself.

### When the config is broken

A file that is not valid TOML is skipped as a whole and the layer below it applies. The login screen shows one line such as `mrrp.toml:12:9 clock.time: expected a string, not a number`, and how many more there are. The journal has the full list. Logging in always stays possible, because every key has a built-in default.

### Coming from SDDM

`mrrp import-sddm` reads `/usr/lib/sddm/sddm.conf.d/`, `/etc/sddm.conf.d/` and `/etc/sddm.conf`, as SDDM does, then prints the equivalent `mrrp.toml`. It writes only what differs from Mrrp's defaults. What an administrator has set and Mrrp has no setting for is listed in a comment, with the reason.

| SDDM | Mrrp |
| --- | --- |
| `[General] DisplayServer`, `[Wayland] CompositorCommand` | Not needed: the login screen draws by itself |
| `[General] Numlock` | `input.numlock` |
| `[General] HaltCommand`, `RebootCommand` | Not needed: systemd does it |
| `[Theme] Current` | `greeter.theme` |
| `[Theme] CursorTheme`, `CursorSize` | `cursor.theme`, `cursor.size` |
| `[Theme] Font`, a theme's `theme.conf.user` | `[theme_options]` |
| `[Users] MinimumUid`, `MaximumUid`, `HideUsers`, `HideShells` | `users.min_uid`, `max_uid`, `hide`, `hide_shells` |
| `[Users] RememberLastUser`, `RememberLastSession` | `users.remember` |
| `[Users] ReuseSession` | `sessions.reuse` |
| `[Wayland] SessionCommand`, `[X11] SessionCommand` | `sessions.environment` |
| `[Autologin] User`, `Session`, `Relogin` | `autologin.user`, `session`, `again` |
| `[X11] DisplayCommand` (`Xsetup`) | Not needed: no X server behind the login screen |

## Users and sessions

Mrrp lists sessions from the same `.desktop` files as every display manager, and lists users from the system's user database. Both lists are only for display: what actually runs is looked up again by the worker, and PAM decides who may log in.

### Session files

- The folders are `wayland-sessions` and `xsessions` under `/usr/local/share` and `/usr/share`, in that order. The first file with a given name wins.
- A session's id is its file name without `.desktop`. X11 sessions get the prefix `x11:`, so `plasma` and `x11:plasma` can coexist.
- The keys used are `Name` (in the system's language), `Exec`, `TryExec`, `DesktopNames`, `Hidden` and `NoDisplay`. A session whose `TryExec` is missing is left out.
- `Exec` is split with the quoting rules of the Desktop Entry specification, and field codes such as `%U` are dropped. The command never goes through a shell.
- A session with `NoDisplay=true` is not offered, but `sessions.default` may name it. X11 sessions are not offered before M8.

The greeter sends only the id. The worker reads the file again, as root, from folders only root can write.

### The session's environment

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

### Users

- The greeter lists users itself, with `getpwent`, before it enters its sandbox. The daemon never asks: the lookup loads plug-ins (`nss_systemd`, `sssd`) that would stay in its memory.
- `nobody` (65534) is always hidden, and root cannot log in here unless `users.allow_root = true`.
- Pictures come from `/var/lib/mrrp/avatars`, then AccountsService, then `~/.face.icon` and `~/.face`. They are opened as the `mrrp` user, without following links, and must be regular files under 4 MiB. On Arch, home folders are closed to other users, so `mrrp avatar set picture.png` is the dependable way.

### Logging in twice

When the user already has a session, Mrrp unlocks it and switches to it. The worker asks logind for it right after the password was accepted (`loginctl show-user`, then `show-session`), so sessions that something else has started are found too, and the daemon speaks no D-Bus. It must be graphical, on `seat0` and not `closing`. After an autologin Mrrp only switches: a session that somebody has locked still takes a password.

Two graphical sessions of one user share a single `systemd --user` and one D-Bus, which most desktops do not support. `sessions.reuse = false` allows it anyway.

## Authentication

PAM does all the checking, inside the worker, and Mrrp only carries its questions to the login screen and the answers back. Nothing assumes that the question is "Password:", so one-time codes, expired passwords and fingerprint messages need no special code.

### The conversation

1. The greeter sends `Begin` as soon as a user is selected, not when a password has been typed.
2. The daemon starts a worker and gives both sides one end of a new socket.
3. The worker calls `pam_authenticate`. Each question arrives in the greeter as a `Prompt` and shows up in the theme as `Mrrp.prompt` and `Mrrp.prompt-secret`.
4. After success, the worker calls `pam_acct_mgmt`. If the password has expired, it calls `pam_chauthtok`, whose questions take the same route.
5. The worker reads `PAM_USER` back, because modules may change the name, and tells the daemon who logged in.

### Three rules that are easy to get wrong

Each was tested against Arch's default PAM stack *(VM)*.

| Rule | What happens otherwise |
| --- | --- |
| Cancel by killing the worker, never by returning an error from the conversation | The error counts as a failed attempt in `pam_faillock` and takes 2.5 s. Three cancelled prompts lock the account for 10 minutes. A killed worker leaves no record |
| Set `PAM_FAIL_DELAY` to a callback | A wrong password is reported after about 2 s, because libpam sleeps. With the callback the worker knows after 10 ms, and is told how long to wait |
| Keep the delay anyway | The login screen says "wrong password" at once, and the daemon starts no new attempt before the delay has passed |

`PAM_FAIL_DELAY` belongs to Linux-PAM. The callback receives the delay in microseconds, and the program that installs it becomes responsible for applying it.

### PAM files

`/etc/pam.d/mrrp`, for Arch, as used in the prototype:

```text
#%PAM-1.0
auth        include     system-login
-auth       optional    pam_gnome_keyring.so
-auth       optional    pam_kwallet5.so
account     include     system-login
password    include     system-login
-password   optional    pam_gnome_keyring.so use_authtok
session     include     system-login
-session    optional    pam_gnome_keyring.so auto_start
-session    optional    pam_kwallet5.so auto_start
```

`/etc/pam.d/mrrp-greeter` logs the `mrrp` user in without a password, and only root can start it:

```text
#%PAM-1.0
auth        required    pam_permit.so
account     required    pam_permit.so
password    required    pam_deny.so
session     optional    pam_loginuid.so
session     required    pam_systemd.so class=user-light
```

- `system-login` already brings `pam_loginuid`, `pam_keyinit`, `pam_systemd` and `pam_env` on Arch. Other distributions need their own files, so packages ship them and Mrrp compiles none in.
- The `-` in front of a line means that a module that is not installed is skipped silently.
- `class=user-light` keeps logind from starting a `systemd --user` for the login screen (see [Memory](#memory)). It needs systemd 258; older systems use `class=greeter`. The worker must leave `XDG_SESSION_CLASS` unset here, because the variable wins over the file.
- `mrrp-autologin` replaces the password check with `pam_permit` but keeps `pam_nologin`, `pam_shells` and `pam_faillock preauth`. On an encrypted disk, `pam_systemd_loadkey.so` passes the disk's passphrase on, so that the keyring opens without a password if the two are the same.

Autologin happens once after the computer was started, and after each logout with `autologin.again`. A note in `/run/mrrp` tells a daemon that was restarted, or started after an update, that the first time is over. While the autologin is under way, the login screen says so, and Esc stops it. If it fails, for example because the password has expired, the login screen says why and asks for a name.

### The binding

`mrrp-sys` declares the 13 functions it needs and wraps them in one `Transaction` type. What the wrapper must get right:

- The array of replies is allocated with `calloc` and each answer with `malloc`, because PAM frees them.
- The conversation data must not move while the transaction lives, so it is boxed.
- A panic must not unwind into C. The callbacks are `extern "C"` functions, in which Rust turns a panic into an abort. That is also the right end for an attempt: a worker that is gone leaves no record in `pam_faillock`.
- Answers use `Zeroizing`, and the worker sets `PR_SET_DUMPABLE` to 0 before the first question, so a crash cannot write a password to disk.

### Several methods at once

A fingerprint reader blocks `pam_authenticate` until a finger arrives, so a password typed meanwhile would be ignored. GDM's answer is to run one transaction per method at the same time, each with its own PAM service. Mrrp's design already fits: several workers for one greeter, the first to succeed opens the session, the others are killed. This comes with M8.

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

logind also resets the VT when the session ends, at nearly the same moment. Whoever comes last wins, and a switch requested in between can be lost. The daemon simply asks again, as the next section describes.

The two can also take turns and leave the VT in graphics mode with automatic switching, in which the kernel refuses every switch. The worker looks for that every 20 ms until it is released, and takes the VT again.

logind may go on listing the session as `closing`. That is not Mrrp's doing: `gnome-keyring-daemon`, started by its PAM module, does not end with the session.

### X11 sessions

X11 is needed only for the session itself. `mrrp-exec` starts a rootless Xorg as the user on the session's VT, with `-displayfd` to learn the display number, then the window manager. When that exits, it stops the server. The worker sees one process and needs no X11 code.

## The handoff

The handoff is the moment between the login screen and the desktop, and it is where display managers fail most visibly. Mrrp keeps the greeter alive, with its last picture on screen, until the session has drawn its own first frame.

### Sequence

```mermaid
sequenceDiagram
    participant G as Greeter (VT 1)
    participant D as mrrpd
    participant W as Worker (VT 2)
    participant K as Kernel and logind
    participant S as Session

    W->>D: password accepted
    D->>G: Starting
    Note over G: the theme plays its farewell
    D->>W: open VT 2
    W->>K: graphics mode, then open the PAM session
    W->>D: session open
    G->>D: FarewellShown (its last frame is on screen)
    D->>K: switch to VT 2, asking again every 50 ms
    K->>G: pause (the last frame stays visible)
    D->>W: Go
    W->>S: start the compositor
    S->>K: first frame
    G->>D: Covered
    Note over D: the session has been seen for 3 s
    D->>G: Exit
```

Opening the PAM session takes over 130 ms anyway, so the theme's farewell animation costs nothing if it is short.

The greeter knows that it has been covered because it keeps asking the kernel which framebuffer each display shows (`DRM_IOCTL_MODE_GETCRTC`). Reading that needs no special rights, even after the VT switch. It does so every 2 ms, only in this phase, and less often the longer it takes.

A framebuffer is the session's if the session's VT is in front and it was not there before. The greeter's own do not count, nor what it has seen while another VT was in front: the boot splash, a console, another user's desktop. The VT is looked up before and after the framebuffers, because the greeter may be stopped in between. Without a monitor there is nothing to see, and the session counts as covered once its VT is in front.

### Rules

Every rule below comes from a failure seen in the VM, unless it says otherwise.

1. **Prepare the new VT before switching to it.** Without graphics mode, the text console showed for 413 ms.
2. **The greeter stays until the session has drawn.** When it left first, the console showed for 400 ms.
3. **Never wait with `VT_WAITACTIVE`.** It has no timeout. Ask with `VT_ACTIVATE`, watch `/sys/class/tty/tty0/active`, ask again after 50 ms, and give up after 3 s.
4. **Only one process at a time changes a VT's mode.** Setting the mode silently cancels a switch that is pending. The cancelled switch never happened (waited 5 s); asking again took 1.1 ms.
5. **Graphics mode always goes with `VT_PROCESS` and a living owner.** With automatic switching, the kernel accepts the request and ignores it.
6. **Reap children at once.** The kernel still finds the PID of a process that has exited but was not waited for, and waits for its answer (from the kernel source).
7. **Reset a VT to text only when it is in the background.** Doing it in front flashed the console for 40 ms.
8. **After the switch, KMS errors are normal.** `page_flip` fails with `EACCES` once logind has taken the display away. The greeter treats that as "paused".
9. **The greeter reports, the daemon decides.** A compositor can draw one frame and crash, so being covered is not yet success.
10. **End the boot splash on every path.** A Plymouth that was left running painted the empty console over the desktop's last frame, for 250 ms, each time VT 1 came to the front.
11. **Judge the session by what can be seen.** The settling time starts at `Covered`, not when the session does. A compositor that takes 4 s to draw and crashes after one more has not worked.
12. **Only a greeter that is awake may take somebody away from a session.** If one hangs, its silence does not mean that the session has drawn nothing. At the end of `start_timeout` the daemon therefore pings it, and goes back only after an answer.

```rust
/// Switches to a VT, asking again for as long as the kernel has not done it.
pub fn switch_to(console: &Vt, target: u32, limit: Duration) -> Result<(), SwitchError> {
    let active = ActiveVt::open()?;                       // /sys/class/tty/tty0/active
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        console.activate(target)?;                        // VT_ACTIVATE; a lost one is repeated
        if active.wait_for(target, deadline.min(Instant::now() + ASK_AGAIN))? {
            return Ok(());
        }
    }
    Err(SwitchError::Stuck(target))
}
```

`ASK_AGAIN` is 50 ms. `wait_for` sleeps in `poll` until the `active` file reports a change. The daemon does the same in its event loop: `epoll` watches the file, and a timer repeats the request.

### What the prototype showed

| Change | On screen in between | Time *(VM)* |
| --- | --- | --- |
| Accepted password to Mango's first frame | Login screen | 555 to 597 ms, of which 175 to 229 ms are PAM and logind |
| Session that exits at once | Login screen | Back 4 ms after it exits, redrawn after 11 ms |
| Compositor that crashes after 1.4 s | Login screen, after Mango | Back in 116 to 131 ms |
| Logout to login screen | Black for 174 to 187 ms | 226 to 241 ms, of which up to 93 ms are Mango shutting down |
| User switch: key press to login screen | The desktop's last frame | 155 to 177 ms |
| Back to the running session | Login screen | 47 ms |

M4 was measured over 300 logins in three runs of `hundred-logins` *(VM)*. None had a gap. From Enter to Mango's first frame it took 369 to 682 ms, in each run half of them within 422 to 435 ms. At each logout, the screen was black for 59 to 156 ms, half of them within 82 ms. With themes and the sandbox (M5, one run), there was still no gap, half of the logins took up to 462 ms, and half of the logouts up to 88 ms. Since M6, a login screen is started anew after each logout from a session that has settled, and that costs nothing that can be seen: in two runs, there were 62 to 233 ms of black, half of them within 81 and 93 ms. Half of the logins took up to 436 and 502 ms, with other VMs at work beside them, and none had a gap.

In the same VM, SDDM with `DisplayServer=x11-user` showed nothing for 13 ms and then the text console for 400 ms at each login. With `x11` it had no gap either.

### When something goes wrong

| What happens | What Mrrp does |
| --- | --- |
| The session exits before it has been on screen for 3 s | Switches back, shows the exit status and the last five lines of its log, and offers to start it with a clean environment |
| The session draws nothing for `start_timeout` seconds | Switches back and says so. The session keeps running, and logging in again returns to it |
| The greeter hangs while it watches for the first frame | Kills it after 10 s without an answer. The session counts as one that works |
| The VT does not change within 3 s | Stays on the login screen with a message, closes the new session, and logs the state of both VTs |
| The greeter crashes during the handoff | Carries on: the switch does not depend on it. Nobody can tell any more whether the session draws, so all that counts is that it runs for 3 s |
| A theme's farewell animation never ends | Switches after 400 ms regardless |
| The boot splash does not let go within 2 s | Kills it: nobody else can draw while it has the display |

### Logging out and switching users

While no greeter runs, the daemon itself owns VT 1, in graphics mode. It is told within 0.3 ms when someone switches there, starts a greeter, and the old desktop's last frame stays until the login screen is drawn. Logging in as a user who is already there just switches back.

A greeter is started when somebody needs one, and leaves when nobody does:

| Starts | Leaves |
| --- | --- |
| VT 1 comes to the front, by Ctrl+Alt+F1 or `mrrp switch` | 3 s after the first frame of the session it has started |
| The last session has ended, even if another VT is in front | `idle_exit` seconds after somebody has gone from it back to a session |
| Another one has ended while it was needed | Never while VT 1 is in front, or while nobody is logged in |

A name that was typed and left there goes with it. When the daemon ends without a greeter, it gives VT 1 back as a text console, so that a text login can be seen there. The next daemon takes it again.

On logout the compositor closes the display, so the kernel shows its own empty buffer until the greeter draws. VT 2 is still in graphics mode, so this is black rather than text.

logind never starts a getty on VT 1, so Ctrl+Alt+F1 can always mean "login screen".

### From the boot splash

1. `plymouth deactivate` (21 ms): Plymouth lets go of the display but leaves its picture. It fails at once if there is no splash.
2. The daemon takes VT 1, in graphics mode.
3. The greeter starts and draws its first frame.
4. `plymouth quit --retain-splash`.

With autologin there is no login screen to draw. The greeter program still runs, but only to watch: it draws nothing, says goodbye as soon as it has the graphics cards, and reports the session's first frame. Step 4 follows then. Esc still stops the login, and Ctrl+Alt+F-keys work. If the login fails, or if no session has started after 5 s, the greeter draws after all and takes the place of the splash.

The text greeter needs the console, so it starts after a plain `plymouth quit`. The same happens when the service stops while the splash is there. A splash that does not answer within 2 s is killed.

The unit has `Conflicts=plymouth-quit.service`, otherwise systemd would end the splash first. This is GDM's method. What was on screen *(VM)*, in milliseconds since systemd could start `mrrpd`:

| Boot | The splash | Then |
| --- | --- | --- |
| To the login screen | Until 145 to 160 ms | The login screen |
| Autologin | Until 605 to 654 ms, the last 400 to 425 of them on the session's VT | Mango |
| Autologin of a user who does not exist | Until 148 to 168 ms | The login screen, which says so |

### Why logins can go black

On 13 December 2026, a login on your laptop ended in a black screen for 30 s, and SDDM then killed the session. The cause could be reproduced in the VM:

1. With `DisplayServer=x11-user`, SDDM tells the login screen's X server to stop, and at the same time its helper asks the kernel for the new VT.
2. While shutting down, X changes its VT's mode. If the switch is pending at that moment, the kernel forgets it (rule 4).
3. The helper waits in `VT_WAITACTIVE`, which has no timeout (rule 3). The session is never started, and X is already gone.

Twelve normal logins in a row worked. Pausing X for 1.5 s in the middle of its shutdown reproduced the black screen. On the laptop, X took 1.86 s to shut down that day, so there was plenty of time to lose the race. What ended the wait after about 30 s was not found.

The workaround now in your SDDM config, `DisplayServer=x11`, avoids the race. Its price is that the X server stays for the whole session, as the next section shows. In Mrrp, nothing is stopped until the switch is done.

## Memory

While a user is logged in, Mrrp is two sleeping processes. The target is at most 1 MiB of private memory for the daemon and 1.5 MiB for each session's worker. The greeter's share is zero, because it no longer exists.

### Budget

"Private" is the `Anonymous` line of `smaps_rollup`: memory that belongs to one process and cannot be dropped. PSS adds a fair share of files, such as program code, that the kernel can drop when it needs the space.

| Process | Target, private | Prototype *(VM)*: private | PSS | RSS |
| --- | --- | --- | --- | --- |
| `mrrpd` | 1,024 kB | 164 kB | 449 kB | 2,692 kB |
| Worker, per session | 1,536 kB | 840 kB | 4,815 kB | 8,296 kB |
| Greeter, login screen shown | 40,000 kB | 20,100 kB | 31,700 kB | 34,900 kB |
| Greeter, user logged in | 0 | 0 | 0 | 0 |

The prototype daemon had no config, no control socket and no state, so the targets leave room. This is what M6 has, as `cargo xtask memory` measures it *(VM)*:

| Process | Private | PSS | RSS |
| --- | --- | --- | --- |
| `mrrpd`, 10 s after a login | 184 kB | 605 kB | 2,932 kB |
| Worker, 10 s after a login | 852 kB | 4,894 kB | 8,680 kB |
| Greeter, login screen shown | 17,424 kB | 28,201 kB | 31,740 kB |
| The greeter's own worker | 376 kB | 1,513 kB | 4,432 kB |

The greeter's figures are for one monitor: the prototype's at 1080p with a wallpaper, M6's with the default theme. Two screen buffers of 8.3 MB come on top, in the graphics driver.

### Compared with SDDM

All measured in the same VM, with Mango running:

| Display manager | What stays | Private | PSS |
| --- | --- | --- | --- |
| SDDM, `DisplayServer=x11` | `sddm`, `sddm-helper`, `Xorg` | 32,816 kB | 78,831 kB |
| SDDM, `DisplayServer=x11-user` | `sddm`, `sddm-helper` | 5,180 kB | 24,707 kB |
| Mrrp prototype | `mrrpd`, worker | 1,004 kB | 5,264 kB |

At the login screen, SDDM's X server and greeter used 186,599 kB (PSS), against 31,700 kB for Mrrp's greeter.

### How it stays small

- **The greeter exits.** No amount of trimming competes with a process that is gone. Fonts, images, Slint and the keyboard tables go with it.
- **The daemon links libc and libpam, and nothing else.** It loads no PAM module and no NSS plug-in, and has no D-Bus library and no async runtime.
- **The worker is a new process, not a fork.** It inherits nothing from the daemon's heap.
- **The worker tidies up.** After starting the session it drops everything but the PAM handle and calls `malloc_trim(0)`.
- **One thread each.** One stack and one allocator arena.
- **Rare work is done by programs that end.** The daemon runs `systemctl poweroff`, `loginctl unlock-session`, or `busctl` to ask whether suspend is possible. Each costs a few milliseconds and leaves nothing.

Two ideas that do not help: a different allocator costs more than it saves at this size, and a static musl build cannot load PAM modules.

### The greeter's hidden companion

logind starts a `systemd --user` for every session of class `user` or `greeter`. For a login screen it is pure cost: 12.4 MB (RSS), until 10 s after the greeter has gone, and a later first frame.

Since version 258, systemd has a session class without it, `user-light`. The greeter still gets its devices and its runtime folder, and nothing else is started:

| Class of the greeter's session | `mrrpd` starts → login screen drawn *(VM)* |
| --- | --- |
| `greeter` | 340 to 390 ms |
| `user-light` | 227 to 238 ms |

The class is set in one line of `/etc/pam.d/mrrp-greeter`. Its side effect is that logind counts the login screen as a user's session, so a desktop may list `mrrp` among the logged-in users while one is shown.

### Keeping it that way

```bash
sudo grep -E '^(Rss|Pss|Anonymous):' /proc/$(pidof -s mrrpd)/smaps_rollup
```

`cargo xtask memory` logs in inside the VM, waits 10 s, reads these lines for every Mrrp process and fails above the budget. A second run logs in and out 200 times and fails if the daemon has grown by more than 64 kB, or has more files open, or if systemd keeps more for it than after the first login.

The daemon grew by 28 kB in each of two runs *(VM)*: 184 kB after the first login, 208 after 50, 212 after 100, and still 212 after 200.

## Rendering stack

The greeter opens the graphics card through logind, lets Slint draw the theme into ordinary memory, and copies only what changed to the screen. By default no GPU driver is involved, which keeps the login path short and predictable.

### Finding the screens

- The greeter opens its logind session with `libseat` and gets every device from it. It never opens a device node itself, and never needs root.
- During boot, the first card may be `simpledrm`, a stand-in on the firmware's framebuffer that vanishes when the real driver loads. The greeter skips it and waits up to 10 s for a card marked `boot_vga` or `boot_display`, then takes what there is. GDM does the same.
- Each connected monitor gets its preferred mode (or the one in `mrrp.toml`), a free CRTC, two dumb buffers, and its own instance of the theme.
- Monitors on different GPUs need nothing special. The picture is drawn in memory and copied to a buffer on the card that owns the monitor. On your laptop, the panel hangs on the Intel GPU and HDMI on the NVIDIA one.
- For the pointer, the monitors stand side by side, in the order in which the cards list them.
- Hotplug arrives through `udev`. If the monitor with the login form is unplugged, another one becomes `primary`. A monitor that refuses its configured mode gets its preferred one.
- After `blank_after` seconds without input, the displays are switched off. The next key or movement wakes them and does nothing else: nobody could see what it would do. Some monitors report themselves as unplugged while they are off, so hotplug is looked at only after waking.

### Drawing a frame

1. Slint draws the changed regions into a buffer in ordinary memory and reports which rectangles they were.
2. The greeter copies those rectangles, and those of the previous frame, to the back buffer. With two buffers, the back one is always a frame behind.
3. `page_flip` shows it. The next frame waits for the flip event.

Drawing straight into the screen's buffer looks simpler and is far slower, because blending has to read it back:

| One full 1080p frame *(laptop)* | Intel | NVIDIA |
| --- | --- | --- |
| Blend in ordinary memory | 3.0 ms | 3.9 ms |
| Copy to the screen's buffer | 0.29 ms | 5.8 ms |
| Blend directly in the screen's buffer | 296 ms | 3,240 ms |

When nothing changes, nothing is drawn. What remains on an idle login screen is the blinking text cursor, twice a second for a fraction of a millisecond, and the clock, about 1 ms a minute.

### CPU or GPU

Themes are the same for both renderers, so this is a setting and not a fork.

| *(laptop, 1080p, with a wallpaper)* | CPU, the default | GPU (FemtoVG on Intel) |
| --- | --- | --- |
| Process start to first frame | 64 to 88 ms | 161 ms |
| Memory (PSS), two monitors | 50,000 to 60,000 kB | 169,000 kB |
| Full repaint | 5 to 7 ms; 24 to 28 ms at 4K | Not measured |
| Rotation, scaling, background blur | No | Yes |

`renderer = "gpu"` is for themes that animate the whole screen at 4K or need those effects. It goes through GBM and EGL. If anything in that chain fails, the greeter starts again with the CPU renderer.

### Why not Slint's own KMS backend

Slint ships a backend called `linuxkms`. Version 1.19.1 does not fit a display manager:

- It drives one monitor only.
- It panics when its VT is switched away (`SeatEvent::Disable` is not implemented).
- It cannot change the keyboard layout, and does not handle Ctrl+Alt+F-keys.
- Its CPU path blends directly in the screen's buffer, the slow case above.

Mrrp implements Slint's public `Platform` trait instead. The prototype needed about 200 lines for output, input, the sandbox and the theme together.

### Images and fonts

- Slint's CPU renderer scales images without smoothing, which looks jagged. Mrrp therefore scales wallpapers and avatars itself, once per monitor size, with a good filter, and caches the result in `/var/cache/mrrp`.
- The cache also makes the start faster: 64 ms to the first frame instead of 82 to 88 ms with a 2560 × 1600 PNG.
- Text covers Latin, Cyrillic, Arabic, Hebrew, Devanagari and Thai, and colour emoji, as long as a font is installed. It uses the system's fonts through fontconfig.
- A theme can bring fonts with `import "fonts/Name.ttf";` in its `.slint` file.
- The greeter carries a small font of its own. On a system without any font, Slint 1.19.1 panics at the first text, even if the theme imports one. Adding the built-in font to Slint's font collection (`set_shared_collection`) fixes that, and a broken font file does no harm. Both were tried.
- `packaging/` runs `fc-cache -s` after installation. Without a font cache, the first start spends about 290 ms searching for fonts, and a VM without any font configuration took 1,500 ms. A second thread does this while the theme is being compiled.

### Performance targets

| Measure | Target | Prototype |
| --- | --- | --- |
| `mrrpd` starts → login screen drawn | under 400 ms | 227 to 238 ms *(VM)* |
| Greeter starts → first frame, with wallpaper | under 200 ms | 141 to 167 ms *(VM)* |
| Key press → updated frame | under 16 ms | 0.3 ms to draw it *(laptop)* |
| Password accepted → VT switched | under 250 ms | 175 to 229 ms *(VM)* |
| Moments without a picture during a login | 0 | 0 *(VM)* |

The built-in theme (M3, without a wallpaper) has its first frame 80 to 160 ms after the greeter's start, and 190 to 310 ms after `mrrpd`'s *(VM)*. The keyboard, the mouse and the pointer's image are opened only after it, which takes another 35 to 100 ms: nobody types before there is something to see.

## Theme engine

A theme is a folder with a `.slint` file, a short `theme.toml` and its assets. Slint's language describes layout, colours, states and animations, and a theme can place anything anywhere. What it cannot do is touch the network, other programs, or files outside its folder.

### Three levels of customisation

| Level | You edit | Good for |
| --- | --- | --- |
| Options | `[theme_options]` in `mrrp.toml` | Another wallpaper, colour, font or clock format, in a packaged theme |
| A theme | A `.slint` file, with ready-made parts or from scratch | Your own layout and behaviour |
| Another greeter | `greeter.command` | A login screen in any toolkit, or in a terminal |

### Theme folder

```text
themes/side-panel/
├── theme.toml
├── theme.slint
├── wallpaper.png
├── fonts/Inter-Light.ttf
└── preview.png             # for a gallery; Mrrp does not read it
```

```toml
[theme]
name = "Side Panel"
api = 1                        # version of the @mrrp interface
slint = "1.19"                 # Slint edition it was written for
entry = "theme.slint"
renderer = "cpu"               # cpu | gpu

[defaults]                     # options that are easier to set here than in the .slint file
wallpaper = "wallpaper.png"

[images]                       # prepared once per monitor, then cached
wallpaper = { fit = "cover" }
wallpaper-blurred = { from = "wallpaper", fit = "cover", blur = 32 }
avatar = { size = 96 }         # every user's picture
```

A blurred copy of the wallpaper, shown through a panel, gives the frosted-glass look without a GPU. It is computed once.

### The @mrrp interface

Everything a theme can know or ask for is in one global. This is version 1, as compiled and used in the prototype:

```slint
export enum Phase { idle, busy, prompt, starting, failed }
export enum PowerAction { suspend, hibernate, restart, power-off }

export struct User {
    name: string, label: string, initial: string,
    avatar: image, has-avatar: bool, logged-in: bool,
}
export struct Session { id: string, label: string, kind: string, }
export struct Layout { id: string, label: string, }

export global Mrrp {
    in property <[User]> users;
    in property <[Session]> sessions;
    in property <[Layout]> layouts;
    in-out property <int> user: 0;
    in-out property <int> session: 0;
    in property <int> layout: 0;

    in property <Phase> phase: idle;
    in property <string> prompt: "Password";   // PAM's question, whatever it is
    in property <bool> prompt-secret: true;
    in property <string> message;              // errors and information from PAM
    in property <string> notice;               // what is wrong with the configuration
    in property <bool> caps-lock;
    in property <string> time;
    in property <[string]> time-characters;
    in property <string> date;
    in property <string> hostname;
    in property <bool> can-suspend: true;      // also -hibernate, -restart, -power-off

    in property <bool> can-start-clean;        // a session has just failed, so offer:
    in-out property <bool> clean;              // without what the user's shell sets

    callback select-user(index: int);
    callback submit(answer: string);
    callback cancel();
    callback next-layout();
    callback power(action: PowerAction);
}
```

- `time-characters` is `time` in pieces, since Slint cannot take a string apart. A clock that puts each digit in a box of the same width does not move when the minute changes.
- `can-suspend` and its three sisters are true if the kernel can do it and `greeter.power` in `mrrp.toml` offers it. The daemon checks the second again, and runs `systemctl`.
- `prompt` and `phase` are enough for passwords, one-time codes and password changes. A theme that shows `prompt` supports them all.
- `starting` is the cue for a farewell animation. Mrrp waits for it to end, for at most 400 ms.
- Properties may be added within a version. Removing or changing one makes a new version, and Mrrp keeps the old one for themes that ask for it.

### A theme from ready-made parts

`@mrrp-widgets` brings the pieces every login screen needs: `LoginCard`, `PasswordField`, `Clock`, `SessionButton`, `PowerButtons`, `Action` and a `Style` global for colours and radius. This is a complete theme, with a coloured panel on the left:

```slint
import { Clock, LoginCard, PowerButtons, SessionButton, Style } from "@mrrp-widgets";

export component Greeter inherits Window {
    in-out property <color> accent <=> Style.accent;   // one option that recolours every part
    in property <length> panel: 520px;
    in property <bool> primary: true;              // set by Mrrp, once per monitor

    init => { Style.accent = #f5c2e7; Style.base = #11111b; }
    background: Style.base;
    default-font-family: "Inter";

    Rectangle { x: 0px; width: root.panel; background: root.accent.with-alpha(8%); }
    Clock { x: root.panel; width: parent.width - root.panel; y: parent.height * 36%; }
    if root.primary: LoginCard {
        x: (root.panel - self.width) / 2;
        init => { self.focus(); }
    }
    if root.primary: SessionButton { x: 32px; y: parent.height - 72px; }
    if root.primary: PowerButtons {
        x: parent.width - self.preferred-width - 32px;
        y: parent.height - 72px;
        height: 40px;
    }
}
```

### A theme from scratch

The parts are ordinary Slint code and a theme does not have to use them. This one is closer to your Penumbra login screen, and is the theme the prototype logged in with:

```slint
import { Mrrp, Phase, PowerAction } from "@mrrp";

component Action inherits Rectangle {
    in property <string> text;
    in property <color> ink;
    callback clicked <=> touch.clicked;

    width: label.preferred-width + 32px;
    height: 40px;
    border-radius: 20px;
    background: touch.has-hover ? ink.with-alpha(12%) : transparent;
    animate background { duration: 150ms; }

    label := Text { text: root.text; color: root.ink; font-size: 14px; }
    touch := TouchArea { }
}

component Login inherits Rectangle {
    in property <color> accent;
    in property <color> ink;
    in property <color> base;
    forward-focus: field;
    width: 360px;
    height: 250px;

    VerticalLayout {
        spacing: 16px;
        alignment: center;
        HorizontalLayout {
            alignment: center;
            Rectangle {
                width: 72px; height: 72px; border-radius: 36px;
                background: root.accent;
                Text { text: Mrrp.users[Mrrp.user].initial; color: root.base; font-size: 30px; font-weight: 600; }
            }
        }
        Text { text: Mrrp.users[Mrrp.user].label; color: root.ink; font-size: 20px; horizontal-alignment: center; }
        Rectangle {
            height: 48px; border-radius: 24px; background: #00000060; border-width: 1px;
            border-color: field.has-focus ? root.accent : root.ink.with-alpha(25%);
            field := TextInput {
                x: 20px;
                width: parent.width - 40px;
                vertical-alignment: center;
                color: root.ink;
                font-size: 16px;
                input-type: Mrrp.prompt-secret ? password : text;
                enabled: Mrrp.phase != Phase.busy;
                accepted => { Mrrp.submit(self.text); self.text = ""; }
            }
            if field.text == "": Text { x: 20px; text: Mrrp.prompt; color: root.ink.with-alpha(50%); font-size: 16px; }
        }
        Text {
            text: Mrrp.caps-lock ? "Caps Lock is on" : Mrrp.message;
            color: Mrrp.phase == Phase.failed ? #f38ba8 : root.ink;
            font-size: 14px;
            horizontal-alignment: center;
        }
    }
}

export component Greeter inherits Window {
    // Options: anything declared here can be set from mrrp.toml.
    in property <color> accent: #89b4fa;
    in property <color> ink: #cdd6f4;
    in property <color> base: #1e1e2e;
    in property <image> wallpaper;
    in property <bool> show-clock: true;
    // Set by Mrrp, once per monitor.
    in property <bool> primary: true;

    background: base;
    default-font-family: "Inter";

    Image { width: 100%; height: 100%; source: root.wallpaper; image-fit: cover; }
    Rectangle { background: @linear-gradient(180deg, transparent 40%, #000000b0 100%); }

    if root.show-clock: VerticalLayout {
        y: parent.height * 14%;
        alignment: start;
        Text { text: Mrrp.time; color: root.ink; font-size: 112px; font-weight: 300; horizontal-alignment: center; }
        Text { text: Mrrp.date.to-uppercase(); color: root.ink.with-alpha(80%); font-size: 16px; letter-spacing: 3px; horizontal-alignment: center; }
    }
    if root.primary: Login {
        y: parent.height * 52%;
        accent: root.accent; ink: root.ink; base: root.base;
        init => { self.focus(); }
    }
    if root.primary: HorizontalLayout {
        y: parent.height - 72px; height: 40px; padding-left: 32px; padding-right: 32px; spacing: 8px;
        Action { text: Mrrp.sessions[Mrrp.session].label; ink: root.ink;
            clicked => { Mrrp.session = Math.mod(Mrrp.session + 1, Mrrp.sessions.length); } }
        Rectangle { }
        if Mrrp.can-suspend: Action { text: "Suspend"; ink: root.ink; clicked => { Mrrp.power(PowerAction.suspend); } }
        Action { text: "Restart"; ink: root.ink; clicked => { Mrrp.power(PowerAction.restart); } }
        Action { text: "Shut down"; ink: root.ink; clicked => { Mrrp.power(PowerAction.power-off); } }
    }
}
```

### Options

A theme's options are simply the `in` and `in-out` properties of its `Greeter` component. Mrrp asks the compiled theme for their names and types, so there is no second list to maintain and no way for them to disagree.

| Slint type | In `mrrp.toml` |
| --- | --- |
| `string`, `bool`, `int`, `float` | The same in TOML |
| `length`, `duration` | A number: logical pixels, milliseconds |
| `color`, `brush` | `"#rrggbb"` or `"#rrggbbaa"` |
| `image` | A path, relative to the theme or absolute |
| A struct, an array | An inline table, an array |

- `mrrp theme options` prints names, types and current values, and `mrrp check` reports an unknown option or a wrong type with its line.
- An enum cannot be an option, because Slint's public API does not reveal its name. Use a string and compare it.
- Options are set right after the component is created, so a value copied from an option in `init` is too early. Linking with `<=>`, as the short theme does, is the way.

### Loading a theme

1. Mrrp writes a root file of two lines: it exports `Greeter` from the theme's entry file and `Mrrp` from `@mrrp`. Re-exporting matters: a wrapper component that inherits from the theme would hide its options.
2. It compiles that with `slint_interpreter::Compiler`, with `@mrrp` and `@mrrp-widgets` served from memory and the edition set to the theme's.
3. The result is shared: each monitor gets its own instance of it, created in well under 1 ms. In the VM, reading and compiling a theme takes 21 to 78 ms, the most right after the boot, while the fonts are searched in another thread.
4. Globals belong to an instance, so Mrrp sets every change of state on each one.

### What the CPU renderer cannot do

| Wish | With the CPU renderer | Instead |
| --- | --- | --- |
| Blur what is behind a panel | Not drawn | A blurred copy of the wallpaper from `[images]` |
| Rotate or scale an element | Ignored without a warning | Animate position, size, colour or opacity |
| Enlarge or shrink an image smoothly | Jagged | SVG for icons; let `[images]` prepare photos |
| Shadows, rounded clipping, linear and radial gradients, paths | Drawn | |

`mrrp check` looks for these names in every theme, since Slint itself says nothing. There is no GPU renderer yet: none of the bundled themes needs one, so step 10 of M5 was left out. A theme with `renderer = "gpu"` is drawn by the CPU, and `mrrp check` warns about it.

### Other greeter programs

With `greeter.command`, Mrrp runs any program that speaks greetd's protocol. `mrrp-greetd` sits in between: it owns the socket in `GREETD_SOCK` and speaks Mrrp's messages on the other side, so the daemon never reads JSON.

- These greeters expect to exit after `start_session`, before the new session starts, which would leave a gap. The bridge withholds its answer until the session has taken over. To the greeter that is only a slow reply, and its last frame stays on screen.
- A greeter in a terminal, such as tuigreet, gets a VT left in text mode.
- Quickshell has a `Greetd` service (version 0.3.2 on your laptop includes it). Penumbra's own shell could therefore draw the login screen, with a small compositor under it. It would use more memory while it is shown, and none afterwards.

| Greeter | Tried *(VM)* |
| --- | --- |
| tuigreet 0.10.2 | A wrong password, the right one, the session, and the next login screen after it |
| A small Quickshell 0.3.2 greeter in Mango | The same. From the greeter's compositor to the desktop's there was a picture at every moment |
| ReGreet | Not tried: it is not installed here |

The `greeter-command` scenario has a small greeter of its own, so it needs none of these.

- The bridge answers the daemon's pings itself. A foreign greeter that crashes is replaced by the default theme, but one that hangs is not noticed. Ctrl+Alt+F3 is the way out, unless its compositor hangs too.
- It knows nothing of the notices, the Ctrl+Alt+Backspace or the sandbox of Mrrp's own greeter.
- Only Wayland sessions can be started, as everywhere until M8: a command with `XDG_SESSION_TYPE=x11` is refused with a message.

The price of this level is security: such a greeter sends a command line instead of a session id, and Mrrp has to run it. That is why it is allowed only when `greeter.command` is set.

### Porting an SDDM theme

| In SDDM's QML | In Mrrp |
| --- | --- |
| `config.accent`, from `theme.conf` | `in property <color> accent` |
| `sddm.login(user, password, index)` | `Mrrp.submit(text)` |
| `onLoginFailed`, `onInformationMessage` | `Mrrp.phase == Phase.failed`, `Mrrp.message` |
| `userModel`, `userModel.lastUser` | `Mrrp.users`, `Mrrp.user` |
| `sessionModel`, `sessionModel.lastIndex` | `Mrrp.sessions`, `Mrrp.session` |
| `keyboard.layouts`, `keyboard.currentLayout` | `Mrrp.layouts`, `Mrrp.layout`, `Mrrp.next-layout()` |
| `keyboard.capsLock` | `Mrrp.caps-lock` |
| `sddm.powerOff()`, `reboot()`, `suspend()` | `Mrrp.power(PowerAction.power-off)` and so on |
| `primaryScreen` | `primary` |
| `NumberAnimation` with `Easing.OutCubic` | `animate opacity { duration: 840ms; easing: cubic-bezier(0.22, 0.61, 0.36, 1); }` |
| `Math.min(width / 1280, height / 800)` for sizes | The same arithmetic, in a `property <length>` |
| `font.pixelSize: 12 * u` | `font-size: round(12 * u / 1px) * 1px`: Qt rounds sizes of letters to whole pixels |
| `font.features: { "tnum": 1 }` | No equivalent in Slint 1.19: give each of `Mrrp.time-characters` a box of the same width |
| `Dialog`, `ComboBox` and other popups | Ordinary elements on top of the others. The greeter has one window per monitor, and a `PopupWindow` has no other to open |

`themes/penumbra` is the port of your Penumbra theme. Both were drawn with the same time, user and sessions at 1280 × 800, 1920 × 1080 and 2560 × 1440, and at the first size also after a wrong password, with Caps Lock, while signing in, and with the list and the dialog open. Compared pixel by pixel:

- Everything is in its place, to one pixel. Text has slightly different edges, because Qt and Slint draw glyphs differently.
- The clock's digits stand where Qt puts them, but a 1 has no foot: that shape is part of the font's `tnum`.
- The avatar disc stays at 76 pixels on every screen, as in the original, where Qt lays it out before it knows how large the screen is.

Two things behave differently on purpose. Pressing the name goes to the next user, and whoever is not in the list types their name after "Other…", since Mrrp offers users as a list. In the confirmation, "Cancel" has the keyboard.

### Failure and fallback

- The theme is missing, does not compile or has no `Greeter`: the built-in default theme, with the first error in a banner.
- The theme crashes the greeter, hangs it or shows nothing: the daemon starts the greeter again with the default theme, at once or after about 15 s. It stays until the next `systemctl reload mrrp`, and a banner says why.
- An option has the wrong type, or names an image that cannot be read: its default from `theme.toml` or the `.slint` file, a banner and a line in the journal.
- That image cannot be read either: the theme's background colour shows instead.
- There are no fonts: one is part of the greeter, and every theme falls back to it.

Ctrl+Alt+Backspace starts the default theme at any time. The greeter handles it before the theme sees the key, so even a theme that swallows everything cannot lock you out.

### Previewing

`mrrp theme preview side-panel` opens the theme in a window, with the same renderer and theme code as the greeter, and reloads it on every save. Instead of a name it also takes a folder, such as the one that `mrrp theme new ./mine` has written. The password is anything but "wrong".

- Made-up users, sessions and prompts come from a TOML file (`--data`, with `crates/mrrp-preview/made-up.toml` as the example). Keys switch between phases, so a failed login or an expired password can be styled without causing one.
- Problems are printed in the terminal, and while the theme is broken, the window shows what the login screen would: the default theme and a banner.
- Presets cover 1366 × 768, 1920 × 1080 and 3840 × 2160, one or two monitors, and scales from 1 to 2.
- `--screenshot out.png` writes one frame without opening a window, after all animations have ended. `cargo xtask golden` compares such pictures with those in `tests/golden`, drawn with the built-in font so that they are the same on every computer.

## Input and the event loop

The greeter is one thread that sleeps until a key, a device, the display or the daemon wakes it. By itself it wakes only to blink the text cursor and, once a minute, to move the clock. Both stop while the display is switched off.

```rust
loop {
    ui.update_timers_and_animations();
    for output in &mut outputs {
        output.draw_if_needed(&mut ui);          // does nothing without a change
    }
    for source in poller.wait(ui.next_deadline())? {
        match source {
            Source::Seat => seat.dispatch()?,        // the VT was switched away, or back
            Source::Input => input.dispatch(&mut ui)?,
            Source::Card(id) => outputs.flip_done(id)?,
            Source::Udev => outputs.rescan()?,
            Source::Daemon => session.message(&mut ui)?,
            Source::Worker => conversation.prompt(&mut ui)?,
        }
    }
}
```

Two things do not arrive as messages, and the greeter finds them out by itself:

- **Waking up after suspend.** The alarm that moves the clock also rings when the time of day jumps. If `CLOCK_BOOTTIME` has moved ahead of `CLOCK_MONOTONIC`, the computer has slept, and the greeter sets the modes again and looks for monitors. Nothing has to speak D-Bus for that.
- **A VT switch that was undone at once.** logind takes the devices away and gives them back, but announces only what is different in the end, and libseat listens to nothing else. The greeter would go on with dead input devices. It therefore checks every input device that libinput closes. If one is dead but still there, and libseat has no explanation within 50 ms, the greeter begins anew, as after any other VT switch.

### Default keys

| Key | Action | Handled by |
| --- | --- | --- |
| Enter | Submit the answer | Theme |
| Tab, Shift+Tab | Next or previous control | Slint |
| Esc | Clear the field; when it is empty, go back to the password prompt | Theme |
| Super+Space | Next keyboard layout | Mrrp |
| Ctrl+Alt+F1 to F12 | Switch VT | Mrrp |
| Ctrl+Alt+Backspace | Restart the login screen with the default theme | Mrrp |

### Keyboard

- The layout comes from `XKBLAYOUT`, `XKBVARIANT`, `XKBMODEL` and `XKBOPTIONS` in `/etc/vconsole.conf`, which `localectl` writes. `input.layouts` overrides it.
- All layouts are loaded into one keymap, so switching is instant. The active one belongs next to the password field: a wrong layout is the most common reason for a rejected password.
- Dead keys and Compose need `xkb_compose`, or a password with `ê` cannot be typed on a French keyboard. The tables are in `/usr/share/X11/locale`, which belongs to libX11, so `mrrp doctor` checks that they exist.
- libinput does not repeat keys. The greeter does it with a timer.
- While logind controls the VT, the kernel no longer handles Ctrl+Alt+F-keys. The greeter recognises `XF86Switch_VT_1` to `XF86Switch_VT_12` and asks logind to switch.
- Caps Lock and Num Lock lights must be set by hand, after every change and for each new keyboard.

### Pointer and touch

- The pointer is drawn by the display hardware's cursor plane, so moving it costs no redraw. Its image comes from the Xcursor theme in `cursor.theme`.
- It stays hidden until it moves.
- Touch events become pointer events. An on-screen keyboard comes after 1.0.

### Accessibility

`display.scale`, large text and a high-contrast default theme are part of 1.0. A screen reader at the login screen is an open question: Slint's accessibility support is tied to its desktop backend, and Mrrp does not use that.

## Persistence and control

Mrrp remembers two things, the last user and each user's last session, and offers one socket to the rest of the system.

### State

```toml
# /var/lib/mrrp/state.toml, written by mrrpd
version = 1
last_user = "alice"

[last_session]
"alice" = "mango"
```

The daemon writes it once a session has settled, only if something changed: into a temporary file, synced, then renamed over the old one. A session that dies at once is therefore not the one that is offered next time. A state file that cannot be read is treated as empty.

The greeter receives these values in its first message and cannot write them. With `users.remember = false` it receives none, and nothing is written. SDDM and its KDE successor give the login screen's user a home folder instead, and root working in that folder is what led to the second flaw under [Lessons from other display managers](#lessons-from-other-display-managers).

### Control socket

`/run/mrrp/control.sock` serves the `mrrp` command and the D-Bus front end. The daemon reads the caller's identity from the kernel (`SO_PEERCRED`), limits a message to 4 KiB, and allows:

| Request | Allowed for |
| --- | --- |
| `status` | Everyone, limited to their own sessions |
| `switch` (show the login screen) | Root, and the user whose session is in front |
| `switch <session>` | Root, and the owner of that session |
| `reload`, `restart-greeter` | Root |
| `avatar`, with an open file (not there yet, and in no milestone) | Root, and each user for their own picture. The daemon copies up to 4 MiB and never decodes it |

There is one request and one answer, and the daemon hangs up. It serves 16 callers at a time, and none of them can make it wait. A session is named as logind names it. For somebody who asks about a session of another user, it does not exist.

A desktop's "Switch user" button can simply run `mrrp switch`.

### D-Bus

Some desktops look for `org.freedesktop.DisplayManager` instead. `mrrp-dbus` is started by the bus when someone asks, forwards the request to the control socket and exits after 30 s without work. The daemon stays free of D-Bus.

## Security

Root's share of Mrrp is small, and it reads nothing complicated that anyone but root has written. Everything complicated, such as themes, fonts, images and keyboard tables, is handled by a process that has no rights worth stealing.

### Threat model

| Who | Could try to | What stops it |
| --- | --- | --- |
| Someone at the keyboard | Guess passwords | PAM's delay, which the daemon enforces, and `pam_faillock` |
| Someone at the keyboard | Get a shell from the login screen | No part of it can start a program. Other VTs ask for a password too |
| A hostile theme | Read files, start programs, send the password away | Slint gives themes no function for it, except `open-url`, which does nothing in Mrrp. The sandbox forbids it to the whole process as well |
| A greeter taken over through a broken font or image | Become root, or change what is started | It runs as `mrrp`, its messages are typed and limited in size, and it can only name installed sessions |
| A local user | Make root read or write the wrong file | Root opens nothing in a folder that others can write to |
| Someone who takes the disk out | Read it | Out of scope: use disk encryption |

A theme does see the password while it is typed, as any login screen must. It cannot send it anywhere, but it could show it. Install themes from people you trust.

### The greeter's sandbox

The greeter opens what it needs, then gives up the rest, before it loads the theme:

- **landlock** allows reading the theme, `/usr/lib` and `/usr/share`, the settings for fonts, keyboards and libinput in `/etc`, `/run/udev` and `/sys`, and writing only to `/var/cache/mrrp`. TCP is forbidden, and so are abstract sockets and signals to other programs. A unit test tries to read `/etc/passwd` and a home folder, to write, to connect and to start a program, and all of it is refused.
- **`no_new_privs`** makes setuid programs harmless.
- **seccomp** (M8) adds a list of allowed system calls: no `execve`, no new sockets, no `ptrace`.
- Files outside the theme, such as avatars or a wallpaper named in `[theme_options]`, are opened before the sandbox closes and decoded after it.

A kernel without some of this gives as much as it can, and the greeter logs what is missing. The sandbox closes after the seat is open, because libseat needs its socket, and before the first file of the theme is read.

Landlock rules did not match files on the VM's shared folder (9p), so the VM copies themes to its own `/etc/mrrp/themes` first.

### Why the service itself is not sandboxed

Every session is a descendant of `mrrp.service` and inherits its restrictions. `NoNewPrivileges=` would break `sudo` on the desktop, and `PrivateTmp=` or `ProtectSystem=` would change what users see. Mrrp restricts the greeter and drops rights in the worker's child instead.

### Lessons from other display managers

| Flaw | What went wrong | Rule for Mrrp |
| --- | --- | --- |
| CVE-2026-25704, cosmic-greeter | A root daemon read files in home folders after dropping only part of its rights, and followed links | Root never reads home folders. Whoever drops rights drops groups, GID and UID, then checks |
| CVE-2026-25710, plasma-login-manager | A root helper changed and deleted files in a folder owned by the login screen's user | No folder of the `mrrp` user is ever opened by root |
| CVE-2025-62876, lightdm-kde-greeter | A root helper let the login screen's account rewrite LightDM's configuration, and so become root | All configuration and state belong to root, and the greeter has no way to change them |

Every file that comes from a user is opened with `O_NOFOLLOW | O_NONBLOCK`, checked with `fstat` on the open descriptor, and read up to a limit. Without those, a link, a FIFO or `/dev/zero` can stand in for a picture.

### Hygiene

- Passwords exist in two processes, the greeter and the worker, for as short a time as possible, in buffers that are wiped. They are never logged, and neither process can write a core dump.
- Slint keeps its own copy of the text field's contents, which Mrrp can clear but not wipe. The greeter's exit after login is what ends that.
- Parsers that read foreign input (session files, configuration, messages, greetd's JSON) are fuzzed from M2 on.
- Root has no permission to log in from the login screen unless the configuration says so.

## Robustness and fallbacks

The rule is that there is always a way to log in. Each layer has a simpler one below it, and the last one is systemd's own text login.

| What fails | What happens |
| --- | --- |
| `mrrp.toml` missing or broken | Built-in defaults, and a banner with the line number |
| Theme broken or missing | The default theme and a banner |
| GPU renderer does not start | CPU renderer |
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

Three more rows were tested *(VM)*, with the unit file shown under [Packaging](#packaging):

- `kill -9` on the daemon, `systemctl restart`, and `stop` followed by `start` all left Mango running.
- A daemon that always fails led to a text login.
- `kill -9` on the worker left Mango running as well, and switching to another VT and back still worked. logind ends the desktop in that case only if it is set to `KillUserProcesses=yes`.

### How a session outlives the daemon

1. The daemon gives systemd a copy of each worker's socket (`FDSTORE=1`), before the session's VT comes to the front. `FileDescriptorStorePreserve=yes` keeps it even while the service is stopped.
2. Workers belong to their session's scope and not to the service, so stopping the service does not touch them.
3. A worker whose daemon has gone simply goes on waiting for its session.
4. The new daemon receives the sockets, asks each worker who it is and which process it started, and continues.

The daemon also holds a pidfd for each session's first process. It normally hears from the worker that a desktop has ended, and the pidfd tells it when the worker cannot. Once a worker has died, systemd keeps the pidfd in place of the socket, so the next daemon still notices the desktop's end.

The next daemon cannot know whether a session has drawn anything yet, so it takes each one for a session that works. Whoever goes back to one that is still starting may see a moment of black.

What does not survive is the login screen. It ends with its daemon, and the next one starts another if it is needed. A password that was being typed has to be typed again.

If the daemon and a worker die at the same moment, the next daemon knows nothing of that desktop. It goes on, but its end is not noticed.

The question "who are you?" and its answer never change, and a test compares their bytes. The answer has the version of all other messages in it, so a new daemon can talk to a worker that started before an upgrade.

### The text greeter

`mrrpd text-greeter` asks for a name and a password on a plain console, over the same protocol as the graphical one. It needs no library, no font and no graphics driver. It is the first greeter to be written (M1), and afterwards it stays as the fallback. `mrrpd --text` uses nothing else.

| Key | Action |
| --- | --- |
| Enter | Submit. Without a name, the one in brackets |
| Tab, at the name | The next session |
| Ctrl+E, at the name | Start the session with a clean environment, or not after all |
| Esc | Back to the name |

Which users and sessions are offered, and which of them are selected, is decided in `mrrp-core` (`offer`), so that every greeter agrees.

### Logging

- Daemon, worker and greeter write to the journal, which adds the time to each line.
- Every change of a VT's mode or owner is logged. Black screens are impossible to debug without it.
- `mrrp log` shows the last login as a timeline, with the milliseconds since the password was entered, and up to 50 lines of the session's own output. It needs the right to read the system's journal: root, or a member of `wheel`, `adm` or `systemd-journal`.

## Tooling

The `mrrp` command manages an installation, `mrrp-preview` shows themes on the desktop, and `xtask` checks the code and runs it in a virtual machine. The first two use `mrrp-core` and `mrrp-theme`, so they agree with the login screen about what a file means.

### mrrp

| Command | What it does |
| --- | --- |
| `mrrp check [FILE]` | Parses the configuration and the theme with the real code and prints every problem |
| `mrrp doctor` | Checks PAM files, KMS, fonts, keyboard tables, the unit, the systemd version, whether text logins on other VTs are enabled, and whether another display manager is |
| `mrrp theme list`, `apply NAME`, `options [NAME]` | Lists themes, changes the `theme` line in `mrrp.toml` and nothing else in it, shows a theme's options. `apply` refuses a theme that is broken |
| `mrrp theme new NAME`, `preview NAME` | Starts a theme from a template in `/etc/mrrp/themes`, opens it in a window. Both also take a folder: `./mine` |
| `mrrp status` | Sessions, VTs, and the memory each Mrrp process uses |
| `mrrp switch [SESSION]` | Shows the login screen, or goes to a running session |
| `mrrp log` | The last login as a timeline |
| `mrrp reload`, `restart-greeter` | Reads the configuration again, begins anew with the login screen |
| `mrrp avatar set FILE` | Sets your own picture. Not there yet |
| `mrrp import-sddm` | Prints the equivalent of your SDDM configuration |

### xtask

| Command | From | What it does |
| --- | --- | --- |
| `cargo xtask vm [--shell] [--window] [--gpu] [--theme NAME]` | M0 | Boots your own system with the freshly built Mrrp in QEMU |
| `cargo xtask test [SCENARIO…]` | M0 | Runs the scenarios in that VM, one boot each |
| `cargo xtask lint` | M0 | Checks the formatting, runs Clippy with warnings denied, then `deps` |
| `cargo xtask deps` | M0 | Checks `mrrpd`'s dependencies against the allow-list |
| `cargo xtask golden [--update]` | M5 | Renders the bundled themes and compares them with stored images |
| `cargo xtask memory` | M6 | Checks the memory budget, and the daemon's growth over 200 logins. Takes 6 minutes |
| `cargo xtask dist` | M7 | Builds the files of the package |

- `vm` opens the VM's screen in a window. `--shell` puts a root shell in the terminal instead, and with `--window` you get both. `exit` ends the VM, and Ctrl+A X does when it hangs.
- `--gpu` gives the VM a graphics card with OpenGL, drawn by the host's GPU.
- `vm --theme NAME` shows one of the folders in `themes/`. All of them are in the VM's `/etc/mrrp/themes`.

### The test VM

The VM boots the laptop's own kernel and `/usr`, read-only, with a small `/etc` of its own. There is no disk image to build, nothing to download and no root needed. From power-on to the test service takes about 3 s, and most scenarios 5 to 25 s with the boot. `stall` takes 4 minutes, `hundred-logins` 3, and all of them together 14. `tests/vm/README.md` says how to log in and how to add a scenario.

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
- `share` holds the `/etc` skeleton, with the files from `packaging/` in it, the host's font configuration and font cache, and the new binaries, and `out` receives logs: `journal.log` when a shell or a scenario ends, and from a scenario also `scenario.log` and `result`.
- If an update has removed the running kernel's files, the newest installed kernel is booted.
- The initramfs contains one static Rust program and four kernel modules (`netfs`, `9pnet`, `9pnet_virtio`, `9p`). A module that is built into the kernel is left out.
- Scenarios type on a keyboard that they create inside the VM with `uinput`, so they can time what follows a key. It sends key positions, so the guest's keyboard layout matters. QMP's `send-key` does the same from outside.
- Pictures come from QMP's `screendump`, which works with `virtio-vga` but writes no file with `virtio-vga-gl`. That one is therefore only used with `--gpu`, with `-display egl-headless,rendernode=/dev/dri/renderD128` when there is no window.

### Packaging

The package is called `mrrp` and installs:

| Path | Contents |
| --- | --- |
| `/usr/bin/mrrp` | The command |
| `/usr/lib/mrrp/` | `mrrpd`, `mrrp-exec`, `mrrp-greeter`, `mrrp-greetd`, and `mrrp.toml` with every setting |
| `/usr/share/mrrp/themes/` | Bundled themes |
| `/usr/lib/systemd/system/mrrp.service` | The unit |
| `/usr/lib/sysusers.d/mrrp.conf` | `u mrrp - "Mrrp login screen" /var/cache/mrrp` |
| `/usr/lib/tmpfiles.d/mrrp.conf` | `d /var/cache/mrrp 0700 mrrp mrrp 30d`: prepared images that nobody has used for a month go |
| `/etc/pam.d/` | `mrrp`, `mrrp-greeter`, `mrrp-autologin` |

`mrrp-preview` is a separate package, because it needs a desktop's libraries. On Arch, the dependencies are `pam`, `systemd`, `seatd` (for libseat), `libinput`, `libxkbcommon` and `fontconfig`.

This is `packaging/mrrp.service`:

```ini
[Unit]
Description=Mrrp display manager
After=systemd-user-sessions.service systemd-logind.service
# Mrrp ends the boot splash itself, when the login screen has been drawn.
Conflicts=getty@tty1.service plymouth-quit.service
After=getty@tty1.service plymouth-quit.service plymouth-start.service
# Never leave a machine without a way in, or with a splash in front of it.
OnFailure=getty@tty1.service plymouth-quit.service
StartLimitIntervalSec=30
StartLimitBurst=5

[Service]
Type=notify
ExecStart=/usr/lib/mrrp/mrrpd
# Reads the configuration again. Sessions, and a login screen in use, stay.
ExecReload=/usr/bin/kill -HUP $MAINPID
Restart=always
RestartSec=0
# Restart without passing through "failed", so OnFailure= fires only when Mrrp gives up.
RestartMode=direct
KillMode=mixed
# Mrrp leaves its ends of the sessions' sockets with systemd, also while it is
# stopped, so that the next one can go on with them.
FileDescriptorStoreMax=64
FileDescriptorStorePreserve=yes
# For pam_systemd_loadkey and autologin on encrypted disks.
KeyringMode=inherit
StateDirectory=mrrp
# Says that an autologin has had its turn, so it lasts until the computer is
# switched off.
RuntimeDirectory=mrrp
RuntimeDirectoryPreserve=yes
# No NoNewPrivileges=, ProtectSystem=, PrivateTmp= or SystemCallFilter= here:
# every session is forked from this service and would inherit them.

[Install]
Alias=display-manager.service
```

## Testing strategy

Decisions are tested as pure functions in milliseconds, pictures as images, and everything that involves VTs, PAM or logind in the VM. Real hardware is left with what only it can show: drivers, monitors and suspend.

| Layer | Runs | Covers | Tools |
| --- | --- | --- | --- |
| Unit tests | Host, every commit | Configuration, session files, `Exec` quoting, options, messages | `cargo test` |
| Property tests | Host, every commit | The seat's state machine under events in any order | `proptest` |
| Fuzzing | Host, nightly | Configuration, session files, messages, greetd's JSON | `cargo-fuzz` |
| Golden images | Host, every commit | Bundled themes in 3 sizes and every phase | `mrrp-preview --screenshot` |
| VM scenarios | On a machine with KVM, not in CI yet | Real logins with the real kernel, logind, PAM and a compositor | `cargo xtask test` |
| Memory | With the VM scenarios | The budget, and growth over 200 logins | `cargo xtask memory` |
| Real hardware | Before each release | GPUs, several monitors, hotplug, suspend | A checklist |

### Seeing a gap

A gap of 10 ms is visible to the eye and invisible to a screenshot. The scenarios therefore run a small monitor in the VM. Every 0.4 ms it asks the kernel which framebuffer is on screen and which VT is active, and it logs each change. A scenario fails if a sample shows no framebuffer, or the console's, where a picture was expected. `/sys/kernel/debug/dri/0/framebuffer` says which program has made a framebuffer.

The monitor runs as a real-time thread. If it has not looked for 10 ms all the same, the scenario fails too, because a gap may have gone unnoticed. It cannot see what a program has painted into its framebuffer: a black picture by Mango counts as a picture.

The monitor must give up DRM master right after opening the card (`DRM_IOCTL_DROP_MASTER`). The first process to open it becomes master, and the greeter could not draw.

### Scenarios

| Scenario | Passes when |
| --- | --- |
| `lost-switch` | A VT switch that the kernel forgot is asked for again and succeeds |
| `login` | The session is active on `seat0` with class `user` and type `wayland`, and there was no gap |
| `shells` | Variables from `/etc/profile`, `~/.profile` and the shell's own file reach the desktop with every installed shell; a shell that fails keeps nobody out |
| `choose-session` | The sessions that are installed and not hidden are offered, and user and session are remembered |
| `wrong-password` | The message appears within 50 ms, the next attempt waits for PAM's delay, `pam_faillock` has one record |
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
| `graphical-login` | The first frame of the graphical login screen comes within 400 ms of its start. A wrong password, a right one, a session that ends at once and a logout each leave it ready for the next login |
| `accent` | A password with a dead key and a Latin-9 keyboard (`pêche`) is accepted |
| `vt-switches` | 50 switches away and back, half of them as fast as the kernel can. It is the same greeter, with the same number of open files, and it takes the password |
| `hotplug` | Another card and its monitor come and go, then there is no monitor at all, then one again |
| `suspend` | The VM sleeps, and the greeter notices and goes on. Only once per boot: QEMU's PC does not sleep a second time |
| `hanging-greeter`, `crashing-greeter` | The default theme, then the text greeter takes over and lets the user in |
| `themes` | The theme from `mrrp.toml` is shown in its sandbox, mistakes in its options are in the journal, Ctrl+Alt+Backspace brings the default theme for one login, and `mrrp theme apply` changes one name |
| `broken-theme`, `no-fonts` | The login screen is there at once, with the default theme or the built-in font, and takes the password |
| `frozen-theme` | A theme that hangs from the start or after a key press is replaced by the default one within 20 s |
| `power` | The login screen's buttons do what `greeter.power` allows, and nothing else |
| `greeter-command` | A greetd greeter logs in with a wrong and a right password, and the default theme replaces one that fails |
| `no-picture` | A session that draws nothing for `start_timeout` is left, goes on, and is there again after the next login |
| `plymouth`, `plymouth-autologin`, `plymouth-failure` | No gap between the splash and the login screen, the desktop, or the message that autologin has failed, and the splash is gone |
| `plymouth-text`, `plymouth-hanging`, `plymouth-early` | The text greeter can be read, a splash that hangs keeps nobody out, and one that has not shown anything yet never does |
| `stall` | Each process in turn is stopped for 2 s at each step of the handoff; every run ends on a login screen or in a session |
| `hundred-logins` | 100 logins and logouts, and never a gap on the way to the desktop |

`stall` is the test that would have found SDDM's black screen. At the end of a session it stops the worker just before the daemon asks for the switch, makes sure that the switch waits, and expects the login screen 2 s later.

### Real hardware

Keep a list of machines in `docs/hardware.md`, as for Catnip. The checklist for each one: first login after boot, logout, user switch, wrong password, suspend on the login screen and in a session, plugging a monitor in and out at both, keyring unlocked, `sudo` and polkit prompts in the session, 50 VT switches. A phone filming at 240 frames per second shows any gap the monitor program cannot see.

## Roadmap

Nine milestones lead from an empty workspace to 1.0. Each one ends in something you can use, and its gate is the definition of done. You can log in with Mrrp from M1, and it replaces SDDM on your laptop at M7.

| Milestone | Scope | Gate |
| --- | --- | --- |
| M0 · Foundations | Workspace, CI, the test VM, VT functions | `cargo xtask vm --shell` gives a root prompt in under 10 s |
| M1 · First login | PAM, worker, daemon, text greeter, VT switching | Log in to Mango from a text prompt, in the VM and on a spare VT of the laptop |
| M2 · Configuration, users, sessions | `mrrp.toml`, session files, `mrrp-exec`, state machine, autologin | Nothing hard-coded is left; errors show line and column |
| M3 · Graphical greeter | KMS output, Slint platform, input, hotplug, built-in theme | First frame in under 400 ms on the laptop; survives suspend and unplugging a monitor |
| M4 · Handoff | Last frame held, failure path, Plymouth, gap monitor, fault injection | 100 logins in the VM without a gap; `stall` passes |
| M5 · Themes | Options, parts library, image preparation, sandbox, preview, bridge for other greeters | Changing the theme is one line; the Penumbra theme is ported |
| M6 · Small and permanent | Greeter on demand, descriptor store, control socket, memory tests | The memory budget holds; killing the daemon or a worker harms no running session |
| **M7 · Daily driver** | Package, `mrrp doctor`, hardware checklist | **Mrrp is your laptop's only display manager for two weeks** |
| M8 · Hardening and 1.0 | seccomp, X11 sessions, fingerprint, D-Bus, translations, other distributions | 1.0 release; every machine in the test list passes the checklist |

The handoff (M4) comes before themes (M5) on purpose. It is the hardest part, and the most expensive to change later.

## Implementation steps

The steps inside a milestone are in working order: each one can be tested before the next begins. "Watch out" lists what went wrong in the prototypes.

### M0 · Foundations

An empty project that builds, and a VM that boots your own system in seconds. The VM comes first because everything later is tested in it.

1. Create the workspace and the crates from [Repository layout](#repository-layout), with this root `Cargo.toml`:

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
    # Every `unsafe` block carries a `// SAFETY:` comment (DESIGN.md, Repository layout).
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
4. Write `cargo xtask vm` and `cargo xtask test`: pack the initramfs, start QEMU with the command from [The test VM](#the-test-vm), collect the `out` folder.
5. Write `mrrp-sys::vt`: open a VT, set its display mode and switching mode, request a switch, answer the kernel, find a free VT, read the active one, and `switch_to` from [Rules](#rules). Write `mrrp-sys::signals`, the `signalfd` on which the kernel's questions arrive.
6. Write the first scenario, `lost-switch`, in `tests/vm/scenarios`. A VT's owner resets its mode while a switch is pending; the switch must be lost, a second request must work, and `switch_to` must recover by itself. This proves that the VM can test VTs at all.
7. Set up CI: `cargo xtask lint` (formatting, Clippy, the allow-list for `mrrpd`'s dependencies) and the unit tests. The VM scenarios run only locally for now.

**Done when** `cargo xtask vm --shell` gives a root prompt in under 10 s, and `lost-switch` passes.

**Watch out**

- The busybox in Arch's mkinitcpio has no `mount`, `insmod` or `switch_root`, hence the program of your own. Link it statically with `-C target-feature=+crt-static`.
- Arch compresses kernel modules with zstd. Unpack them before packing the initramfs.
- systemd waits 5 s before a forced poweroff when the unit has failed. A shell ends with the status of its last command, so the shell's unit ignores it (`ExecStart=-`).

### M1 · First login

A complete login without any graphics: password, PAM, logind session, VT switch, Mango, logout. Most of the security-relevant code is written here.

1. Write `mrrp-sys::pam`: the 13 functions, the `Transaction` type, the conversation, and the `PAM_FAIL_DELAY` callback. Test it in the VM against a right, a wrong and an abandoned password.
2. Write the messages in `mrrp-core`, with a version number in the first one.
3. Write `mrrpd worker`, following [Opening a session](#opening-a-session) step by step. Let it run one fixed command for now.
4. Install the PAM files, the unit, and the sysusers and tmpfiles entries in the VM.
5. Write `mrrpd text-greeter`. It runs as `mrrp`, in a logind session of class `user-light`, on VT 1.
6. Write the daemon's loop: `epoll`, a `signalfd`, workers started from `/proc/self/exe` with their socket as descriptor 3, and a pidfd for each.
7. Add the VT switch with its deadline and its repeated request.
8. Add [Closing it](#closing-it): reopen the VT, hold it, release it in the background, close the PAM session.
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

### M2 · Configuration, users and sessions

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

### M3 · Graphical greeter

The login screen on your real display, with the built-in theme only.

1. Open the seat with `libseat`, wait for it to be enabled, and open the cards. Apply the `simpledrm` rule from [Finding the screens](#finding-the-screens).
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
- libseat can miss a VT switch that is undone within about 50 ms ([Input and the event loop](#input-and-the-event-loop)).
- `timerfd_settime` with `TFD_TIMER_CANCEL_ON_SET` fails with `ECANCELED` if the clock has jumped since the last call, as it does after a suspend. The timer is set nevertheless, but the news is used up.
- A text field in Slint loses the keyboard when it becomes invisible, and does not get it back by itself.
- logind hands out a device again only if the old descriptor was given back. Closing it is not enough.

### M4 · Handoff

The part that makes Mrrp feel different. Read [The handoff](#the-handoff) again before starting.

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

### M5 · Themes

From one built-in look to the engine described in [Theme engine](#theme-engine).

1. Write `mrrp-theme`: the two-line root file, `@mrrp` served from memory, the edition, the list of problems.
2. Add options: read names and types from the compiled theme, convert values from TOML, report mismatches with their line.
3. Add `theme.toml` and the `[images]` step: scaling, blur, cache.
4. Write `@mrrp-widgets` and the two bundled themes, `default` and `side-panel`.
5. Write `mrrp-preview`, with reload on save, made-up data and `--screenshot`. Set up golden images.
6. Enter the sandbox before the theme is loaded. Test that reading, networking and starting programs fail.
7. Add the fallback to the default theme and Ctrl+Alt+Backspace. Write `broken-theme`, `frozen-theme` and `no-fonts`.
8. Port the Penumbra theme, with [Porting an SDDM theme](#porting-an-sddm-theme) as a guide.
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

### M6 · Small and permanent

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

### M7 · Daily driver

Mrrp replaces SDDM on your own laptop. Two weeks of real use find what no list of tests contains.

1. Write the `PKGBUILD` for `mrrp-git`.
2. Write `mrrp doctor`.
3. Go through the hardware checklist on the laptop, with the panel alone and with an HDMI monitor on the NVIDIA GPU.
4. Replace SDDM, as described under [Switching from SDDM](#switching-from-sddm), and keep it installed.
5. Use it every day. Each surprise becomes a scenario before it is fixed.

**Done when** Mrrp has been the laptop's only display manager for two weeks, without going back.

### M8 · Hardening and 1.0

From a display manager that works for you to one that strangers can trust.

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

## Switching from SDDM

Until M7, Mrrp runs beside SDDM and never instead of it. Keep SDDM installed for as long as you are not sure.

### Trying it on a spare VT

This starts the development build as a system service with its login screen on VT 8, next to the running SDDM. Ctrl+Alt+F8 shows it.

```bash
sudo systemd-run --unit=mrrp-dev --service-type=notify --property=KeyringMode=inherit --property=FileDescriptorStoreMax=64 /usr/local/lib/mrrp/mrrpd --vt 8
```

With `--vt`, the daemon leaves VT 1 and Plymouth alone. With `--text` as well, it shows the text greeter. `sudo systemctl stop mrrp-dev` ends it. The programs, the PAM files and the `mrrp` user must be there first. `mrrp-exec` runs as the user who logs in, so it cannot stay in a home folder that is closed to others:

```bash
cargo build --release --package mrrpd --package mrrp-greeter
```

```bash
sudo install -D -t /usr/local/lib/mrrp target/release/mrrpd target/release/mrrp-exec target/release/mrrp-greeter
```

```bash
sudo install -m644 -t /etc/pam.d packaging/pam.d/mrrp packaging/pam.d/mrrp-greeter packaging/pam.d/mrrp-autologin
```

```bash
sudo systemd-sysusers "$PWD/packaging/sysusers.d/mrrp.conf" && sudo systemd-tmpfiles --create "$PWD/packaging/tmpfiles.d/mrrp.conf"
```

Log in there as a second user. Your own user already has a session, so Mrrp would only switch back to it:

```bash
sudo useradd --create-home mrrptest && sudo passwd mrrptest
```

What the greeter says, with the time of its first frame:

```bash
journalctl --boot --identifier=mrrpd --identifier=mrrp-greeter
```

The gate of M3 asks for 50 VT switches and 20 suspends. Both commands begin with Mrrp's VT, and the first one ends on the VT where it was started:

```bash
sudo sh -c 'here=$(fgconsole); for i in $(seq 50); do chvt 8; sleep 1; chvt "$here"; sleep 1; done'
```

```bash
sudo sh -c 'chvt 8; sleep 2; for i in $(seq 20); do rtcwake --mode no --seconds 15 && systemctl suspend; sleep 20; done'
```

The gate of M4 asks for a film of a login: from Enter to the desktop, with a phone that takes 240 frames per second, once with the panel alone and once with an HDMI monitor. The login screen's last picture has to stay until the desktop is there. `journalctl` says how long that took ("has drawn its first frame after").

### Making it the default

```bash
sudo systemctl disable sddm.service
```

```bash
sudo systemctl enable mrrp.service
```

Both units provide `display-manager.service`, so only one can be enabled. The change takes effect at the next boot.

### Getting back in

1. If the login screen fails, Mrrp falls back to its text greeter, and systemd to a text login on tty1.
2. If the screen stays black for more than 10 s, try Ctrl+Alt+F3 for another text login.
3. If that fails too, edit the kernel command line in the boot menu (`e` in Catnip) and add `systemd.unit=multi-user.target`. The machine then boots to a text login, without any display manager.
4. Go back to SDDM:

    ```bash
    sudo systemctl disable mrrp.service && sudo systemctl enable sddm.service && systemctl reboot
    ```

Try step 3 once before you need it.

## Risks

The largest risk is that everything about displays has only been tried in a VM. M3 and M4 have their gates on the laptop for that reason, and both are still open: for M4, that is the film of a login.

| Risk | Effect | Mitigation |
| --- | --- | --- |
| Real GPUs behave differently from the VM's virtual one, above all NVIDIA's | Gaps, or a frozen picture during the handoff | Gates on the laptop in M3 and M4; text greeter; SDDM stays installed until M7 |
| Locking yourself out during development | No login | VM first, then a spare VT; text login after five failures; the boot parameter |
| Slint changes its language or its behaviour | Themes break with an update | Exact version, editions, golden images, the `api` number |
| The font collection function is marked unstable in Slint | A build error after an upgrade | One small module uses it |
| The CPU renderer limits themes | Some SDDM effects are missing | Prepared blurred images, the GPU renderer |
| PAM stacks differ between distributions | Logins or keyrings fail | One set of files per distribution, `mrrp doctor` |
| Large PAM or NSS modules, such as sssd | A worker above the budget | The budget applies to the default stack; `mrrp status` shows the real figure |
| The theme engine keeps growing | 1.0 never ships | The parts library is fixed for 1.0; new parts come after |

## References

Statements about logind, the kernel's VT code, greetd, SDDM, GDM and Slint come from their source code: systemd 262, Linux 7.3.8, greetd (26 November 2026), SDDM (18 November 2026), GDM 51 and Slint 1.19.1. Crate versions are those of 13 December 2026. How seccomp, X11 sessions, fingerprint readers and D-Bus will work is planned from documentation and has not been tried.

| Crate | Version | Crate | Version |
| --- | --- | --- | --- |
| `slint`, `slint-interpreter` | 1.19.1 | `serde` | 1.0.230 |
| `drm` | 0.15.0 | `toml` | 1.2.3 |
| `gbm` | 0.18.0 | `postcard` | 1.2.0 |
| `input` | 0.10.0 | `zeroize` | 1.9.2 |
| `xkbcommon` | 0.9.0 | `landlock` | 0.4.8 |
| `libseat` | 0.2.4 | `seccompiler` | 0.5.0 |
| `udev` | 0.9.3 | `greetd_ipc` | 0.10.3 |
| `xcursor` | 0.3.12 | `zbus` | 6.6.0 |
| `winit` | 0.30.13 | `softbuffer` | 0.4.8 |
| `rustix` | 1.1.6 | `proptest` | 1.12.0 |
| `libc` | 0.2.191 | `image` | 0.25.10 |
| `anyhow` | 1.0.105 | `clap` | 4.6.10 |

**Specifications and manuals**

- [logind's D-Bus interface](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html) and [pam_systemd](https://www.freedesktop.org/software/systemd/man/latest/pam_systemd.html)
- [systemd's file descriptor store](https://systemd.io/FILE_DESCRIPTOR_STORE/) and [service options](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html)
- [Virtual terminal ioctls](https://man7.org/linux/man-pages/man2/ioctl_vt.2.html) and [console ioctls](https://man7.org/linux/man-pages/man2/ioctl_console.2.html)
- [PAM conversations](https://man7.org/linux/man-pages/man3/pam_conv.3.html) and [pam_fail_delay](https://man7.org/linux/man-pages/man3/pam_fail_delay.3.html)
- [Kernel mode setting](https://docs.kernel.org/gpu/drm-kms.html) and [landlock](https://docs.kernel.org/userspace-api/landlock.html)
- [Desktop Entry specification](https://specifications.freedesktop.org/desktop-entry-spec/latest/)
- [QEMU's QMP reference](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html)

**Libraries**

- [Slint](https://github.com/slint-ui/slint): [language](https://docs.slint.dev/latest/docs/slint/), [platform API](https://docs.rs/slint/latest/slint/platform/), [interpreter](https://docs.rs/slint-interpreter/latest/slint_interpreter/)
- [drm-rs](https://github.com/Smithay/drm-rs), [input.rs](https://github.com/Smithay/input.rs), [xkbcommon-rs](https://github.com/rust-x-bindings/xkbcommon-rs), [libseat-rs](https://github.com/PolyMeilex/libseat-rs), [rust-landlock](https://github.com/landlock-lsm/rust-landlock)

**Prior art worth reading** (for ideas; mind the licences before copying)

- [greetd](https://git.sr.ht/~kennylevinsen/greetd): small and clear, the best first read; its protocol and [its greeters](https://wiki.archlinux.org/title/Greetd)
- [SDDM](https://github.com/sddm/sddm): themes, and how sessions get their environment
- [GDM](https://gitlab.gnome.org/GNOME/gdm): Plymouth handoff, several PAM methods at once, waiting for graphics
- [cosmic-greeter](https://github.com/pop-os/cosmic-greeter), [lemurs](https://github.com/coastalwhite/lemurs) and [ly](https://codeberg.org/fairyglade/ly)
- [Fedora's move to Plasma Login Manager](https://fedoraproject.org/wiki/Changes/PlasmaLoginManager)

**Security reviews** (by the openSUSE security team)

- [cosmic-greeter, CVE-2026-25704](https://security.opensuse.org/2026/04/16/cosmic-greeter.html)
- [plasma-login-manager, CVE-2026-25710](https://security.opensuse.org/2026/04/27/plasma-login-manager.html)
- [lightdm-kde-greeter, CVE-2025-62876](https://security.opensuse.org/2025/11/13/lightdm-kde-greeter-auth-helper.html)
