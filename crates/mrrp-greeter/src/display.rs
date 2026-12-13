//! A monitor with the theme on it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mrrp_theme::{Request, Screen, Theme};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{LogicalPosition, PhysicalSize, PlatformError};

use crate::output::{Output, Refusal};
use crate::pixels::{Picture, Rect};

/// A frame that takes longer than this to get to the screen never will.
const FLIP_LIMIT: Duration = Duration::from_secs(1);

/// Gives each theme the window that has been prepared for it.
#[derive(Clone, Default)]
pub struct Windows {
    next: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
}

impl Platform for Windows {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        match self.next.borrow_mut().take() {
            Some(window) => Ok(window),
            None => Err("a theme wants a second window".into()),
        }
    }
}

pub struct Display {
    /// Such as `eDP-1`.
    pub name: String,
    pub built_in: bool,
    pub output: Output,
    pub screen: Screen,
    window: Rc<MinimalSoftwareWindow>,
    picture: Picture,
    /// The image of the pointer has been loaded for it.
    pub has_cursor: bool,
    /// Where its left edge is for the pointer: the monitors are side by side.
    pub left: f64,
    /// How often in a row it could not show anything.
    failures: u32,
    /// No frame before that.
    retry_at: Option<Instant>,
    /// It has shown something since it was plugged in.
    has_shown: bool,
}

/// What became of the attempt to draw.
#[derive(Debug)]
pub enum Outcome {
    /// There is nothing new, or the last frame is still on its way.
    Nothing,
    Shown,
    /// The screen belongs to someone else.
    Paused,
    Failed(std::io::Error),
}

impl Display {
    pub fn new(
        name: &str,
        built_in: bool,
        output: Output,
        scale: f32,
        (theme, windows): (&Theme, &Windows),
        asks: &Rc<dyn Fn(Request)>,
    ) -> Result<Self, PlatformError> {
        let (width, height) = output.size();
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(PhysicalSize::new(width, height));
        windows.next.replace(Some(window.clone()));
        let screen = theme.show(false, asks)?;
        window.dispatch_event(WindowEvent::WindowActiveChanged(true));
        Ok(Self {
            name: name.to_owned(),
            built_in,
            output,
            screen,
            window,
            picture: Picture::new(width as usize, height as usize),
            has_cursor: false,
            left: 0.0,
            failures: 0,
            retry_at: None,
            has_shown: false,
        })
    }

    pub fn send(&self, event: WindowEvent) {
        self.window.dispatch_event(event);
    }

    /// Shows what has changed.
    pub fn draw(&mut self, now: Instant) -> Outcome {
        if self.output.flipping_since().is_some() || self.retry_at.is_some_and(|time| now < time) {
            return Outcome::Nothing;
        }
        let mut changed: Vec<Rect> = Vec::new();
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(&mut self.picture.pixels, self.picture.width);
            changed.extend(region.iter().map(|(position, size)| Rect {
                x: position.x.max(0) as usize,
                y: position.y.max(0) as usize,
                width: size.width as usize,
                height: size.height as usize,
            }));
        });
        if changed.is_empty() && self.output.is_lit() {
            return Outcome::Nothing;
        }
        match self.output.show(&self.picture, &changed, now) {
            Ok(()) => {
                self.failures = 0;
                self.retry_at = None;
                self.has_shown = true;
                Outcome::Shown
            }
            Err(Refusal::Paused) => Outcome::Paused,
            Err(Refusal::Failed(e)) => {
                self.failures += 1;
                // Longer each time: the monitor may be good for nothing.
                self.retry_at = Some(now + Duration::from_secs(1 << self.failures.min(8)));
                Outcome::Failed(e)
            }
        }
    }

    /// Begins anew, after somebody else has used the screen.
    pub fn forget(&mut self) {
        self.output.forget();
        self.failures = 0;
        self.retry_at = None;
    }

    pub fn scale(&self) -> f32 {
        self.window.scale_factor()
    }

    /// Whether it shows something, or never will.
    pub fn is_settled(&self) -> bool {
        self.has_shown || self.failures > 0
    }

    pub fn has_shown(&self) -> bool {
        self.has_shown
    }

    /// Whether all of the last frame is visible, and none follows by itself.
    pub fn is_still(&self) -> bool {
        self.output.flipping_since().is_none() && !self.is_moving()
    }

    pub fn is_moving(&self) -> bool {
        self.window.has_active_animations()
    }

    /// When to look at it again without any news from it.
    pub fn deadline(&self) -> Option<Instant> {
        self.output.flipping_since().map(|since| since + FLIP_LIMIT).or(self.retry_at)
    }

    /// The card has lost a frame, for example over a reset.
    pub fn is_stuck(&self, now: Instant) -> bool {
        self.output.flipping_since().is_some_and(|since| now >= since + FLIP_LIMIT)
    }

    /// The place of a pixel in the theme's own units.
    fn logical(&self, (x, y): (f64, f64)) -> LogicalPosition {
        let scale = f64::from(self.scale());
        LogicalPosition::new((x / scale) as f32, (y / scale) as f32)
    }

    /// The pointer is on this pixel.
    pub fn point(&self, at: (f64, f64)) {
        self.send(WindowEvent::PointerMoved { position: self.logical(at) });
    }

    pub fn press(&self, at: (f64, f64), button: PointerEventButton, down: bool) {
        let position = self.logical(at);
        self.send(if down {
            WindowEvent::PointerPressed { position, button }
        } else {
            WindowEvent::PointerReleased { position, button }
        });
    }

    pub fn scroll(&self, at: (f64, f64), (delta_x, delta_y): (f32, f32)) {
        self.send(WindowEvent::PointerScrolled { position: self.logical(at), delta_x, delta_y });
    }
}
