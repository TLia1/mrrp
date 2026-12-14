//! Keyboards, mice, touchpads and touchscreens: from libinput's events to
//! what they mean here (docs/DESIGN.md, "Input and the event loop").

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Instant;

use input::event::device::DeviceEvent;
use input::event::keyboard::{KeyState, KeyboardEvent, KeyboardEventTrait};
use input::event::pointer::{Axis, ButtonState, PointerEvent, PointerScrollEvent};
use input::event::touch::{TouchEvent, TouchEventPosition, TouchEventSlot};
use input::event::{Event, EventTrait};
use input::{Device, DeviceCapability, Led, Libinput};
use mrrp_core::config;
use slint::SharedString;
use slint::platform::PointerEventButton;

use crate::keyboard::{Effect, Keyboard};
use crate::seat::Seat;

/// How far one notch of a wheel scrolls, as Slint has it elsewhere.
const NOTCH: f32 = 60.0;

/// What libinput calls one notch.
const NOTCH_UNITS: f64 = 120.0;

/// libinput's devices with a position have no pixels. It is asked for one in
/// this many.
const FINE: u32 = 1 << 16;

/// Something that a person has done.
#[derive(Debug, Clone, PartialEq)]
pub enum Happening {
    Press(SharedString),
    /// A key that is held down types again.
    Repeat(SharedString),
    Release(SharedString),
    SwitchVt(i32),
    /// Somebody cannot do anything with the theme.
    DefaultTheme,
    /// The pointer has been moved by this many pixels.
    Move(f64, f64),
    /// It has been put somewhere: 0 to 1 from left to right, and from top to
    /// bottom.
    Place(f64, f64),
    Button(PointerEventButton, bool),
    /// By this many pixels, unscaled.
    Scroll(f32, f32),
    /// The same as [`Self::Place`], by a finger.
    Touch(f64, f64),
    /// The finger is gone.
    Lift,
}

/// All input devices.
pub struct Input {
    libinput: Libinput,
    pub keyboard: Keyboard,
    keyboards: Vec<Device>,
    /// What their lights show.
    lights: Led,
    tap_to_click: bool,
    /// Only the first finger counts.
    finger: Option<u32>,
}

impl Input {
    /// Only while the seat is ours.
    pub fn new(seat: &Seat, keyboard: Keyboard, config: &config::Input) -> io::Result<Self> {
        Ok(Self {
            libinput: seat.input()?,
            lights: keyboard.lights(),
            keyboard,
            keyboards: Vec::new(),
            tap_to_click: config.tap_to_click,
            finger: None,
        })
    }

    /// Everything that has happened since the last call.
    pub fn happenings(&mut self, now: Instant) -> io::Result<Vec<Happening>> {
        self.libinput.dispatch()?;
        let mut happenings = Vec::new();
        while let Some(event) = self.libinput.next() {
            happenings.extend(self.understand(event, now));
        }
        self.light_up();
        Ok(happenings)
    }

    /// What a key that is held down types again, if it is time.
    pub fn repeated(&mut self, now: Instant) -> Option<Happening> {
        self.keyboard.repeated(now).map(Happening::Repeat)
    }

    pub fn next_layout(&mut self) {
        self.keyboard.next_layout();
        self.light_up();
    }

    /// Closes the devices, which somebody else will use. Returns what ends
    /// with that.
    pub fn suspend(&mut self) -> Vec<Happening> {
        self.libinput.suspend();
        // It releases everything itself, but what it says about that could
        // be about keys of somebody else.
        while self.libinput.next().is_some() {}
        self.keyboards.clear();
        let lift = self.finger.take().map(|_| Happening::Lift);
        self.keyboard.release_all().into_iter().map(Happening::Release).chain(lift).collect()
    }

    pub fn resume(&mut self) -> io::Result<()> {
        self.libinput.resume().map_err(|()| io::Error::other("libinput cannot open the devices again"))
    }

    fn understand(&mut self, event: Event, now: Instant) -> Option<Happening> {
        match event {
            Event::Device(DeviceEvent::Added(event)) => {
                self.set_up(event.device());
                None
            }
            Event::Device(DeviceEvent::Removed(event)) => {
                let gone = event.device();
                self.keyboards.retain(|keyboard| *keyboard != gone);
                None
            }
            Event::Keyboard(KeyboardEvent::Key(key)) => self.key(key.key(), key.key_state(), now),
            Event::Pointer(event) => pointer(&event),
            Event::Touch(event) => self.touch(&event),
            _ => None,
        }
    }

