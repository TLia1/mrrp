# Architecture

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

## Processes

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
- Abandoning a login must kill the process that asks for the password, as [Authentication](authentication.md#three-rules-that-are-easy-to-get-wrong) explains.

## Messages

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
    Splash { output: String, width: u32, height: u32 }, // carries a file: Mlem's last picture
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

A session is named by its id, never by a command. [Other greeters](../other-greeters.md) are the exception, and the daemon refuses `BeginForeign` from any other. A greeter that has been taken over can then start only what is installed in `/usr/share/wayland-sessions` and `/usr/share/xsessions`.

## The seat is a state machine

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

## Login flow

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

Mrrp spends nearly all its life in the marked box, which is why the [memory goal](memory.md) is about that state only.
