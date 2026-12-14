# Settings, state and control

What Mrrp reads, what it remembers, and how other programs talk to it. [Configuration](../configuration.md) has the settings themselves.

## Parser

- Parse in two passes, as in Catnip: text to a table with positions (`toml::de::DeTable`), then typed getters with defaults. The second pass collects every problem instead of stopping at the first.
- An unknown key is a warning, with a did-you-mean suggestion. A key of the wrong type is an error for that key only: its default applies, and so does the rest of the file.
- `mrrp check` runs the same code and prints the same messages, with the whole path of each file. It fails if there is an error, not if there are only warnings.
- The daemon needs about ten keys and drops the rest after reading. The greeter reads the files itself.

## When the config is broken

A file that is not valid TOML is skipped as a whole and the layer below it applies. The login screen shows one line such as `mrrp.toml:12:9 clock.time: expected a string, not a number`, and how many more there are. The journal has the full list. Logging in always stays possible, because every key has a built-in default.

## State

Mrrp remembers two things: the last user, and each user's last session.

```toml
# /var/lib/mrrp/state.toml, written by mrrpd
version = 1
last_user = "alice"

[last_session]
"alice" = "mango"
```

The daemon writes it once a session has settled, only if something changed: into a temporary file, synced, then renamed over the old one. A session that dies at once is therefore not the one that is offered next time. A state file that cannot be read is treated as empty.

The greeter receives these values in its first message and cannot write them. With `users.remember = false` it receives none, and nothing is written. SDDM and its KDE successor give the login screen's user a home folder instead, and root working in that folder is what led to the second flaw under [Lessons from other display managers](security.md#lessons-from-other-display-managers).

## Control socket

There is one socket for the rest of the system. `/run/mrrp/control.sock` serves the `mrrp` command and the D-Bus front end. The daemon reads the caller's identity from the kernel (`SO_PEERCRED`), limits a message to 4 KiB, and allows:

| Request | Allowed for |
| --- | --- |
| `status` | Everyone, limited to their own sessions |
| `switch` (show the login screen) | Root, and the user whose session is in front |
| `switch <session>` | Root, and the owner of that session |
| `reload`, `restart-greeter` | Root |
| The login screen for a user that is named | [`mrrp-dbus`](#d-bus), if that user could ask for it |
| `avatar`, with an open file (not there yet, and in no milestone) | Root, and each user for their own picture. The daemon copies up to 4 MiB and never decodes it |

There is one request and one answer, and the daemon hangs up. It serves 16 callers at a time, and none of them can make it wait. A session is named as logind names it. For somebody who asks about a session of another user, it does not exist.

A desktop's "Switch user" button can simply run `mrrp switch`.

## D-Bus

Some desktops look for `org.freedesktop.DisplayManager` instead, which LightDM introduced. `XDG_SEAT_PATH` in the session tells them where. The bus starts `mrrp-dbus` when somebody asks, and it exits after 30 s without work, so it costs nothing in between. The daemon stays free of D-Bus.

| On D-Bus | What Mrrp does |
| --- | --- |
| `Seat.SwitchToGreeter` | Brings the login screen |
| `Seat.SwitchToUser` | The same. Whoever it is logs in there, which returns to the session that they have |
| `Seat.Lock`, `Seat.SwitchToGuest` | Refuses. logind locks sessions, and there is no guest account |
| `Seats`, `CanSwitch`, `HasGuestAccount` | One seat, yes, no |
| `Sessions` | An empty list. logind knows the sessions, and tells desktops more about them |

`mrrp-dbus` runs as a user of its own, without any privilege and with two sockets. It asks the bus for the caller's user ID and passes that on, so the daemon has to believe it. Three things keep that small:

- The daemon believes only the user who owns `/run/mrrp-dbus`. systemd makes that folder when the program starts, and only root can make folders in `/run`. The daemon needs to look up no name for that.
- It believes only one thing, that a user wants the login screen. Then the same rule applies as on the socket: their session must be in front.
- It never believes that root asks.

A program that took `mrrp-dbus` over could show the login screen to whoever sits at the computer, and nothing else.