    fn set_up(&mut self, mut device: Device) {
        if device.config_tap_finger_count() > 0 {
            let _ = device.config_tap_set_enabled(self.tap_to_click);
        }
        if device.has_capability(DeviceCapability::Keyboard) {
            device.led_update(self.lights);
            self.keyboards.push(device);
        }
    }

    fn key(&mut self, key: u32, state: KeyState, now: Instant) -> Option<Happening> {
        let effect = match state {
            KeyState::Pressed => self.keyboard.press(key, now),
            KeyState::Released => self.keyboard.release(key),
        };
        match effect {
            Effect::Nothing => None,
            Effect::Press(text) => Some(Happening::Press(text)),
            Effect::Release(text) => Some(Happening::Release(text)),
            Effect::SwitchVt(vt) => Some(Happening::SwitchVt(vt)),
            Effect::DefaultTheme => Some(Happening::DefaultTheme),
            Effect::NextLayout => {
                self.keyboard.next_layout();
                None
            }
        }
    }

    /// Lights the keyboards' lamps, if something has changed.
    fn light_up(&mut self) {
        let lights = self.keyboard.lights();
        if lights != self.lights {
            self.lights = lights;
            for keyboard in &mut self.keyboards {
                keyboard.led_update(lights);
            }
        }
    }

    fn touch(&mut self, event: &TouchEvent) -> Option<Happening> {
        let slot = |event: &dyn TouchEventSlot| event.seat_slot();
        let place = |event: &dyn TouchEventPosition| {
            let part = |position: f64| position / f64::from(FINE);
            Happening::Touch(part(event.x_transformed(FINE)), part(event.y_transformed(FINE)))
        };
        match event {
            TouchEvent::Down(down) if self.finger.is_none() => {
                self.finger = Some(slot(down));
                Some(place(down))
            }
            TouchEvent::Motion(motion) if self.finger == Some(slot(motion)) => Some(place(motion)),
            TouchEvent::Up(up) if self.finger == Some(slot(up)) => self.finger.take().map(|_| Happening::Lift),
            TouchEvent::Cancel(_) => self.finger.take().map(|_| Happening::Lift),
            _ => None,
        }
    }
}

impl AsFd for Input {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.libinput.as_fd()
    }
}

fn pointer(event: &PointerEvent) -> Option<Happening> {
    let part = |position: f64| position / f64::from(FINE);
    Some(match event {
        PointerEvent::Motion(motion) => Happening::Move(motion.dx(), motion.dy()),
        PointerEvent::MotionAbsolute(motion) => {
            Happening::Place(part(motion.absolute_x_transformed(FINE)), part(motion.absolute_y_transformed(FINE)))
        }
        PointerEvent::Button(button) => {
            Happening::Button(name_of(button.button()), button.button_state() == ButtonState::Pressed)
        }
        PointerEvent::ScrollWheel(wheel) => {
            scroll(wheel, |axis| (wheel.scroll_value_v120(axis) / NOTCH_UNITS) as f32 * NOTCH)
        }
        PointerEvent::ScrollFinger(finger) => scroll(finger, |axis| finger.scroll_value(axis) as f32),
        PointerEvent::ScrollContinuous(other) => scroll(other, |axis| other.scroll_value(axis) as f32),
        _ => return None,
    })
}

/// An event names only the axes that have moved. libinput complains about
/// questions after the others.
fn scroll(event: &impl PointerScrollEvent, pixels: impl Fn(Axis) -> f32) -> Happening {
    let on = |axis| if event.has_axis(axis) { -pixels(axis) } else { 0.0 };
    Happening::Scroll(on(Axis::Horizontal), on(Axis::Vertical))
}

/// The kernel's numbers for the buttons of a mouse.
fn name_of(button: u32) -> PointerEventButton {
    match button {
        0x110 => PointerEventButton::Left,
        0x111 => PointerEventButton::Right,
        0x112 => PointerEventButton::Middle,
        0x115 => PointerEventButton::Forward,
        0x116 => PointerEventButton::Back,
        _ => PointerEventButton::Other,
    }
}
