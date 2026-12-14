# Other greeter programs

With `greeter.command`, Mrrp runs any program that speaks greetd's protocol instead of a theme:

```toml
[greeter]
command = ["cage", "-s", "--", "my-greeter"]
```

The price is security: such a greeter sends a command line instead of a session id, and Mrrp has to run it. That is why it is allowed only when `greeter.command` is set.

## What has been tried

| Greeter | In the virtual machine |
| --- | --- |
| tuigreet 0.10.2 | A wrong password, the right one, the session, and the next login screen after it |
| A small Quickshell 0.3.2 greeter in Mango | The same. From the greeter's compositor to the desktop's there was a picture at every moment |
| ReGreet | Not tried yet |

The `greeter-command` [scenario](development/testing.md#scenarios) has a small greeter of its own, so it needs none of these.

## How it works

`mrrp-greetd` sits in between: it owns the socket in `GREETD_SOCK` and speaks Mrrp's messages on the other side, so the daemon never reads JSON.

- These greeters expect to exit after `start_session`, before the new session starts, which would leave a gap. The bridge withholds its answer until the session has taken over. To the greeter that is only a slow reply, and its last frame stays on screen.
- A greeter in a terminal, such as tuigreet, gets a VT left in text mode.
- Quickshell has a `Greetd` service (version 0.3.2 includes it). Penumbra's own shell could therefore draw the login screen, with a small compositor under it. It would use more memory while it is shown, and none afterwards.

## What is different

- The bridge answers the daemon's pings itself. A foreign greeter that crashes is replaced by the default theme, but one that hangs is not noticed. Ctrl+Alt+F3 is the way out, unless its compositor hangs too.
- It knows nothing of the notices, the Ctrl+Alt+Backspace or the sandbox of Mrrp's own greeter.
- A command with `XDG_SESSION_TYPE=x11` has to start the X server itself, for example with `startx`, as it does with greetd. Mrrp's own login screen does that [for its sessions](design/sessions.md#x11-sessions).
