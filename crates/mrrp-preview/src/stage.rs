//! The monitors that exist only here, each with the theme on it: drawn as
//! the login screen draws them, by the same code.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use mrrp_core::config::{Options, Problem, Severity, summary};
use mrrp_core::session::Locale;
use mrrp_theme::{Images, Monitor, Outside, Request, Screen, Source, Theme, View, Windows};
use slint::platform::WindowEvent;
use slint::platform::software_renderer::PremultipliedRgbaColor;
use slint::{Image, PlatformError};

/// Between two monitors, in pixels.
const GAP: u32 = 24;

/// A place where a theme is shown.
pub struct Stage {
    windows: Windows,
    /// The folder, or None for the theme that is built in.
    folder: Option<PathBuf>,
    language: Locale,
    options: Options,
    monitor: Monitor,
    count: usize,
    screens: Vec<(Screen, Vec<PremultipliedRgbaColor>)>,
    asked: Rc<RefCell<Vec<Request>>>,
    /// What is wrong with the theme, for the notice on it.
    pub notice: Option<String>,
    /// The boot splash's last picture, as `Mrrp.splash` on every monitor.
    pub splash: Option<Image>,
}

impl Stage {
    pub fn new(
        windows: Windows,
        source: &Source,
        language: Locale,
        options: Options,
        monitor: Monitor,
        count: usize,
    ) -> Self {
        Self {
            windows,
            language,
            folder: source.folder().map(Path::to_owned),
            options,
            monitor,
            count,
            screens: Vec::new(),
            asked: Rc::default(),
            notice: None,
            splash: None,
        }
    }

    /// Loads the theme and shows it, or the default one with a notice, as
    /// the login screen would. Returns what is wrong with it.
    pub fn load(&mut self) -> Result<Vec<Problem>, PlatformError> {
        let source = self.folder.as_deref().map_or_else(Source::built_in, Source::at).speaking(&self.language);
        let images = Images::new(Outside::open(&self.options), None);
        let (theme, broken) = match Theme::load(source, &self.options, images) {
            Ok(theme) => (theme, Vec::new()),
            Err(problems) => {
                let theme = Theme::built_in().map_err(|p| summary(&p).unwrap_or_default())?;
                (theme, problems)
            }
        };
        let asked = self.asked.clone();
        let asks: Rc<dyn Fn(Request)> = Rc::new(move |request| asked.borrow_mut().push(request));
        self.screens.clear();
        for index in 0..self.count {
            let screen = theme.show(&self.windows, self.monitor, index == 0, &asks)?;
            if let Some(splash) = &self.splash {
                screen.set_splash(splash);
            }
            let pixels = vec![PremultipliedRgbaColor::default(); (self.monitor.width * self.monitor.height) as usize];
            self.screens.push((screen, pixels));
        }
        let problems = if broken.is_empty() { theme.problems() } else { broken };
        let errors: Vec<Problem> = problems.iter().filter(|p| p.severity == Severity::Error).cloned().collect();
        self.notice = summary(&errors);
        Ok(problems)
    }

    pub fn monitor(&self) -> Monitor {
        self.monitor
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Becomes other monitors. [`Self::load`] has to follow.
    pub fn change(&mut self, monitor: Monitor, count: usize) {
        (self.monitor, self.count) = (monitor, count);
    }

    /// Shows what is new, on every monitor. Returns whether anything is.
    pub fn draw(&mut self, view: &View) -> bool {
        let mut has_changed = false;
        for (screen, pixels) in &mut self.screens {
            screen.update(view);
            has_changed |= screen.window().draw_if_needed(|renderer| {
                renderer.render(pixels, self.monitor.width as usize);
            });
        }
        has_changed
    }

    pub fn is_moving(&self) -> bool {
        self.screens.iter().any(|(screen, _)| screen.window().has_active_animations())
    }

    /// What has been chosen on one of them, if it is not what they all show.
    pub fn choices(&self, view: &View) -> Option<mrrp_theme::Choices> {
        self.screens.iter().map(|(screen, _)| screen.choices()).find(|choices| *choices != view.choices)
    }

    pub fn asked(&self) -> Vec<Request> {
        self.asked.take()
    }

    /// All monitors together, side by side.
    pub fn size(&self) -> (u32, u32) {
        let count = self.count as u32;
        (self.monitor.width * count + GAP * (count - 1), self.monitor.height)
    }

    /// One pixel of all that, or nothing between two monitors.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        let step = self.monitor.width + GAP;
        let (_, pixels) = self.screens.get((x / step) as usize)?;
        let x = x % step;
        if x >= self.monitor.width || y >= self.monitor.height {
            return None;
        }
        pixels.get((y * self.monitor.width + x) as usize).map(|pixel| [pixel.red, pixel.green, pixel.blue])
    }

    /// The monitor that has this point, and where it is there in the theme's
    /// own units.
    pub fn at(&self, x: f64, y: f64) -> Option<(usize, slint::LogicalPosition)> {
        let step = f64::from(self.monitor.width + GAP);
        let index = (x / step).floor();
        let inside = |at: f64, length: u32| (0.0..f64::from(length)).contains(&at);
        let left = x - index * step;
        let is_there = index >= 0.0 && (index as usize) < self.count;
        if !is_there || !inside(left, self.monitor.width) || !inside(y, self.monitor.height) {
            return None;
        }
        let scale = f64::from(self.monitor.scale);
        Some((index as usize, slint::LogicalPosition::new((left / scale) as f32, (y / scale) as f32)))
    }

    pub fn send(&self, index: usize, event: WindowEvent) {
        if let Some((screen, _)) = self.screens.get(index) {
            screen.window().dispatch_event(event);
        }
    }

    /// Writes what there is to see to a PNG file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let (width, height) = self.size();
        let picture = image::RgbImage::from_fn(width, height, |x, y| image::Rgb(self.pixel(x, y).unwrap_or_default()));
        let save = || {
            // Golden images stay in the repository for good.
            let file = BufWriter::new(fs::File::create(path)?);
            let encoder = PngEncoder::new_with_quality(file, CompressionType::Best, FilterType::Adaptive);
            picture.write_with_encoder(encoder)
        };
        save().map_err(|e| format!("{}: {e}", path.display()))
    }

    /// When the files of the theme were last changed, and which there are.
    pub fn stamps(&self, others: &[&Path]) -> BTreeMap<PathBuf, SystemTime> {
        let mut stamps = BTreeMap::new();
        let mut paths: Vec<PathBuf> = self.folder.iter().cloned().collect();
        paths.extend(others.iter().map(|path| (*path).to_owned()));
        while let Some(path) = paths.pop() {
            let Ok(data) = fs::symlink_metadata(&path) else { continue };
            if data.is_dir() {
                paths.extend(fs::read_dir(&path).into_iter().flatten().flatten().map(|entry| entry.path()));
            }
            // A link counts as what it leads to.
            let data = fs::metadata(&path).unwrap_or(data);
            if let Ok(time) = data.modified()
                && !data.is_dir()
            {
                stamps.insert(path, time);
            }
        }
        stamps
    }
}

impl std::fmt::Debug for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stage").field("folder", &self.folder).field("monitor", &self.monitor).finish_non_exhaustive()
    }
}
