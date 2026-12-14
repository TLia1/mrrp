# Configuration

Behaviour is set in `/etc/mrrp/mrrp.toml`. Looks come from a [theme](themes.md), and what can be changed about it without touching it is set in the same file. Nothing has to be there: every setting has a default.

- [Changing a setting](#changing-a-setting)
- [Every setting](#every-setting): [greeter](#greeter), [theme_options](#theme_options), [display](#display), [cursor](#cursor), [input](#input), [clock](#clock), [users](#users), [sessions](#sessions), [autologin](#autologin)
- [Pictures of users](#pictures-of-users)
- [Files](#files)
- [When there is a mistake](#when-there-is-a-mistake)
- [Coming from SDDM](#coming-from-sddm)

## Changing a setting

Write only what should differ from the defaults. This uses another theme with a colour of its own, two keyboard layouts, and monitors that are switched off after a minute:

```toml
# /etc/mrrp/mrrp.toml
version = 1

[greeter]
theme = "side-panel"

[theme_options]
accent = "#cba6f7"

[input]
layouts = ["fr:latin9", "us"]

[display]
blank_after = 60
```

Look for mistakes:

```bash
mrrp check
```

Apply it to the next login screen. One that is being used is left alone, and so are sessions:

```bash
sudo systemctl reload mrrp
```

## Every setting

[`packaging/mrrp.toml`](../packaging/mrrp.toml) has the same as one file, to read and copy from. It is installed as `/usr/lib/mrrp/mrrp.toml`, and Mrrp does not read it: the defaults are built in, and a test compares the two.

The only setting outside a section is `version = 1`, the format of the file.

### greeter

The login screen as a whole.

| Setting | Default | What it does |
| --- | --- | --- |
| `theme` | `"default"` | The theme: a folder in `/etc/mrrp/themes` or `/usr/share/mrrp/themes`. `mrrp theme list` shows them, and `mrrp theme apply NAME` changes this line |
| `renderer` | `"auto"` | What draws it: `"auto"` is what the theme asks for, `"cpu"` is always the CPU. `"gpu"` is accepted, but [there is no GPU renderer yet](design/rendering.md#cpu-or-gpu) |
| `power` | `["suspend", "restart", "power-off"]` | What is offered before anyone has logged in. There is also `"hibernate"`, and `[]` offers nothing |
| `idle_exit` | `30` | Seconds until a login screen goes away that nobody uses, while somebody is logged in |
| `command` | none | Another [greeter program](other-greeters.md) instead of a theme, as a list: `["cage", "-s", "--", "my-greeter"]` |

### theme_options

Whatever the theme declares, so it depends on `greeter.theme`. This lists the names, types and current values:

```bash
mrrp theme options
```

```toml
[theme_options]
accent = "#cba6f7"
wallpaper = "/usr/share/backgrounds/hills.png"   # or relative to the theme
```

[Options](themes.md#options) says how each type is written.

### display

| Setting | Default | What it does |
| --- | --- | --- |
| `scale` | `"auto"` | `"auto"`, or a number from 0.5 to 4 |
| `primary` | `"auto"` | The monitor with the login form, by the name of its connector: `"eDP-1"` |
| `blank_after` | `300` | Seconds without input until the monitors are switched off. `0` is never |

For one monitor, by the name of its connector. Each of these can be left out:

```toml
[display.output.HDMI-A-1]
mode = "2560x1440@144"     # without @144, the highest rate there is
scale = 1                  # otherwise as display.scale
enabled = true
```

`ls /sys/class/drm` shows the names, after the card: `card1-HDMI-A-1`. A monitor that refuses its mode gets its preferred one.

### cursor

| Setting | Default | What it does |
| --- | --- | --- |
| `theme` | `"default"` | An Xcursor theme |
| `size` | `24` | Its size in pixels |

### input

| Setting | Default | What it does |
| --- | --- | --- |
| `layouts` | `"system"` | The keyboard layouts. `"system"` is what `localectl` has set, or a list such as `["fr:latin9", "us"]`, each with its variant after a colon. Super+Space goes to the next one |
| `numlock` | `"keep"` | `"keep"`, `"on"` or `"off"` |
| `repeat` | `{ delay = 400, rate = 30 }` | A key that is held: milliseconds until it repeats, and times per second |
| `tap_to_click` | `true` | Whether tapping a touchpad is a click |

### clock

Formats as in `strftime(3)`, in the system's language.

| Setting | Default |
| --- | --- |
| `time` | `"%H:%M"` |
| `date` | `"%A %-d %B"` |

### users

Who is listed on the login screen. This is only about the list: any name can be typed, and PAM decides who may log in.

| Setting | Default | What it does |
| --- | --- | --- |
| `min_uid`, `max_uid` | `1000`, `60513` | Only users with a number in this range are listed |
| `hide` | `[]` | Names to leave out |
| `hide_shells` | `["/usr/bin/nologin", "/usr/bin/false"]` | Users with one of these shells are left out |
| `list` | `"auto"` | `"auto"` lists up to 7 users and otherwise nobody, `"always"` lists all, and with `"never"` the name has to be typed |
| `remember` | `true` | Selects the last user, and each user's last session |
| `allow_root` | `false` | Whether root may log in here |
| `beside_password` | `[]` | What works at the same time as the password. `["fingerprint"]` needs `fprintd` and a finger enrolled with `fprintd-enroll`, and uses `/etc/pam.d/mrrp-fingerprint`. A finger opens no keyring. See [Authentication](design/authentication.md#several-methods-at-once) |

### sessions

| Setting | Default | What it does |
| --- | --- | --- |
| `default` | `"@last"` | The session that is selected: `"@last"` is the one the user had last, or an id such as `"mango"`. The id is the name of its file in `/usr/share/wayland-sessions`, without `.desktop`. One in `/usr/share/xsessions` has `x11:` in front: `"x11:plasmax11"` |
| `hide` | `[]` | Sessions that are not offered, by their ids |
| `environment` | `"login-shell"` | Where the session's variables come from: see below |
| `reuse` | `true` | Logging in again returns to the session that is running. `false` starts another one, which most desktops do not support |
| `start_timeout` | `30` | Seconds to wait until the session draws something, before the login screen comes back. The session goes on. `0` waits forever |

| `environment` | What is read |
| --- | --- |
| `"login-shell"` | `/etc/profile`, `~/.profile`, and the files that the user's own shell reads at a login. Works with bash, zsh and fish |
| `"profile"` | `/etc/profile` and `~/.profile` only |
| `"clean"` | Nothing: only what Mrrp and PAM set is there |

### autologin

| Setting | Default | What it does |
| --- | --- | --- |
| `user` | none | Who is logged in without a password |
| `session` | none | With which session. Without it, the user's last one |
| `again` | `false` | After each logout too, not only once after the computer was started |

Esc stops it while it is under way. If it fails, the login screen says why and asks for a name.

## Pictures of users

The login screen shows the first of these that it can read. `NAME` is the user's name, and the file has no extension:

1. `/var/lib/mrrp/avatars/NAME`
2. `/var/lib/AccountsService/icons/NAME`
3. `~/.face.icon`
4. `~/.face`

It must be a regular file, not a link, of at most 4 MiB. The login screen reads it as the user `mrrp`. On Arch, home folders are closed to other users, so the last two do not work there. `mrrp avatar set` is planned and [not there yet](design/state-and-control.md#control-socket).

## Files

| Path | Contents | Written by |
| --- | --- | --- |
| `/etc/mrrp/mrrp.toml` | Behaviour and theme options | You |
| `/etc/mrrp/conf.d/*.toml` | Fragments, read after it in name order | You, other packages |
| `/etc/mrrp/themes/<name>/` | Your own themes; they win over packaged ones | You |
| `/usr/share/mrrp/themes/<name>/` | Packaged themes | Packages |
| `/usr/lib/mrrp/mrrp.toml` | Every key with its default and a comment, to read and copy from | The Mrrp package |
| `/etc/pam.d/mrrp`, `mrrp-greeter`, `mrrp-autologin`, `mrrp-fingerprint` | [PAM stacks](design/authentication.md#pam-files) | The package, the administrator |
| `/var/lib/mrrp/` | [Last user and session](design/state-and-control.md#state), avatars set with `mrrp avatar` | `mrrpd`, as root |
| `/var/cache/mrrp/` | Wallpapers scaled to each monitor | The greeter only; root never opens it |
| `/run/mrrp/` | [Control socket](design/state-and-control.md#control-socket), last crash report, a note that autologin has had its turn | `mrrpd`, as root |

Later files win key by key. Arrays are replaced, not joined, so the result is easy to predict.

No part of Mrrp changes a file you edit by itself: only `mrrp theme apply` does, when you run it. The `mrrp` user can write to none of them.

## When there is a mistake

A mistake never keeps anyone from logging in.

- A setting with a wrong value is ignored, and the rest of the file counts.
- A setting that does not exist is a warning, with a suggestion if the name is close to one that does.
- A file that is not valid TOML is skipped as a whole, and the one before it applies.

The login screen shows one line such as `mrrp.toml:12:9 clock.time: expected a string, not a number`, and how many more there are. `mrrp check` and the journal have the full list. `mrrp check` fails if there is an error, not if there are only warnings. With a file, it checks that one, for example before it goes to `/etc/mrrp`:

```bash
mrrp check my-mrrp.toml
```

## Coming from SDDM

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
