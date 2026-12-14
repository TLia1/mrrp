# Input and the event loop

The greeter is one thread that sleeps until a key, a device, the display or the daemon wakes it. By itself it wakes only to blink the text cursor and, once a minute, to move the clock. Both stop while the display is switched off.

```rust
loop {
    ui.update_timers_and_animations();
    for output in &mut outputs {
        output.draw_if_needed(&mut ui);          // does nothing without a change
    }
    for source in poller.wait(ui.next_deadline())? {
        match source {
            Source::Seat => seat.dispatch()?,        // the VT was switched away, or back
            Source::Input => input.dispatch(&mut ui)?,
            Source::Card(id) => outputs.flip_done(id)?,
            Source::Udev => outputs.rescan()?,
            Source::Daemon => session.message(&mut ui)?,
            Source::Worker => conversation.prompt(&mut ui)?,
        }
    }
}
```

Two things do not arrive as messages, and the greeter finds them out by itself:

- **Waking up after suspend.** The alarm that moves the clock also rings when the time of day jumps. If `CLOCK_BOOTTIME` has moved ahead of `CLOCK_MONOTONIC`, the computer has slept, and the greeter sets the modes again and looks for monitors. Nothing has to speak D-Bus for that.
- **A VT switch that was undone at once.** logind takes the devices away and gives them back, but announces only what is different in the end, and libseat listens to nothing else. The greeter would go on with dead input devices. It therefore checks every input device that libinput closes. If one is dead but still there, and libseat has no explanation within 50 ms, the greeter begins anew, as after any other VT switch.

## Default keys

[Commands and keys](../commands.md#keys-on-the-login-screen) lists them. Enter and Esc are up to the theme, and Slint moves between the controls. The greeter itself handles the keys that have to work with every theme: the next layout, switching VTs, and the default theme.

## Keyboard

- The layout comes from `XKBLAYOUT`, `XKBVARIANT`, `XKBMODEL` and `XKBOPTIONS` in `/etc/vconsole.conf`, which `localectl` writes. On Debian that is `/etc/default/keyboard`. `input.layouts` overrides it.
- All layouts are loaded into one keymap, so switching is instant. The active one belongs next to the password field: a wrong layout is the most common reason for a rejected password.
- Dead keys and Compose need `xkb_compose`, or a password with `ê` cannot be typed on a French keyboard. The tables are in `/usr/share/X11/locale`, which belongs to libX11, so `mrrp doctor` checks that they exist.
- libinput does not repeat keys. The greeter does it with a timer.
- While logind controls the VT, the kernel no longer handles Ctrl+Alt+F-keys. The greeter recognises `XF86Switch_VT_1` to `XF86Switch_VT_12` and asks logind to switch.
- Caps Lock and Num Lock lights must be set by hand, after every change and for each new keyboard.

## Pointer and touch

- The pointer is drawn by the display hardware's cursor plane, so moving it costs no redraw. Its image comes from the Xcursor theme in `cursor.theme`.
- It stays hidden until it moves.
- Touch events become pointer events. An on-screen keyboard comes after 1.0.

## Accessibility

`display.scale` makes everything larger, text included. A default theme with high contrast is meant for 1.0 and not there yet. A screen reader at the login screen is an open question: Slint's accessibility support is tied to its desktop backend, and Mrrp does not use that.
