//! All monitors together: which there are, which has the login form, and
//! where the pointer is (docs/design/rendering.md, "Finding the screens").

use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use drm::control::{connector, crtc};
use mrrp_core::config::{self, Config, Problem};
use mrrp_sys::log;
use mrrp_sys::poller::{Interest, Poller};
use mrrp_theme::{Choices, Request, Theme, View, Windows};
use slint::Image;
use slint::SharedString;
use slint::platform::{PointerEventButton, WindowEvent};

use crate::cover::Shown;
use crate::cursor;
use crate::display::{Display, Outcome};
use crate::input::Happening;
use crate::output::{Card, Monitor, Output, assign};
use crate::seat::Seat;

/// Every monitor, with the theme on it.
pub struct Screens {
    seat: Seat,
    poller: Rc<Poller>,
    theme: Theme,
    windows: Windows,
    asks: Rc<dyn Fn(Request)>,
    display: config::Display,
    cursor: config::Cursor,
    /// Each with the number that the poller knows it by.
    cards: Vec<(u64, Rc<Card>)>,
    next_number: u64,
    displays: Vec<Display>,
    /// What they show.
    view: View,
    /// Which of the displays has the login form.
    primary: usize,
    /// None until the pointer has moved.
    pointer: Option<(f64, f64)>,
    /// What the finger touches: there is nothing to see then.
    by_touch: bool,
    /// Monitors that do not work with the mode from `mrrp.toml`.
    refused: Vec<String>,
    /// The boot splash's last picture on each monitor, by its name.
    splashes: Vec<(String, Image)>,
}

/// What [`Screens::draw`] has found out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    /// Everything that is new is on its way to the screens.
    All,
    /// The screens belong to someone else.
    Paused,
}

impl Screens {
    /// `first_number` and those after it are the poller's numbers for cards.
    pub fn new(
        seat: &Seat,
        (poller, first_number): (&Rc<Poller>, u64),
        (theme, windows): (Theme, Windows),
        asks: Rc<dyn Fn(Request)>,
        config: &Config,
    ) -> Self {
        Self {
            seat: seat.clone(),
            poller: poller.clone(),
            theme,
            windows,
            asks,
            display: config.display.clone(),
            cursor: config.cursor.clone(),
            cards: Vec::new(),
            next_number: first_number,
            displays: Vec::new(),
            view: View::default(),
            primary: 0,
            pointer: None,
            by_touch: false,
            refused: Vec::new(),
            splashes: Vec::new(),
        }
    }

    /// The boot splash's last picture on the monitor `output`, for the theme
    /// there, now or when it is set up.
    pub fn splash(&mut self, output: String, picture: Image) {
        for display in self.displays.iter().filter(|display| display.name == output) {
            display.screen.set_splash(&picture);
        }
        self.splashes.retain(|(name, _)| *name != output);
        self.splashes.push((output, picture));
    }

    /// What is wrong with the theme, as far as it has been shown.
    pub fn theme_problems(&self) -> Vec<Problem> {
        self.theme.problems()
    }

    pub fn has_cards(&self) -> bool {
        !self.cards.is_empty()
    }

    pub fn has_monitors(&self) -> bool {
        !self.displays.is_empty()
    }

    /// What is on the monitors that this greeter has not drawn.
    pub fn pictures_of_others(&self) -> Vec<Shown> {
        let mut pictures = Vec::new();
        for (number, card) in &self.cards {
            let own = self.displays.iter().filter(|display| Rc::ptr_eq(display.output.card(), card));
            let others = card.shown().filter(|shown| !own.clone().any(|display| display.output.has_drawn(*shown)));
            pictures.extend(others.map(|shown| (*number, shown.into())));
        }
        pictures
    }

