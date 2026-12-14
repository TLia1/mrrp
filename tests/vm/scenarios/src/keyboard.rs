//! A keyboard that the kernel takes for a real one: what is typed on it goes
//! to the VT in front, or to the compositor there.
//!
//! The keys come from inside the VM, so a scenario can time what follows.

use std::ffi::{c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

// linux/uinput.h.
const UI_SET_EVBIT: c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: c_ulong = 0x4004_5565;
const UI_DEV_SETUP: c_ulong = 0x405c_5503;
const UI_DEV_CREATE: c_ulong = 0x5501;

// linux/input-event-codes.h.
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
pub const ESC: u16 = 1;
pub const BACKSPACE: u16 = 14;
pub const TAB: u16 = 15;
pub const E: u16 = 18;
pub const ENTER: u16 = 28;
pub const CTRL: u16 = 29;
pub const ALT: u16 = 56;
pub const F1: u16 = 59;
pub const F2: u16 = 60;
pub const F3: u16 = 61;
pub const SUPER: u16 = 125;
pub const M: u16 = 50;
const LAST_KEY: u16 = 127;

/// `struct uinput_setup`.
#[repr(C)]
struct Setup {
    bus: u16,
    vendor: u16,
    product: u16,
    version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[derive(Debug)]
pub struct Keyboard {
    device: File,
}

impl Keyboard {
    pub fn new() -> Result<Self> {
        let device = OpenOptions::new().write(true).open("/dev/uinput").context("opening /dev/uinput")?;
        let set = |request, value: c_int| {
            // SAFETY: both requests take a number.
            check(unsafe { libc::ioctl(device.as_raw_fd(), request, value) })
        };
        set(UI_SET_EVBIT, EV_KEY.into())?;
        for key in 1..=LAST_KEY {
            set(UI_SET_KEYBIT, key.into())?;
        }
        let mut name = [0; 80];
        name[..13].copy_from_slice(b"Mrrp scenario");
        let setup = Setup { bus: 3, vendor: 1, product: 1, version: 1, name, ff_effects_max: 0 };
        // SAFETY: the request reads one `struct uinput_setup`, which `Setup` is.
        check(unsafe { libc::ioctl(device.as_raw_fd(), UI_DEV_SETUP, &raw const setup) })?;
        // SAFETY: the request takes nothing.
        check(unsafe { libc::ioctl(device.as_raw_fd(), UI_DEV_CREATE) })?;
        Ok(Self { device })
    }

    /// Types lower-case letters, digits and `-` on a US keyboard. `\n` is Enter.
    /// Returns when the last key went down.
    pub fn type_text(&self, text: &str) -> Result<Instant> {
        let mut last = Instant::now();
        for c in text.chars() {
            last = self.press(&[key(c)?])?;
        }
        Ok(last)
    }

    /// Presses keys together, such as Super and M. Returns when the last one
    /// went down.
    pub fn press(&self, keys: &[u16]) -> Result<Instant> {
        for &key in keys {
            self.event(key, 1)?;
        }
        let pressed = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        for &key in keys.iter().rev() {
            self.event(key, 0)?;
        }
        std::thread::sleep(Duration::from_millis(2));
        Ok(pressed)
    }

    fn event(&self, key: u16, value: i32) -> io::Result<()> {
        // `struct input_event`: a time, which the kernel fills in, then type,
        // code and value.
        let mut events = [0; 48];
        for (event, (kind, code, value)) in
            events.as_chunks_mut::<24>().0.iter_mut().zip([(EV_KEY, key, value), (EV_SYN, 0, 0)])
        {
            event[16..18].copy_from_slice(&kind.to_ne_bytes());
            event[18..20].copy_from_slice(&code.to_ne_bytes());
            event[20..24].copy_from_slice(&value.to_ne_bytes());
        }
        (&self.device).write_all(&events)
    }
}

fn key(c: char) -> Result<u16> {
    // Rows of keys have consecutive codes.
    for (row, first) in [("1234567890-", 2), ("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44), ("\n", ENTER)] {
        if let Some(at) = row.find(c) {
            return Ok(first + u16::try_from(at)?);
        }
    }
    bail!("no key for {c:?}")
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_where_a_us_keyboard_has_them() {
        for (c, code) in [('1', 2), ('-', 12), ('q', 16), ('t', 20), ('m', M), ('e', E), ('\n', ENTER)] {
            assert_eq!(key(c).unwrap(), code, "{c:?}");
        }
        assert!(key('!').is_err());
        assert_eq!(size_of::<Setup>(), 92);
    }
}
