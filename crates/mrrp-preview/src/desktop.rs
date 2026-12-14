//! The window on the desktop. It shows the monitors that exist only here,
//! made smaller if they do not fit, and passes on what is typed and clicked.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use mrrp_core::config::Severity;
use mrrp_theme::{Monitor, Phase};
use slint::SharedString;
use slint::platform::{Key, PointerEventButton, WindowEvent as SlintEvent, duration_until_next_timer_update};
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key as Pressed, KeyLocation, NamedKey};
use winit::window::{Window, WindowId};

use crate::made_up::{MadeUp, Moment, Play};
use crate::stage::Stage;

pub const KEYS: &str = "\
Keys in the window:
  F2  another size: 1366x768, 1920x1080, 3840x2160
  F3  another scale: 1, 1.25, 1.5, 2
  F4  one monitor or two
  F5  load the theme again
  F6  idle, busy, prompt, starting, failed
  F7  the next question
  F8  a notice
  F9  Caps Lock";

const SIZES: [(u32, u32); 3] = [(1366, 768), (1920, 1080), (3840, 2160)];
const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// How often the theme's files are looked at, and how long one frame of an
/// animation takes.
const LOOK: Duration = Duration::from_millis(300);
const FRAME: Duration = Duration::from_millis(16);

/// What is around the monitors.
const AROUND: u32 = 0x0020_2020;

type Pixels = Surface<OwnedDisplayHandle, Rc<Window>>;

struct Desktop {
    stage: Stage,
    play: Play,
    /// The file with the made-up people.
    data: Option<PathBuf>,
    window: Option<(Rc<Window>, Pixels)>,
    stamps: BTreeMap<PathBuf, SystemTime>,
    looked: Instant,
    /// When [`Play::next`] began.
    since: Option<Instant>,
    /// The monitor below the mouse, and where the mouse is on it.
    mouse: Option<(usize, slint::LogicalPosition)>,
    /// The one that the keys go to.
    active: usize,
    /// The theme's own notice is shown, not one from the data.
    has_notice: bool,
    error: Option<String>,
}

/// Opens the window, and returns when it is closed.
pub fn show(stage: Stage, play: Play, data: Option<PathBuf>) -> Result<(), String> {
    let mut desktop = Desktop {
        stage,
        play,
        data,
        window: None,
        stamps: BTreeMap::new(),
        looked: Instant::now(),
        since: None,
        mouse: None,
        active: 0,
        has_notice: false,
        error: None,
    };
    desktop.load()?;
    println!("{KEYS}");
    let events = EventLoop::new().map_err(|e| format!("no window can be opened here: {e}"))?;
    events.run_app(&mut desktop).map_err(|e| e.to_string())?;
    desktop.error.map_or(Ok(()), Err)
}

/// The one after `now`, and the first after the last.
fn after<T: PartialEq + Copy>(all: &[T], now: T) -> T {
    let next = all.iter().position(|one| *one == now).map_or(0, |index| (index + 1) % all.len());
    all[next]
}

impl Desktop {
    /// Loads the theme again, and says what is wrong with it.
    fn load(&mut self) -> Result<(), String> {
        let others: Vec<_> = self.data.iter().map(PathBuf::as_path).collect();
        self.stamps = self.stage.stamps(&others);
        let began = Instant::now();
        let problems = self.stage.load().map_err(|e| e.to_string())?;
        crate::report(&problems);
        let errors = problems.iter().filter(|problem| problem.severity == Severity::Error).count();
        println!("loaded in {} ms, {errors} errors", began.elapsed().as_millis());
        let view = self.play.view_mut();
        match &self.stage.notice {
            Some(notice) => view.notice.clone_from(notice),
            None if self.has_notice => view.notice.clear(),
            None => {}
        }
        self.has_notice = self.stage.notice.is_some();
        self.active = 0;
        Ok(())
    }

    fn load_or_end(&mut self, events: &ActiveEventLoop) {
        if let Err(e) = self.load() {
            self.error = Some(e);
            events.exit();
        }
    }