    /// Opens the cards that are new, and closes those that are not listed.
    pub fn use_cards(&mut self, nodes: &[&Path]) {
        for (number, card) in std::mem::take(&mut self.cards) {
            if nodes.contains(&card.node()) {
                self.cards.push((number, card));
            } else {
                log!("{} is gone", card.node().display());
                self.displays.retain(|display| !Rc::ptr_eq(display.output.card(), &card));
                let _ = self.poller.remove(card.as_fd());
            }
        }
        for node in nodes {
            if self.cards.iter().any(|(_, card)| card.node() == *node) {
                continue;
            }
            match self.open(node) {
                Ok(card) => self.cards.push(card),
                Err(e) => log!("{} cannot be used: {e}", node.display()),
            }
        }
    }

    fn open(&mut self, node: &Path) -> io::Result<(u64, Rc<Card>)> {
        let card = Rc::new(Card::open(&self.seat, node)?);
        let number = self.next_number;
        self.next_number += 1;
        self.poller.add(card.as_fd(), Interest::Read, number)?;
        Ok((number, card))
    }

    /// Shows the theme on every monitor that is plugged in, and no other.
    /// Those that were there before keep what is typed on them. To `probe`
    /// asks the monitors instead of the kernel.
    pub fn rescan(&mut self, probe: bool) {
        let mut before = std::mem::take(&mut self.displays);
        let primary = before.get(self.primary).map(identity);
        for (_, card) in self.cards.clone() {
            let mut monitors = card.monitors(probe).unwrap_or_else(|e| {
                log!("the monitors of {}: {e}", card.node().display());
                Vec::new()
            });
            monitors.retain(|monitor| self.settings(&monitor.name).is_none_or(|settings| settings.enabled));
            let is_on = |display: &Display, monitor: &Monitor| {
                Rc::ptr_eq(display.output.card(), &card) && display.output.connector() == monitor.connector
            };
            let kept = |monitor: &Monitor| Some(before.iter().find(|d| is_on(d, monitor))?.output.crtc());
            let crtcs = assign(&monitors, kept);
            // First those that go, so that the new ones find room.
            let fits = |display: &Display| {
                let mut pairs = monitors.iter().zip(&crtcs);
                pairs.any(|(m, crtc)| is_on(display, m) && crtc.is_some_and(|crtc| display.output.fits(m, crtc)))
            };
            before.retain(|display| !Rc::ptr_eq(display.output.card(), &card) || fits(display));
            for (monitor, crtc) in monitors.iter().zip(crtcs) {
                if let Some(index) = before.iter().position(|display| is_on(display, monitor)) {
                    self.displays.push(before.remove(index));
                    continue;
                }
                let Some(crtc) = crtc else {
                    log!("{} has nothing that could drive {} too", card.node().display(), monitor.name);
                    continue;
                };
                match self.set_up(&card, monitor, crtc) {
                    Ok(display) => self.displays.push(display),
                    Err(e) => log!("{} cannot be used: {e}", monitor.name),
                }
            }
        }
        self.arrange(primary);
    }

    fn settings(&self, name: &str) -> Option<&config::Output> {
        self.display.outputs.get(name)
    }

    fn set_up(&self, card: &Rc<Card>, monitor: &Monitor, crtc: crtc::Handle) -> io::Result<Display> {
        let settings = self.settings(&monitor.name);
        let mode = settings.and_then(|settings| settings.mode).filter(|_| !self.refused.contains(&monitor.name));
        let output = Output::new(card, monitor, crtc, mode)?;
        let scale = match settings.and_then(|settings| settings.scale).unwrap_or(self.display.scale) {
            config::Scale::Auto => output.natural_scale(),
            config::Scale::Fixed(scale) => scale,
        };
        let (width, height) = output.size();
        let (driver, refresh) = (card.driver(), output.refresh());
        log!("{}: {width}x{height}@{refresh:.2}, scale {scale}, {driver}", monitor.name);
        let theme = (&self.theme, &self.windows);
        let display = Display::new(&monitor.name, monitor.built_in, output, scale, theme, &self.asks);
        let display = display.map_err(io::Error::other)?;
        display.screen.update(&self.view);
        if let Some((_, picture)) = self.splashes.iter().find(|(name, _)| *name == monitor.name) {
            display.screen.set_splash(picture);
        }
        Ok(display)
    }

