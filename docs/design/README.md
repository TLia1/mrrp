# The design of Mrrp

What Mrrp is meant to be, the decisions that follow from it, and what the prototypes have shown. Each part has a document of its own:

- **Who does what:** [Architecture](architecture.md), [Settings, state and control](state-and-control.md)
- **Logging in:** [Authentication](authentication.md), [Users and sessions](sessions.md), [The handoff](handoff.md)
- **The login screen:** [Rendering](rendering.md), [Input](input.md), and [Themes](../themes.md) for what a theme can do
- **What it has to keep to:** [Memory](memory.md), [Security](security.md), [Robustness](robustness.md)
- **Sources:** [References](references.md)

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
- Running SDDM's QML themes. They can be ported (see [Porting an SDDM theme](../porting-sddm-themes.md)).
- A lock screen, although the theme engine is built so that one can reuse it later.

### Where the numbers come from

A number marked *(laptop)* was measured on the laptop that Mrrp is developed on, [an HP Victus](../hardware.md#machines). One marked *(VM)* comes from small prototypes of Mrrp, run in a virtual machine that boots the laptop's own kernel, systemd, PAM and Mango. A *target* has not been measured. Memory is in kB as `/proc` reports it (1 kB = 1024 bytes).

## Key decisions

Mrrp is a small root daemon with one worker process per session, plus a login screen that draws straight on the display hardware and then exits. Each row below is settled for 1.0 unless the [risks](../development/roadmap.md#risks) say otherwise.

| Area | Decision | Why | Rejected |
| --- | --- | --- | --- |
| Language | Rust, with `unsafe` confined to one small crate on the root side | A root program that handles passwords and reads files written by others | C++ and Qt, as SDDM |
| Platform | Linux with systemd 254 or later; tested on 262 | `RestartMode=direct` and a persistent descriptor store make crashes harmless | elogind (after 1.0) |
| Processes | A resident daemon, one worker per session, a greeter that exits | Only the two small ones stay in memory | A daemon that exits completely: nobody would be left to answer a logout or a user switch |
| Concurrency | One thread and one `epoll` loop per process | Little memory, no ordering surprises | tokio, as greetd |
| Own messages | `SOCK_SEQPACKET` socket pairs carrying `postcard` | Whole messages, no socket file to protect, no text to parse as root | D-Bus, JSON over a stream |
| Login screen output | The greeter drives KMS itself | No X server or compositor to start, crash or leave behind | Xorg (SDDM's default), a Wayland compositor |
| Theme language | Slint 1.19, interpreted at run time | A real layout language with animations, usable from Rust, with a CPU renderer and no file or network access for themes | QML (see [Memory](memory.md#compared-with-sddm)); HTML; Catnip's fixed widget set, too limited for what SDDM themes do; egui and iced, which have no themes loadable at run time |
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

The risky parts of this design were built as throwaway prototypes before the design was written down, about 1,750 lines in all. They showed that the design works, and they changed it in several places: the CPU renderer became the default, and the greeter lost the right to decide when it exits.

| Question | Result | Where |
| --- | --- | --- |
| Can the resident part stay small? | Daemon 164 kB and worker 840 kB of private memory during a Mango session | VM |
| Can the change to the desktop be seamless? | Yes: the login screen's last frame stayed 373 to 578 ms, until Mango's first frame | VM |
| What if Mrrp is killed, restarted or stopped? | Mango kept running each time, even without its worker, and a new daemon took the session back | VM |
| Is Slint's CPU renderer fast enough? | Yes: 5 to 7 ms for a full 1080p frame, 0.3 ms for a key press | Laptop, off-screen |
| Does a sandboxed Slint greeter work directly on KMS? | Yes: typed password, Mango started, 31,700 kB (PSS), first frame 141 to 167 ms after its start | VM |
| Can logout and user switching be clean? | Yes: 226 to 241 ms from logout to login screen, 155 to 177 ms when switching, no console text | VM |
| Does the Plymouth splash stay until the login screen? | Yes, with no gap | VM |
| Why did SDDM leave a black screen on 13 December? | Reproduced and explained, see [Why logins can go black](handoff.md#why-logins-can-go-black) | VM |

Not tried yet: drawing on real GPUs, X11 desktops other than the test's, real fingerprint readers, and SELinux. Several monitors, hotplug and suspend work with the VM's virtual hardware since M3, which says little about real drivers. [Risks](../development/roadmap.md#risks) lists what each could break.
