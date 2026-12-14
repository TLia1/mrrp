# Rendering stack

The greeter opens the graphics card through logind, lets Slint draw the theme into ordinary memory, and copies only what changed to the screen. By default no GPU driver is involved, which keeps the login path short and predictable.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## Finding the screens

- The greeter opens its logind session with `libseat` and gets every device from it. It never opens a device node itself, and never needs root.
- During boot, the first card may be `simpledrm`, a stand-in on the firmware's framebuffer that vanishes when the real driver loads. The greeter skips it and waits up to 10 s for a card marked `boot_vga` or `boot_display`, then takes what there is. GDM does the same.
- Each connected monitor gets its preferred mode (or the one in `mrrp.toml`), a free CRTC, two dumb buffers, and its own instance of the theme.
- Monitors on different GPUs need nothing special. The picture is drawn in memory and copied to a buffer on the card that owns the monitor. On the laptop, the panel hangs on the Intel GPU and HDMI on the NVIDIA one.
- For the pointer, the monitors stand side by side, in the order in which the cards list them.
- Hotplug arrives through `udev`. If the monitor with the login form is unplugged, another one becomes `primary`. A monitor that refuses its configured mode gets its preferred one.
- After `blank_after` seconds without input, the displays are switched off. The next key or movement wakes them and does nothing else: nobody could see what it would do. Some monitors report themselves as unplugged while they are off, so hotplug is looked at only after waking.

## Drawing a frame

1. Slint draws the changed regions into a buffer in ordinary memory and reports which rectangles they were.
2. The greeter copies those rectangles, and those of the previous frame, to the back buffer. With two buffers, the back one is always a frame behind.
3. `page_flip` shows it. The next frame waits for the flip event.

Drawing straight into the screen's buffer looks simpler and is far slower, because blending has to read it back:

| One full 1080p frame *(laptop)* | Intel | NVIDIA |
| --- | --- | --- |
| Blend in ordinary memory | 3.0 ms | 3.9 ms |
| Copy to the screen's buffer | 0.29 ms | 5.8 ms |
| Blend directly in the screen's buffer | 296 ms | 3,240 ms |

When nothing changes, nothing is drawn. What remains on an idle login screen is the blinking text cursor, twice a second for a fraction of a millisecond, and the clock, about 1 ms a minute.

## CPU or GPU

Themes are the same for both renderers, so this is a setting and not a fork.

| *(laptop, 1080p, with a wallpaper)* | CPU, the default | GPU (FemtoVG on Intel) |
| --- | --- | --- |
| Process start to first frame | 64 to 88 ms | 161 ms |
| Memory (PSS), two monitors | 50,000 to 60,000 kB | 169,000 kB |
| Full repaint | 5 to 7 ms; 24 to 28 ms at 4K | Not measured |
| Rotation, scaling, background blur | No | Yes |

`renderer = "gpu"` is for themes that animate the whole screen at 4K or need those effects. **It is designed and not there yet:** until a theme needs it, such a theme is drawn by the CPU, and `mrrp check` warns about it. It will go through GBM and EGL. If anything in that chain fails, the greeter will start again with the CPU renderer.

## Why not Slint's own KMS backend

Slint ships a backend called `linuxkms`. Version 1.19.1 does not fit a display manager:

- It drives one monitor only.
- It panics when its VT is switched away (`SeatEvent::Disable` is not implemented).
- It cannot change the keyboard layout, and does not handle Ctrl+Alt+F-keys.
- Its CPU path blends directly in the screen's buffer, the [slow case](#drawing-a-frame) above.

Mrrp implements Slint's public `Platform` trait instead. The prototype needed about 200 lines for output, input, the sandbox and the theme together.

## Images and fonts

- Slint's CPU renderer scales images without smoothing, which looks jagged. Mrrp therefore scales wallpapers and avatars itself, once per monitor size, with a good filter, and caches the result in `/var/cache/mrrp`.
- The cache also makes the start faster: 64 ms to the first frame instead of 82 to 88 ms with a 2560 × 1600 PNG.
- Text covers Latin, Cyrillic, Arabic, Hebrew, Devanagari and Thai, and colour emoji, as long as a font is installed. It uses the system's fonts through fontconfig.
- A theme can bring fonts with `import "fonts/Name.ttf";` in its `.slint` file.
- The greeter carries a small font of its own. On a system without any font, Slint 1.19.1 panics at the first text, even if the theme imports one. Adding the built-in font to Slint's font collection (`set_shared_collection`) fixes that, and a broken font file does no harm. Both were tried.
- `packaging/` runs `fc-cache -s` after installation. Without a font cache, the first start spends about 290 ms searching for fonts, and a VM without any font configuration took 1,500 ms. A second thread does this while the theme is being compiled.

## Performance targets

| Measure | Target | Prototype |
| --- | --- | --- |
| `mrrpd` starts → login screen drawn | under 400 ms | 227 to 238 ms *(VM)* |
| Greeter starts → first frame, with wallpaper | under 200 ms | 141 to 167 ms *(VM)* |
| Key press → updated frame | under 16 ms | 0.3 ms to draw it *(laptop)* |
| Password accepted → VT switched | under 250 ms | 175 to 229 ms *(VM)* |
| Moments without a picture during a login | 0 | 0 *(VM)* |

The built-in theme (M3, without a wallpaper) has its first frame 80 to 160 ms after the greeter's start, and 190 to 310 ms after `mrrpd`'s *(VM)*. The keyboard, the mouse and the pointer's image are opened only after it, which takes another 35 to 100 ms: nobody types before there is something to see.

## Loading a theme

1. Mrrp writes a root file of two lines: it exports `Greeter` from the theme's entry file and `Mrrp` from `@mrrp`. Re-exporting matters: a wrapper component that inherits from the theme would hide its options.
2. It compiles that with `slint_interpreter::Compiler`, with `@mrrp` and `@mrrp-widgets` served from memory and the edition set to the theme's. The [translations](../themes.md#translations) are written into each `@tr()` as a file is read, so the compiler sees a theme in one language, and gettext is not needed at run time.
3. The result is shared: each monitor gets its own instance of it, created in well under 1 ms. In the VM, reading and compiling a theme takes 21 to 78 ms, the most right after the boot, while the fonts are searched in another thread.
4. Globals belong to an instance, so Mrrp sets every change of state on each one.