    /// Puts the monitors side by side, and the login form on one of them.
    fn arrange(&mut self, before: Option<Identity>) {
        let mut left = 0.0;
        for display in &mut self.displays {
            display.left = left;
            left += f64::from(display.output.size().0);
        }
        let names: Vec<(&str, bool)> = self.displays.iter().map(|d| (d.name.as_str(), d.built_in)).collect();
        let before = before.and_then(|before| self.displays.iter().position(|d| identity(d) == before));
        self.primary = choose_primary(&names, &self.display.primary, before);
        for (index, display) in self.displays.iter().enumerate() {
            display.screen.set_primary(index == self.primary);
        }
        // It may have been on a monitor that is gone.
        if self.pointer.is_some() {
            self.move_by(0.0, 0.0);
        }
    }

    /// Somebody else has used the screens: the next frame starts from the
    /// beginning.
    pub fn forget(&mut self) {
        self.displays.iter_mut().for_each(Display::forget);
    }

    /// Switches all monitors off, until the next frame.
    pub fn darken(&mut self) {
        for display in &mut self.displays {
            if let Err(e) = display.output.darken() {
                log!("{} stays on: {e}", display.name);
            }
        }
    }

    pub fn update(&mut self, view: &View) {
        self.view.clone_from(view);
        self.displays.iter().for_each(|display| display.screen.update(view));
    }

    /// What somebody has chosen on one of the monitors, if it is not what
    /// they all show.
    pub fn choices(&self) -> Option<Choices> {
        self.displays.iter().map(|display| display.screen.choices()).find(|choices| *choices != self.view.choices)
    }

    /// Shows what has changed.
    pub fn draw(&mut self, now: Instant) -> Drawn {
        let mut refused = None;
        for display in &mut self.displays {
            if display.is_stuck(now) {
                log!("{} has lost a frame", display.name);
                display.forget();
            }
            let is_first = !display.has_shown();
            match display.draw(now) {
                Outcome::Nothing | Outcome::Shown => {}
                Outcome::Paused => return Drawn::Paused,
                Outcome::Failed(e) => {
                    log!("{} does not take the picture: {e}", display.name);
                    let name = &display.name;
                    let wanted = self.display.outputs.get(name).is_some_and(|settings| settings.mode.is_some());
                    if is_first && wanted && !self.refused.contains(name) {
                        refused = Some(name.clone());
                    }
                }
            }
        }
        if let Some(name) = refused {
            // Perhaps with the mode that it prefers.
            self.displays.retain(|display| display.name != name);
            self.refused.push(name);
            self.rescan(false);
        }
        Drawn::All
    }

    /// The card with this number has something to say.
    pub fn flipped(&mut self, number: u64) -> io::Result<()> {
        let Some((_, card)) = self.cards.iter().find(|(other, _)| *other == number) else { return Ok(()) };
        for crtc in card.flipped()? {
            let shows =
                |display: &&mut Display| Rc::ptr_eq(display.output.card(), card) && display.output.crtc() == crtc;
            if let Some(display) = self.displays.iter_mut().find(shows) {
                display.output.flipped();
            }
        }
        Ok(())
    }

    /// Whether the person can see and use the login screen, as far as that
    /// is possible. Without any monitor it is ready for one.
    pub fn are_ready(&self) -> bool {
        self.displays.iter().all(Display::is_settled)
            && (self.displays.is_empty() || self.displays.iter().any(Display::has_shown))
    }

    /// Whether the last frame is on all monitors, and nothing moves.
    pub fn are_still(&self) -> bool {
        self.displays.iter().all(Display::is_still)
    }

    /// Whether one of them waits for nothing but time to pass.
    pub fn are_moving(&self) -> bool {
        self.displays.iter().any(|display| display.output.flipping_since().is_none() && display.is_moving())
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.displays.iter().filter_map(Display::deadline).min()
    }

