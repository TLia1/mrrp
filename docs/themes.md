# Themes

A theme is a folder with a `.slint` file, a short `theme.toml` and its assets. Slint's language describes layout, colours, states and animations, and a theme can place anything anywhere. What it cannot do is touch the network, other programs, or files outside its folder.

Three themes come with Mrrp: `default`, with a clock and the password field in the centre, `side-panel`, with a panel on the left in one colour, and `penumbra`, a port of Penumbra's SDDM theme. This uses one of them, from the next login screen on:

```bash
sudo mrrp theme apply side-panel
```

- [Three levels of customisation](#three-levels-of-customisation)
- [A theme of your own](#a-theme-of-your-own)
- [Theme folder](#theme-folder), [pictures](#pictures), [fonts](#fonts)
- [A theme from ready-made parts](#a-theme-from-ready-made-parts)
- [The @mrrp interface](#the-mrrp-interface): everything a theme can know and ask for
- [A theme from scratch](#a-theme-from-scratch)
- [What every theme has to do](#what-every-theme-has-to-do): a list to go through before others use yours
- [Options](#options)
- [Translations](#translations)
- [What the CPU renderer cannot do](#what-the-cpu-renderer-cannot-do)
- [Previewing](#previewing)
- [Failure and fallback](#failure-and-fallback)
- [Giving it to others](#giving-it-to-others)

See also [Porting an SDDM theme](porting-sddm-themes.md), and [Loading a theme](design/rendering.md#loading-a-theme) for what Mrrp does with one.

## Three levels of customisation

| Level | You edit | Good for |
| --- | --- | --- |
| [Options](#options) | `[theme_options]` in `mrrp.toml` | Another wallpaper, colour, font or clock format, in a packaged theme |
| [A theme](#a-theme-of-your-own) | A `.slint` file, with ready-made parts or from scratch | Your own layout and behaviour |
| [Another greeter](other-greeters.md) | `greeter.command` | A login screen in any toolkit, or in a terminal |

## A theme of your own

1. Write one to start from, into a new folder. It uses the [ready-made parts](#a-theme-from-ready-made-parts):

    ```bash
    mrrp theme new ./my-theme
    ```

2. Open it in a window, which follows each change you save. This needs the package `mrrp-preview-git`:

    ```bash
    mrrp theme preview ./my-theme
    ```

3. Install it:

    ```bash
    sudo cp -r my-theme /etc/mrrp/themes/
    ```

4. Use it from the next login screen on. A theme that is broken is refused:

    ```bash
    sudo mrrp theme apply my-theme
    ```

The language is [Slint](https://docs.slint.dev/latest/docs/slint/), which takes an hour to learn for somebody who knows CSS or QML. Nothing on this page needs Rust.

From a copy of this repository, without installing anything, `cargo run --release -p mrrp-cli -- theme new ./my-theme` and `cargo run --release -p mrrp-preview -- ./my-theme` do the first two.

Each login screen runs the theme in a [sandbox](design/security.md#the-greeters-sandbox). A theme does see the password while it is typed, as any login screen must. Install themes from people you trust.

## Theme folder

```text
my-theme/
├── theme.toml
├── theme.slint
├── wallpaper.png
├── fonts/Inter-Light.ttf
├── lang/fr.po              # its texts in French
└── preview.png             # for a gallery; Mrrp does not read it
```

```toml
[theme]
name = "My theme"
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

### Pictures

Slint's CPU renderer scales images without smoothing, which looks jagged. `[images]` in `theme.toml` has Mrrp prepare them with a good filter instead, once for each size of monitor. The name is the one of the option that gets the picture:

| Key | What it does |
| --- | --- |
| `fit` | What to do if the monitor has another shape. `"cover"` cuts something off, `"contain"` leaves something empty |
| `size` | The length of the sides of a square, in logical pixels |
| `blur` | How far to blur it, in logical pixels |
| `from` | The option with the original, if it is not this one |

A blurred copy of the wallpaper, shown through a panel, gives the frosted-glass look without a GPU. It is computed once.

### Fonts

A theme uses the system's fonts by name. It can bring its own with `import "fonts/Name.ttf";` in its `.slint` file. If there are no others, Inter is part of the greeter.

## A theme from ready-made parts

`@mrrp-widgets` brings the pieces every login screen needs:

| Part | What it is |
| --- | --- |
| `LoginCard` | Who logs in, the password field, and what became of it |
| `PasswordField` | Only the field. The arrow keys go to another user, and Esc goes back |
| `Avatar` | The user's picture, or the first letter of their name |
| `UserButtons` | Everybody, if there is more than one |
| `Clock` | The time, and the date below it |
| `SessionButton` | The session that starts. Pressed, it is the next one |
| `CleanButton` | Offers a clean environment after a session that has just failed |
| `PowerButtons` | Suspend, restart and the like, as `greeter.power` allows |
| `Notice` | What is wrong with the configuration or the theme, across the top |
| `Action` | A button, for anything else |
| `Style` | A global with the colours `accent`, `ink`, `base` and `alarm`, and the `radius` of fields and buttons. All parts go by it |

[`widgets.slint`](../crates/mrrp-theme/ui/widgets.slint) has their properties. This is a complete theme, with a coloured panel on the left:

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

## The @mrrp interface

Everything a theme can know or ask for is in one global. This is version 1, and [`mrrp.slint`](../crates/mrrp-theme/ui/mrrp.slint) has it with more comments:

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
    in property <string> message;              // errors and information, translated
    in property <string> notice;               // what is wrong with the configuration
    in property <bool> caps-lock;
    in property <string> time;
    in property <[string]> time-characters;
    in property <string> date;
    in property <string> hostname;
    in property <image> splash;                // the boot splash's last picture, from Mlem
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
- `splash` is what the boot splash left on this monitor, at the monitor's size in pixels, if the splash is [Mlem](https://github.com/tlia1/mlem). With Plymouth, or none, it is empty. See [Starting from the boot splash](#starting-from-the-boot-splash).
- Properties may be added within a version. Removing or changing one makes a new version, and Mrrp keeps the old one for themes that ask for it.

## Starting from the boot splash

With Mlem as the boot splash, the login screen can grow out of its last picture: `Mrrp.splash` has it, for each monitor. The ready-made `SplashCover` shows it over everything, holds it for 300 ms so that the first frame is the splash's last, and then fades it into the theme in 600 ms. Put it last, so that it is on top:

```slint
import { LoginCard, SplashCover, Style } from "@mrrp-widgets";

export component Greeter inherits Window {
    background: Style.base;
    LoginCard { init => { self.focus(); } }
    SplashCover { }   // hold: 300ms, fade: 600ms
}
```

Without Mlem it is not there, and the theme is the same as without it. The default theme has one. A theme can also use `Mrrp.splash` in its own way, such as to move a logo that is in it; `Mrrp.splash.width > 0` says whether there is a picture.

```bash
mrrp-preview ./my-theme --splash last-frame.png
```

- The picture is the splash's last frame, drawn again by Mlem for this, not read from the screen. A typed passphrase is never in it.
- It is seamless only if the greeter keeps the mode that the splash had, which it does when it wants the monitor's preferred mode.

## A theme from scratch

The parts are ordinary Slint code and a theme does not have to use them. This one is closer to `penumbra`, and is the theme the prototype logged in with:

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
            text: Mrrp.caps-lock ? @tr("Caps Lock is on") : Mrrp.message;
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
        if Mrrp.can-suspend: Action { text: @tr("Suspend"); ink: root.ink; clicked => { Mrrp.power(PowerAction.suspend); } }
        Action { text: @tr("Restart"); ink: root.ink; clicked => { Mrrp.power(PowerAction.restart); } }
        Action { text: @tr("Shut down"); ink: root.ink; clicked => { Mrrp.power(PowerAction.power-off); } }
    }
}
```

## What every theme has to do

With `LoginCard`, `UserButtons`, `SessionButton`, `PowerButtons` and `Notice`, the first seven are done. Each can be tried in the [preview](#previewing), with the key or option in the last column.

| It has to | Because otherwise | Try it with |
| --- | --- | --- |
| Show `prompt`, and hide what is typed only if `prompt-secret` is true | Nobody can answer a one-time code or choose a new password | F7 |
| Give the field the keyboard at the start, and again when it comes back after having been hidden | People type into nothing | F6 twice, then type |
| Call `submit` with the answer and empty the field | The password stays on the screen, and Enter sends it twice | Type, then Enter |
| Show `message`, whatever the phase is, with room for two lines | "Wrong name or password" and "Place your finger on the reader" go unread | The password `wrong` |
| Say that Caps Lock is on, and which layout is used if there are several | These two are why a right password is refused | F9 |
| Offer the users and the sessions, and the buttons that `can-suspend` and its sisters allow | Only the first user gets in, and only to the first desktop | |
| Show `notice` somewhere, if there is one | Whoever looks after the computer never learns what is wrong | F8 |
| Work without any user in `users`: then `prompt` asks for the name | The list is empty where `mrrp.toml` hides it, or with more than seven users | `--data` with `users = []` |
| Put the password field only where `primary` is true | Every monitor has one, and all get the same letters | F4 |
| Fit 1366 × 768, and twice the scale on a 4K monitor | A button is outside of the picture on somebody's laptop | F2, F3 |
| Leave room for [longer texts](#translations) | German does not fit | `--language de` |

Take no answer while `phase` is `busy`: one has just been sent. Take one as soon as it is `prompt`, even if PAM has not asked yet: Mrrp keeps it until then.

`debug("text", value);` anywhere in the code prints to the terminal of the preview, and to the journal on the login screen.

## Options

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

## Translations

The login screen speaks the system's language, the one in `/etc/locale.conf` (or, on Debian, `/etc/default/locale`), as far as somebody has translated it. Mrrp has its own texts in German, Spanish and French, and English for everybody else. `prompt`, `message` and `notice` are already translated when a theme gets them, and so are the [ready-made parts](#a-theme-from-ready-made-parts). What PAM's own modules ask is in the language they choose.

A theme's own texts are translated if they are inside of `@tr()`:

```slint
Text { text: @tr("Good to see you"); }
Text { text: @tr("{} is logged in", Mrrp.users[Mrrp.user].label); }
```

The translations are in the theme's folder, in one `.po` file for each language: `lang/fr.po`, or `lang/pt_BR.po` for one country's. These are the files that gettext uses, and any editor for them will do:

```po
msgid "Good to see you"
msgstr "Content de vous revoir"

msgid "{} is logged in"
msgstr "{} est connecté"
```

Write them by hand, or let [slint-tr-extractor](https://docs.slint.dev/latest/docs/slint/guide/development/translations/) collect the texts of your `.slint` files. Nothing has to be compiled. This shows the result, whatever the language of your desktop is:

```bash
mrrp theme preview ./my-theme --language fr
```

- What the theme does not translate is looked up among Mrrp's own texts, so `@tr("Suspend")`, `@tr("Restart")` and `@tr("Shut down")` cost nothing. [`lang/fr.po`](../crates/mrrp-theme/lang/fr.po) has all of them. What is not there either stays as it is in the `.slint` file.
- A theme that compares a text of Mrrp's must compare the translated one: `Mrrp.message == @tr("Wrong name or password.")`.
- `@tr("context" => "text")` tells two meanings of a text apart, with `msgctxt "context"` in the file. The extractor writes the name of the component there, and that is fine as well.
- There are no plurals: `@tr("{n} user" | "{n} users" % count)` works, in English only.
- Entries that are marked as `fuzzy` are not used. `mrrp check` reports a translation with other places for values than its text, and a line that makes no sense.
- Translations are often a third longer. Leave them room, and look at the German ones first.

For another language in Mrrp itself, copy `crates/mrrp-theme/lang/fr.po`, translate it, and add it to the list at the top of [`words.rs`](../crates/mrrp-theme/src/words.rs). A unit test says what is missing. The journal, the `mrrp` command and the text greeter are in English only: they are what one looks up, and the last one has to work with the kernel's own font.

## What the CPU renderer cannot do

| Wish | With the CPU renderer | Instead |
| --- | --- | --- |
| Blur what is behind a panel | Not drawn | A blurred copy of the wallpaper from `[images]` |
| Rotate or scale an element | Ignored without a warning | Animate position, size, colour or opacity |
| Enlarge or shrink an image smoothly | Jagged | SVG for icons; let `[images]` prepare photos |
| Shadows, rounded clipping, linear and radial gradients, paths | Drawn | |

`mrrp check` looks for these names in every theme, since Slint itself says nothing. There is no GPU renderer yet: none of the bundled themes needs one, so [step 10 of M5](development/milestones.md#m5--themes) was left out. A theme with `renderer = "gpu"` is drawn by the CPU, and `mrrp check` warns about it.

## Previewing

It is a package of its own, `mrrp-preview-git`. `mrrp theme preview side-panel` opens the theme in a window, with the same renderer and theme code as the greeter, and reloads it on every save. Instead of a name it also takes a folder, such as the one that `mrrp theme new ./mine` has written. The password is anything but "wrong".

- Made-up users, sessions and prompts come from a TOML file (`--data`, with `crates/mrrp-preview/made-up.toml` as the example). [Keys](commands.md#mrrp-preview) switch between phases, so a failed login or an expired password can be styled without causing one.
- Problems are printed in the terminal, and while the theme is broken, the window shows what the login screen would: the default theme and a banner.
- Presets cover 1366 × 768, 1920 × 1080 and 3840 × 2160, one or two monitors, and scales from 1 to 2.
- `--screenshot out.png` writes one frame without opening a window, after all animations have ended. `cargo xtask golden` compares such pictures with those in `tests/golden`, drawn with the built-in font so that they are the same on every computer.

## Failure and fallback

- The theme is missing, does not compile or has no `Greeter`: the built-in default theme, with the first error in a banner.
- The theme crashes the greeter, hangs it or shows nothing: the daemon starts the greeter again with the default theme, at once or after about 15 s. It stays until the next `systemctl reload mrrp`, and a banner says why.
- An option has the wrong type, or names an image that cannot be read: its default from `theme.toml` or the `.slint` file, a banner and a line in the journal.
- That image cannot be read either: the theme's background colour shows instead.
- There are no fonts: one is part of the greeter, and every theme falls back to it.

Ctrl+Alt+Backspace starts the default theme at any time. The greeter handles it before the theme sees the key, so even a theme that swallows everything cannot lock you out.

## Giving it to others

A theme is complete in its folder. Others copy it to `/etc/mrrp/themes`, and a package installs it to `/usr/share/mrrp/themes`. Before that:

1. Go through [what every theme has to do](#what-every-theme-has-to-do).
2. Let Mrrp look for mistakes. Once the theme is the one in use, this names anything the CPU does not draw, options that do not exist, and broken translations:

    ```bash
    mrrp check
    ```

3. Make a picture of it:

    ```bash
    mrrp theme preview ./my-theme --size 1920x1080 --screenshot my-theme/preview.png
    ```

4. Say where the pictures and fonts are from, and under which licence, in a file next to them.
5. Keep `api` and `slint` in `theme.toml`. They are what lets a later Mrrp show the theme as you have made it.
