# Troubleshooting

- [Getting back in](#getting-back-in)
- [What you see, and what to do](#what-you-see-and-what-to-do)
- [Finding out more](#finding-out-more)

## Getting back in

1. If the login screen fails, wait: Mrrp falls back to its default theme, then to a text prompt of its own, and systemd to a text login on tty1. A login screen that hangs is replaced after about 15 s.
2. If the theme is the problem, press Ctrl+Alt+Backspace. It brings the default theme, for one login.
3. If the screen stays black for more than 10 s, try Ctrl+Alt+F3 for another text login.
4. If that fails too, edit the kernel command line in the boot menu (`e` in Catnip) and add `systemd.unit=multi-user.target`. The computer then boots to a text login, without any display manager. Try this once before you need it.
5. From a text login, `mrrp doctor` says what is wrong. To go back to SDDM instead:

    ```bash
    sudo systemctl disable mrrp.service && sudo systemctl enable sddm.service && systemctl reboot
    ```

## What you see, and what to do

**On the login screen**

| What you see | Why | What to do |
| --- | --- | --- |
| A line such as `mrrp.toml:12:9 clock.time: …` | There is a mistake in the configuration, and that setting is ignored | `mrrp check` shows all of them |
| The default theme instead of yours, with a banner | Yours is missing, does not compile, crashes or hangs | `mrrp check`, or [preview it](themes.md#previewing). Then `sudo systemctl reload mrrp`: until then the default one stays |
| A text prompt | The default theme has failed too, or no monitor can be used. After an update, a library may be gone | `mrrp doctor`, then `sudo systemctl reload mrrp` |
| A normal text login on tty1 | Mrrp itself has failed five times in 30 s | `mrrp doctor`, and the [journal](#finding-out-more) |
| It takes 10 s to appear after the boot | It waits for the graphics card that the computer has started with, and no driver shows up for it | `mrrp doctor` |

**The password is not accepted**

| What you see | Why | What to do |
| --- | --- | --- |
| It is refused although it is right | Usually the wrong keyboard layout, or Caps Lock | Super+Space goes to the next layout. `input.layouts` sets them |
| Letters such as `ê` cannot be typed | The Compose tables are missing | Install `libx11` |
| The next try has to wait | PAM asks for a delay after a wrong password, about 2 s | |
| It is refused again and again | `pam_faillock` has locked the account, on Arch for 10 minutes after three wrong passwords | Wait, or `faillock --user NAME --reset` as root |
| One user is always refused | Their shell may not be in `/etc/shells` | `mrrp doctor` |

**After the password**

| What you see | Why | What to do |
| --- | --- | --- |
| The login screen again, with "The session ended after … s" and a few lines of text | The desktop has ended or crashed before it was on screen for 3 s | The lines are the last ones of its log, and `mrrp log` has more. If the shell's own files are at fault, start it with a clean environment: the login screen offers that, and in the text greeter it is Ctrl+E |
| The login screen again, with "The session has shown nothing for 30 s" | The desktop runs, but has not drawn anything | Log in again to return to it. `sessions.start_timeout` sets how long Mrrp waits |
| A desktop that was already open | You are logged in, so Mrrp has gone back to that session | `sessions.reuse = false` starts another one. Most desktops do not support two for one user |

**Something is missing**

| What is missing | Why | What to do |
| --- | --- | --- |
| A session | It is an X11 session, which Mrrp does not start yet. Or its file says `NoDisplay`, or names a program in `TryExec` that is not installed. Or `sessions.hide` has it | [Session files](design/sessions.md#session-files) has the rules |
| All users | There are more than seven, so the name has to be typed | `users.list = "always"` |
| One user | Their number is outside `users.min_uid` and `max_uid`, or they are hidden by `hide` or `hide_shells` | Their name can still be typed |
| A user's picture | The login screen cannot read it. On Arch, home folders are closed to other users | [Pictures of users](configuration.md#pictures-of-users) |

## Finding out more

| Command | What it shows |
| --- | --- |
| `mrrp doctor` | Anything that Mrrp needs and does not find on this computer. [What it looks at](commands.md#mrrp-doctor) |
| `mrrp check` | Every mistake in the configuration and the theme |
| `mrrp log` | The last login step by step, with the last lines that the session has written |
| `mrrp status` | Who is logged in on which VT, and Mrrp's memory |
| `journalctl --boot --unit=mrrp.service` | What systemd and the daemon say |
| `journalctl --boot --identifier=mrrpd --identifier=mrrp-greeter` | What Mrrp's own programs say |
| `journalctl --boot --identifier=mrrp-session` | What the sessions have written. There is no log file in the home folder |

Reading the system's journal, and so `mrrp log`, needs root or the group `wheel`, `adm` or `systemd-journal`.

[Robustness and fallbacks](design/robustness.md) has every failure that Mrrp knows and what it does then. [Hardware tests](hardware.md#quirks) collects what certain computers have needed.