    /// Their names, for the journal.
    pub fn describe(&self) -> String {
        let names: Vec<&str> = self.displays.iter().map(|display| display.name.as_str()).collect();
        if names.is_empty() { "no monitor".to_owned() } else { names.join(", ") }
    }

    /// Passes on what a person has done.
    pub fn input(&mut self, happening: Happening) {
        match happening {
            Happening::Press(text) => self.key(|text| WindowEvent::KeyPressed { text }, text),
            Happening::Repeat(text) => self.key(|text| WindowEvent::KeyPressRepeated { text }, text),
            Happening::Release(text) => self.key(|text| WindowEvent::KeyReleased { text }, text),
            Happening::Move(x, y) => {
                self.by_touch = false;
                self.move_by(x, y);
            }
            Happening::Place(x, y) => {
                self.by_touch = false;
                self.move_into(self.primary, x, y);
            }
            Happening::Button(button, down) => self.press(button, down),
            Happening::Scroll(x, y) => {
                if let Some((display, at)) = self.pointed() {
                    display.scroll(at, (x, y));
                }
            }
            Happening::Touch(x, y) => {
                let is_new = !self.by_touch;
                self.by_touch = true;
                // Touchscreens are usually part of the computer.
                let index = self.displays.iter().position(|display| display.built_in).unwrap_or(self.primary);
                self.move_into(index, x, y);
                if is_new {
                    self.press(PointerEventButton::Left, true);
                }
            }
            Happening::Lift => {
                self.press(PointerEventButton::Left, false);
                if let Some((display, _)) = self.pointed() {
                    display.send(WindowEvent::PointerExited);
                }
                self.by_touch = false;
                self.pointer = None;
            }
            // Not for the theme.
            Happening::SwitchVt(_) | Happening::DefaultTheme => {}
        }
    }

    fn key(&self, event: impl Fn(SharedString) -> WindowEvent, text: SharedString) {
        if let Some(display) = self.displays.get(self.primary) {
            display.send(event(text));
        }
    }

    fn press(&self, button: PointerEventButton, down: bool) {
        if let Some((display, at)) = self.pointed() {
            display.press(at, button, down);
        }
    }

    /// The display that the pointer is on, and its pixel there.
    fn pointed(&self) -> Option<(&Display, (f64, f64))> {
        let (index, at) = self.pointed_index()?;
        Some((&self.displays[index], at))
    }

    fn pointed_index(&self) -> Option<(usize, (f64, f64))> {
        let (x, y) = self.pointer?;
        let index = self.displays.iter().rposition(|display| display.left <= x)?;
        Some((index, (x - self.displays[index].left, y)))
    }

    fn move_into(&mut self, index: usize, x: f64, y: f64) {
        let Some(display) = self.displays.get(index) else { return };
        let (width, height) = display.output.size();
        self.move_to((display.left + x * f64::from(width), y * f64::from(height)));
    }

    /// The first movement begins in the middle of the login form.
    fn move_by(&mut self, x: f64, y: f64) {
        let middle = || {
            let display = self.displays.get(self.primary)?;
            let (width, height) = display.output.size();
            Some((display.left + f64::from(width) / 2.0, f64::from(height) / 2.0))
        };
        if let Some((old_x, old_y)) = self.pointer.or_else(middle) {
            self.move_to((old_x + x, old_y + y));
        }
    }

    fn move_to(&mut self, to: (f64, f64)) {
        let sizes = self.displays.iter().map(|display| display.output.size());
        let Some(to) = keep_inside(to, sizes) else { return };
        let before = self.pointed_index().map(|(index, _)| index);
        self.pointer = Some(to);
        let Some((index, at)) = self.pointed_index() else { return };
        if let Some(before) = before.filter(|before| *before != index) {
            self.displays[before].send(WindowEvent::PointerExited);
        }
        self.displays[index].point(at);
    }