    /// What one of the preview's own keys does. Returns whether it is one.
    fn on_own_key(&mut self, key: NamedKey, events: &ActiveEventLoop) -> bool {
        let monitor = self.stage.monitor();
        match key {
            NamedKey::F2 => {
                let (width, height) = after(&SIZES, (monitor.width, monitor.height));
                self.stage.change(Monitor { width, height, ..monitor }, self.stage.count());
                self.load_or_end(events);
            }
            NamedKey::F3 => {
                let scale = after(&SCALES, monitor.scale);
                self.stage.change(Monitor { scale, ..monitor }, self.stage.count());
                self.load_or_end(events);
            }
            NamedKey::F4 => {
                self.stage.change(monitor, after(&[1, 2], self.stage.count()));
                self.load_or_end(events);
            }
            NamedKey::F5 => self.load_or_end(events),
            NamedKey::F6 => {
                let next = match self.play.view().phase {
                    Phase::Idle => Moment::Busy,
                    Phase::Busy => Moment::Prompt,
                    Phase::Prompt => Moment::Starting,
                    Phase::Starting => Moment::Failed,
                    Phase::Failed => Moment::Idle,
                };
                self.play.go_to(next);
            }
            NamedKey::F7 => self.play.next_question(),
            NamedKey::F8 => self.play.toggle_notice(),
            NamedKey::F9 => {
                let view = self.play.view_mut();
                view.caps_lock = !view.caps_lock;
            }
            _ => return false,
        }
        if let Some((window, _)) = &self.window {
            let Monitor { width, height, scale } = self.stage.monitor();
            window.set_title(&format!("mrrp-preview · {width} × {height} · scale {scale}"));
            // The window may have another shape now.
            window.request_redraw();
        }
        true
    }

    /// How a point in the window becomes one on the monitors: how much
    /// smaller they are, and where they begin.
    fn fit(&self, window: PhysicalSize<u32>) -> (f64, f64, f64) {
        let (width, height) = self.stage.size();
        let (wide, high) = (f64::from(window.width.max(1)), f64::from(window.height.max(1)));
        let factor = (f64::from(width) / wide).max(f64::from(height) / high).max(1.0);
        let left = (wide - f64::from(width) / factor) / 2.0;
        let top = (high - f64::from(height) / factor) / 2.0;
        (factor, left.floor(), top.floor())
    }

    fn on_mouse(&mut self, x: f64, y: f64) {
        let Some((window, _)) = &self.window else { return };
        let (factor, left, top) = self.fit(window.inner_size());
        let before = self.mouse;
        self.mouse = self.stage.at((x - left) * factor, (y - top) * factor);
        if let Some((index, _)) = before
            && self.mouse.is_none_or(|(now, _)| now != index)
        {
            self.stage.send(index, SlintEvent::PointerExited);
        }
        if let Some((index, position)) = self.mouse {
            self.stage.send(index, SlintEvent::PointerMoved { position });
        }
    }

    fn on_button(&mut self, button: MouseButton, state: ElementState) {
        let Some((index, position)) = self.mouse else { return };
        let button = match button {
            MouseButton::Left => PointerEventButton::Left,
            MouseButton::Right => PointerEventButton::Right,
            MouseButton::Middle => PointerEventButton::Middle,
            _ => return,
        };
        self.active = index;
        self.stage.send(
            index,
            match state {
                ElementState::Pressed => SlintEvent::PointerPressed { position, button },
                ElementState::Released => SlintEvent::PointerReleased { position, button },
            },
        );
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let Some((index, position)) = self.mouse else { return };
        let (delta_x, delta_y) = match delta {
            // As far as the login screen scrolls for one step.
            MouseScrollDelta::LineDelta(x, y) => (x * 60.0, y * 60.0),
            MouseScrollDelta::PixelDelta(delta) => (delta.x as f32, delta.y as f32),
        };
        self.stage.send(index, SlintEvent::PointerScrolled { position, delta_x, delta_y });
    }

