//! The windows that themes are drawn in. No desktop knows of them: whoever
//! has asked for one takes the picture from it and sends it the keys.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent, set_platform, update_timers_and_animations};
use slint::{PhysicalSize, PlatformError};

use crate::Monitor;

/// Gives each theme the window that has been prepared for it.
#[derive(Clone)]
pub struct Windows {
    next: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    began: Instant,
    /// The time for animations, if it stands still.
    stopped_at: Rc<Cell<Option<Duration>>>,
}

impl Windows {
    /// To be called once, before the first theme is shown.
    pub fn install() -> Result<Self, PlatformError> {
        let windows = Self { next: Rc::default(), began: Instant::now(), stopped_at: Rc::default() };
        set_platform(Box::new(windows.clone())).map_err(|e| e.to_string())?;
        Ok(windows)
    }

    /// From now on it is so long after the beginning, until somebody says
    /// otherwise: an animation is where it is at that time, also on a slow
    /// computer.
    pub fn stop_time(&self, at: Duration) {
        self.stopped_at.set(Some(at));
        update_timers_and_animations();
    }

    /// The window for the theme that is created next. It has its size from
    /// the beginning, so nothing is laid out twice.
    pub(crate) fn prepare(&self, monitor: Monitor) -> Rc<MinimalSoftwareWindow> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: monitor.scale });
        window.set_size(PhysicalSize::new(monitor.width, monitor.height));
        self.next.replace(Some(window.clone()));
        window
    }
}

impl std::fmt::Debug for Windows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows")
    }
}

impl Platform for Windows {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        match self.next.borrow_mut().take() {
            Some(window) => Ok(window),
            None => Err("a theme wants a second window".into()),
        }
    }

    fn duration_since_start(&self) -> Duration {
        self.stopped_at.get().unwrap_or_else(|| self.began.elapsed())
    }
}