    /// Loads the pointer for the monitors that have none yet. Without that, it
    /// cannot be seen there.
    pub fn prepare_cursors(&mut self) {
        for display in self.displays.iter_mut().filter(|display| !display.has_cursor) {
            display.has_cursor = true;
            let size = (self.cursor.size as f32 * display.scale()).round() as u32;
            let image = cursor::Image::load(&self.cursor.theme, size, display.output.cursor_limit());
            if let Err(e) = display.output.set_cursor(&image) {
                log!("{} has no pointer: {e}", display.name);
            }
        }
    }

    /// Shows the pointer where it is now. Once for many small movements.
    pub fn place_cursor(&mut self) {
        let at = self.pointed_index().filter(|_| !self.by_touch);
        for (index, display) in self.displays.iter_mut().enumerate() {
            let here = at.filter(|(pointed, _)| *pointed == index);
            display.output.point(here.map(|(_, (x, y))| (x as i32, y as i32)));
        }
    }
}

/// A card, and one of its sockets. Two cards may count those alike.
type Identity = (*const Card, connector::Handle);

fn identity(display: &Display) -> Identity {
    (Rc::as_ptr(display.output.card()), display.output.connector())
}

/// Where the login form goes. `before` is where it is now, if that is still
/// there: it moves only if it has to, or if `mrrp.toml` says so.
fn choose_primary(monitors: &[(&str, bool)], wanted: &config::Monitor, before: Option<usize>) -> usize {
    let wanted = match wanted {
        config::Monitor::This(name) => monitors.iter().position(|(other, _)| other == name),
        config::Monitor::Auto => None,
    };
    let built_in = || monitors.iter().position(|(_, built_in)| *built_in);
    wanted.or(before).or_else(built_in).unwrap_or(0)
}

/// How close the pointer comes to the right and the lower edge. Not a whole
/// pixel, or a slow movement would never get to the next monitor.
const EDGE: f64 = 1.0 / 256.0;

/// The closest place on a monitor. They are side by side, from the left, and
/// not all equally high.
fn keep_inside((x, y): (f64, f64), sizes: impl Iterator<Item = (u32, u32)>) -> Option<(f64, f64)> {
    let mut left = 0.0;
    let mut found = None;
    for (width, height) in sizes {
        if found.is_none() || x >= left {
            let last = |start: f64, length: u32| start + f64::from(length) - EDGE;
            found = Some((x.clamp(left, last(left, width)), y.clamp(0.0, last(0.0, height))));
        }
        left += f64::from(width);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_form_stays_where_it_is() {
        let monitors = [("HDMI-A-1", false), ("eDP-1", true), ("DP-1", false)];
        let auto = config::Monitor::Auto;
        let this = |name: &str| config::Monitor::This(name.to_owned());
        assert_eq!(choose_primary(&monitors, &auto, None), 1, "a laptop's own");
        assert_eq!(choose_primary(&monitors[..1], &auto, None), 0);
        assert_eq!(choose_primary(&monitors, &auto, Some(2)), 2);
        assert_eq!(choose_primary(&monitors, &this("DP-1"), Some(0)), 2);
        assert_eq!(choose_primary(&monitors, &this("DP-9"), Some(0)), 0);
        assert_eq!(choose_primary(&monitors, &this("DP-9"), None), 1);
        assert_eq!(choose_primary(&[], &auto, None), 0);
    }

    #[test]
    fn the_pointer_never_leaves_the_monitors() {
        let inside = |x, y| keep_inside((x, y), [(1920, 1080), (1280, 720)].into_iter());
        assert_eq!(inside(100.5, 200.5), Some((100.5, 200.5)));
        assert_eq!(inside(-5.0, 2000.0), Some((0.0, 1080.0 - EDGE)));
        assert_eq!(inside(1920.0, 1000.0), Some((1920.0, 720.0 - EDGE)), "the second one is not as high");
        assert_eq!(inside(1919.75, 0.0), Some((1919.75, 0.0)), "on the way to it");
        assert_eq!(inside(9999.0, 5.0), Some((3200.0 - EDGE, 5.0)));
        assert_eq!(keep_inside((1.0, 1.0), std::iter::empty()), None);
    }
}