    /// Draws the monitors into the window.
    fn paint(&mut self) -> Result<(), String> {
        let Some(size) = self.window.as_ref().map(|(window, _)| window.inner_size()) else { return Ok(()) };
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let (factor, left, top) = self.fit(size);
        let Some((window, pixels)) = &mut self.window else { return Ok(()) };
        pixels.resize(width, height).map_err(|e| e.to_string())?;
        let mut buffer = pixels.buffer_mut().map_err(|e| e.to_string())?;
        // Four points of what becomes one pixel are enough to read small text.
        let points: &[f64] = if factor > 1.0 { &[0.25, 0.75] } else { &[0.5] };
        for (y, row) in buffer.chunks_exact_mut(size.width as usize).enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                let mut sum = [0_u32; 3];
                let mut count = 0;
                for (inside_y, inside_x) in points.iter().flat_map(|y| points.iter().map(move |x| (y, x))) {
                    let from = (
                        ((x as f64 - left + inside_x) * factor).floor(),
                        ((y as f64 - top + inside_y) * factor).floor(),
                    );
                    if from.0 < 0.0 || from.1 < 0.0 {
                        continue;
                    }
                    if let Some(colour) = self.stage.pixel(from.0 as u32, from.1 as u32) {
                        sum.iter_mut().zip(colour).for_each(|(sum, part)| *sum += u32::from(part));
                        count += 1;
                    }
                }
                let [red, green, blue] = sum.map(|part| part.checked_div(count).unwrap_or_default());
                *pixel = if count == 0 { AROUND } else { red << 16 | green << 8 | blue };
            }
        }
        window.pre_present_notify();
        buffer.present().map_err(|e| e.to_string())
    }

    /// Loads the theme again if one of its files is not as it was.
    fn look(&mut self, events: &ActiveEventLoop) {
        if self.looked.elapsed() < LOOK {
            return;
        }
        self.looked = Instant::now();
        let others: Vec<_> = self.data.iter().map(PathBuf::as_path).collect();
        if self.stage.stamps(&others) == self.stamps {
            return;
        }
        if let Some(file) = &self.data {
            match MadeUp::load(Some(file)) {
                Ok(data) => self.play = Play::new(data, self.play.words()),
                Err(e) => eprintln!("{e}"),
            }
        }
        self.load_or_end(events);
    }

    /// Does what the theme has asked for, and what was only a matter of time.
    fn go_on(&mut self) {
        if let Some(choices) = self.stage.choices(self.play.view()) {
            self.play.view_mut().choices = choices;
        }
        for request in self.stage.asked() {
            self.since = None;
            if let Some(answer) = self.play.on(request) {
                println!("the theme {answer}");
            }
        }
        match self.play.next {
            Some((after, _)) if self.since.get_or_insert_with(Instant::now).elapsed() >= after => {
                self.since = None;
                self.play.go_on();
            }
            Some(_) => {}
            None => self.since = None,
        }
    }
}

