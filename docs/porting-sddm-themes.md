# Porting an SDDM theme

SDDM's themes are written in QML, and Mrrp cannot run them. Their layout can be written anew in [a theme from scratch](themes.md#a-theme-from-scratch), and most of what they use has an equivalent:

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

## An example: Penumbra

`themes/penumbra` is the port of the SDDM theme of Penumbra. Both were drawn with the same time, user and sessions at 1280 × 800, 1920 × 1080 and 2560 × 1440, and at the first size also after a wrong password, with Caps Lock, while signing in, and with the list and the dialog open. Compared pixel by pixel:

- Everything is in its place, to one pixel. Text has slightly different edges, because Qt and Slint draw glyphs differently.
- The clock's digits stand where Qt puts them, but a 1 has no foot: that shape is part of the font's `tnum`.
- The avatar disc stays at 76 pixels on every screen, as in the original, where Qt lays it out before it knows how large the screen is.

Two things behave differently on purpose. Pressing the name goes to the next user, and whoever is not in the list types their name after "Other…", since Mrrp offers users as a list. In the confirmation, "Cancel" has the keyboard.
