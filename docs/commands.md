# Commands and keys

The `mrrp` command manages an installation, and `mrrp-preview` shows themes on the desktop. Both read files with the login screen's own code, so they agree with it about what a file means.

- [Keys on the login screen](#keys-on-the-login-screen)
- [mrrp](#mrrp)
- [mrrp doctor](#mrrp-doctor)
- [mrrp log](#mrrp-log)
- [mrrp-preview](#mrrp-preview)
- [The service](#the-service)

The same is in the manual: `man mrrp`, `man mrrp-preview`, `man mrrpd`, `man mrrp.toml` and `man mrrp-theme`.

`cargo xtask`, for those who work on Mrrp, is in [Development](development/README.md#xtask).

## Keys on the login screen

| Key | Action | Handled by |
| --- | --- | --- |
| Enter | Submit the answer | Theme |
| Tab, Shift+Tab | Next or previous control | Slint |
| Esc | Clear the field; when it is empty, go back to the password prompt. Stop an autologin | Theme |
| Super+Space | Next keyboard layout | Mrrp |
| Ctrl+Alt+F1 to F12 | Switch VT. Ctrl+Alt+F1 is always the login screen | Mrrp |
| Ctrl+Alt+Backspace | Restart the login screen with the default theme, for one login | Mrrp |

What a theme handles can be different in another theme. A theme cannot take away the keys that Mrrp handles.

In the text greeter, the fallback when no graphics work:

| Key | Action |
| --- | --- |
| Enter | Submit. Without a name, the one in brackets |
| Tab, at the name | The next session |
| Ctrl+E, at the name | Start the session with a clean environment, or not after all |
| Esc | Back to the name |

## mrrp

| Command | What it does |
| --- | --- |
| `mrrp check [FILE]` | Parses the configuration and the theme with the real code and prints every problem |
| `mrrp doctor` | Looks for anything that Mrrp needs and does not find on this computer, and says what to do about it |
| `mrrp theme list` | Lists the installed themes, with a star at the one in use |
| `mrrp theme apply NAME` | Changes the `theme` line in `mrrp.toml` and nothing else in it. Refuses a theme that is broken |
| `mrrp theme options [NAME]` | Shows a theme's options, with their types and values |
| `mrrp theme new NAME` | Starts a theme from a template in `/etc/mrrp/themes`. Also takes a folder: `./mine` |
| `mrrp theme preview NAME` | Opens a theme in a window. Also takes a folder, and needs [`mrrp-preview`](#mrrp-preview) |
| `mrrp status` | Sessions, VTs, and the memory each Mrrp process uses |
| `mrrp switch [SESSION]` | Shows the login screen, or goes to a running session, by the name in `mrrp status` |
| `mrrp log` | The last login as a timeline |
| `mrrp reload` | Reads the configuration again, as `systemctl reload mrrp` does. Root only |
| `mrrp restart-greeter` | Begins anew with the login screen. Root only |
| `mrrp import-sddm` | Prints the equivalent of your [SDDM configuration](configuration.md#coming-from-sddm) |
| `mrrp avatar set FILE` | Sets your own picture. Not there yet |

A desktop's "Switch user" button can simply run `mrrp switch`. [Control socket](design/state-and-control.md#control-socket) says who may do what.

## mrrp doctor

It changes nothing and needs no rights. An error is what keeps somebody from logging in or takes the graphical login screen away, and makes the command fail. Everything else is a warning.

| It looks at | An error is, for example |
| --- | --- |
| systemd | A version before 254 |
| The unit | It is missing or masked, or has a restriction such as `NoNewPrivileges=` that every session would inherit. Distributions can set those for all services at once |
| The programs | One is missing, its folder is closed to others, or a library that it needs is gone after an update |
| What runs | Mrrp has given up, or does not answer. It is a warning if it is older than what is installed |
| What starts with the computer | Only warnings: it is another display manager, or none, or two |
| Text logins on other VTs | Only a warning |
| PAM | A file is missing, or names another file or a module that is. Rules that do not tell logind about the session. A session class that this systemd does not know |
| Users | There is no user `mrrp`. A user's shell is not in `/etc/shells`, so PAM refuses them |
| Sessions | None is installed that Mrrp can start |
| Graphics | No card has a driver that can show a picture. Only a warning: the login screen would wait 10 s for the card that the computer has started with, or `mrrp.toml` names a connector that is not there |
| Fonts, the sandbox | Only warnings |
| The keyboard | A layout does not exist, so the login screen would use `us` |
| The configuration | `mrrp check` finds an error |

## mrrp log

Shows the last login as a timeline, with the milliseconds since the password was entered, and up to 50 lines of the session's own output. It needs the right to read the system's journal: root, or a member of `wheel`, `adm` or `systemd-journal`.

## mrrp-preview

Shows a theme in a window. It is a package of its own, `mrrp-preview-git`, because it needs a desktop's libraries. `mrrp theme preview` passes these on to it:

| Option | What it does |
| --- | --- |
| `-o NAME=VALUE` | Sets an option of the theme, as `[theme_options]` does |
| `--data FILE` | Made-up users, sessions and questions from a TOML file |
| `--size WIDTHxHEIGHT`, `--scale N`, `--monitors N` | The monitors: one of 1920x1080 without these |
| `--moment MOMENT` | What the login screen is in the middle of: `idle`, `busy`, `prompt`, `starting` or `failed` |
| `--notice` | Shows a notice, as for a broken `mrrp.toml` |
| `--language NAME` | Shows it in another [language](themes.md#translations), such as `fr` |
| `--no-fonts` | Uses only the font that is part of Mrrp |
| `--screenshot FILE` | Writes one picture without opening a window |

In the window, the password is anything but "wrong":

| Key | Action |
| --- | --- |
| F2 | Another size: 1366 × 768, 1920 × 1080, 3840 × 2160 |
| F3 | Another scale: 1, 1.25, 1.5, 2 |
| F4 | One monitor or two |
| F5 | Load the theme again |
| F6 | The next moment: idle, busy, prompt, starting, failed |
| F7 | The next question |
| F8 | A notice |
| F9 | Caps Lock |

## The service

| Command | What it does |
| --- | --- |
| `sudo systemctl reload mrrp` | Reads the configuration again, for the next login screen. Goes back from a fallback to your theme |
| `sudo systemctl restart mrrp` | Starts the installed version. Sessions go on |