impl ApplicationHandler for Desktop {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (width, height) = self.stage.size();
        let room = events.primary_monitor().or_else(|| events.available_monitors().next()).map(|m| m.size());
        let room = room.unwrap_or(PhysicalSize::new(1920, 1080));
        let factor = (f64::from(width) / (f64::from(room.width) * 0.9))
            .max(f64::from(height) / (f64::from(room.height) * 0.85))
            .max(1.0);
        let size = PhysicalSize::new(f64::from(width) / factor, f64::from(height) / factor);
        let attributes = Window::default_attributes().with_title("mrrp-preview").with_inner_size(size);
        let open = || {
            let window = Rc::new(events.create_window(attributes).map_err(|e| e.to_string())?);
            let context = Context::new(events.owned_display_handle()).map_err(|e| e.to_string())?;
            let pixels = Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
            Ok((window, pixels))
        };
        match open() {
            Ok(window) => self.window = Some(window),
            Err(e) => {
                self.error = Some(e);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.paint() {
                    self.error = Some(e);
                    events.exit();
                }
            }
            WindowEvent::Resized(_) => {
                if let Some((window, _)) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let is_down = event.state == ElementState::Pressed;
                if let Pressed::Named(key) = event.logical_key
                    && is_down
                    && !event.repeat
                    && self.on_own_key(key, events)
                {
                    return;
                }
                let Some(text) = text_of(&event.logical_key, event.location, event.text.as_deref()) else { return };
                let event = match (is_down, event.repeat) {
                    (true, false) => SlintEvent::KeyPressed { text },
                    (true, true) => SlintEvent::KeyPressRepeated { text },
                    (false, _) => SlintEvent::KeyReleased { text },
                };
                self.stage.send(self.active, event);
            }
            WindowEvent::CursorMoved { position, .. } => self.on_mouse(position.x, position.y),
            WindowEvent::CursorLeft { .. } => self.on_mouse(-1e9, -1e9),
            WindowEvent::MouseInput { state, button, .. } => self.on_button(button, state),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.look(events);
        slint::platform::update_timers_and_animations();
        self.go_on();
        if self.stage.draw(self.play.view())
            && let Some((window, _)) = &self.window
        {
            window.request_redraw();
        }
        let mut wait = LOOK;
        if self.stage.is_moving() {
            wait = FRAME;
        }
        if let Some(timer) = duration_until_next_timer_update() {
            wait = wait.min(timer);
        }
        if let (Some((after, _)), Some(since)) = (self.play.next, self.since) {
            wait = wait.min(after.saturating_sub(since.elapsed()));
        }
        events.set_control_flow(ControlFlow::WaitUntil(Instant::now() + wait));
    }
}

/// What Slint calls a key.
fn text_of(key: &Pressed, location: KeyLocation, text: Option<&str>) -> Option<SharedString> {
    let is_right = location == KeyLocation::Right;
    let named = match key {
        Pressed::Named(NamedKey::Backspace) => Key::Backspace,
        Pressed::Named(NamedKey::Tab) => Key::Tab,
        Pressed::Named(NamedKey::Enter) => Key::Return,
        Pressed::Named(NamedKey::Escape) => Key::Escape,
        Pressed::Named(NamedKey::Delete) => Key::Delete,
        Pressed::Named(NamedKey::Home) => Key::Home,
        Pressed::Named(NamedKey::End) => Key::End,
        Pressed::Named(NamedKey::PageUp) => Key::PageUp,
        Pressed::Named(NamedKey::PageDown) => Key::PageDown,
        Pressed::Named(NamedKey::ArrowUp) => Key::UpArrow,
        Pressed::Named(NamedKey::ArrowDown) => Key::DownArrow,
        Pressed::Named(NamedKey::ArrowLeft) => Key::LeftArrow,
        Pressed::Named(NamedKey::ArrowRight) => Key::RightArrow,
        Pressed::Named(NamedKey::Shift) => {
            if is_right {
                Key::ShiftR
            } else {
                Key::Shift
            }
        }
        Pressed::Named(NamedKey::Control) => {
            if is_right {
                Key::ControlR
            } else {
                Key::Control
            }
        }
        Pressed::Named(NamedKey::Alt) => Key::Alt,
        Pressed::Named(NamedKey::AltGraph) => Key::AltGr,
        Pressed::Named(NamedKey::Space) => return Some(" ".into()),
        Pressed::Named(_) | Pressed::Dead(_) | Pressed::Unidentified(_) => return None,
        Pressed::Character(character) => return Some(text.unwrap_or(character).into()),
    };
    Some(named.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_one_comes_after_the_last() {
        assert_eq!([after(&SCALES, 1.0), after(&SCALES, 2.0), after(&SCALES, 1.75)], [1.25, 1.0, 1.0]);
    }

    #[test]
    fn keys_have_the_names_that_slint_gives_them() {
        let text = |key| text_of(&key, KeyLocation::Standard, Some("\u{1b}"));
        assert_eq!(text(Pressed::Named(NamedKey::Escape)), Some(Key::Escape.into()));
        assert_eq!(text_of(&Pressed::Character("e".into()), KeyLocation::Standard, Some("é")), Some("é".into()));
        assert_eq!(text(Pressed::Named(NamedKey::F20)), None);
    }
}
