# The handoff

The handoff is the moment between the login screen and the desktop, and it is where display managers fail most visibly. Mrrp keeps the greeter alive, with its last picture on screen, until the session has drawn its own first frame.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## Sequence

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

## Rules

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

## What the prototype showed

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

## When something goes wrong

| What happens | What Mrrp does |
| --- | --- |
| The session exits before it has been on screen for 3 s | Switches back, shows the exit status and the last five lines of its log, and offers to start it with a clean environment |
| The session draws nothing for `start_timeout` seconds | Switches back and says so. The session keeps running, and logging in again returns to it |
| The greeter hangs while it watches for the first frame | Kills it after 10 s without an answer. The session counts as one that works |
| The VT does not change within 3 s | Stays on the login screen with a message, closes the new session, and logs the state of both VTs |
| The greeter crashes during the handoff | Carries on: the switch does not depend on it. Nobody can tell any more whether the session draws, so all that counts is that it runs for 3 s |
| A theme's farewell animation never ends | Switches after 400 ms regardless |
| The boot splash does not let go within 2 s | Kills it: nobody else can draw while it has the display |

## Logging out and switching users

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

## From the boot splash

1. `plymouth deactivate` (21 ms): Plymouth lets go of the display but leaves its picture. It fails at once if there is no splash.
2. The daemon takes VT 1, in graphics mode.
3. The greeter starts. If the splash is Mlem, the daemon gives it the splash's last pictures right after its first message, and the theme can start from them (`Mrrp.splash`).
4. The greeter draws its first frame.
5. `plymouth quit --retain-splash`.

Mlem writes `/run/mlem/handoff.toml` before it answers `deactivate`: for each monitor, its connector, its mode, and a file beside it with its last frame, as raw `XRGB8888`. Only root may read the frames. The daemon checks that the folder, the record and each frame are root's and that nobody else may write them, that a frame has the size its mode says, and that its name is one of Mlem's; then it sends the greeter the file itself, open for reading, with `ToGreeter::Splash`. Nothing is copied, and Mlem may delete the files at `quit` while the greeter reads them.

| Decision | Why | Rejected |
| --- | --- | --- |
| The daemon opens the frames, and passes the open files | The greeter is not root and may not open them; an open file needs no copy and no `memfd` | Frames readable by everyone: they are pictures of the screen |
| The theme decides what to do with the picture, with `SplashCover` ready-made | A theme may want to move what is in it, not only fade it | The greeter fading every theme in over it: a theme that starts from the picture would be faded twice |
| A new message at the end of `ToGreeter` | The others stay as they were, so the version stays 6 | A field in `Hello`, which would need a new version |

With autologin there is no login screen to draw. The greeter program still runs, but only to watch: it draws nothing, says goodbye as soon as it has the graphics cards, and reports the session's first frame. Step 5 follows then. Esc still stops the login, and Ctrl+Alt+F-keys work. If the login fails, or if no session has started after 5 s, the greeter draws after all and takes the place of the splash.

The text greeter needs the console, so it starts after a plain `plymouth quit`. The same happens when the service stops while the splash is there. A splash that does not answer within 2 s is killed.

The unit has `Conflicts=plymouth-quit.service`, otherwise systemd would end the splash first. This is GDM's method. What was on screen *(VM)*, in milliseconds since systemd could start `mrrpd`:

| Boot | The splash | Then |
| --- | --- | --- |
| To the login screen | Until 145 to 160 ms | The login screen |
| Autologin | Until 605 to 654 ms, the last 400 to 425 of them on the session's VT | Mango |
| Autologin of a user who does not exist | Until 148 to 168 ms | The login screen, which says so |

## Why logins can go black

On 13 December 2026, a login on the laptop ended in a black screen for 30 s, and SDDM then killed the session. The cause could be reproduced in the VM:

1. With `DisplayServer=x11-user`, SDDM tells the login screen's X server to stop, and at the same time its helper asks the kernel for the new VT.
2. While shutting down, X changes its VT's mode. If the switch is pending at that moment, the kernel forgets it (rule 4).
3. The helper waits in `VT_WAITACTIVE`, which has no timeout (rule 3). The session is never started, and X is already gone.

Twelve normal logins in a row worked. Pausing X for 1.5 s in the middle of its shutdown reproduced the black screen. On the laptop, X took 1.86 s to shut down that day, so there was plenty of time to lose the race. What ended the wait after about 30 s was not found.

The workaround in SDDM's configuration, `DisplayServer=x11`, avoids the race. Its price is that the X server stays for the whole session, as [Memory](memory.md#compared-with-sddm) shows. In Mrrp, nothing is stopped until the switch is done.
