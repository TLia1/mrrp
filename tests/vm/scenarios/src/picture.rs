//! What is on the screen, moment by moment (docs/development/testing.md,
//! "Seeing a gap").
//!
//! A gap of 10 ms is visible to the eye and invisible to a screenshot. A
//! thread therefore asks the kernel all the time which picture it shows, and
//! writes down every change.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use drm::control::{Device as _, crtc, framebuffer};
use mrrp_sys::vt::ActiveVt;

use crate::seat::{PATIENCE, run, wait_for};

const CARD: &str = "/dev/dri/card0";

/// Every framebuffer there is, and the program that has made it.
const FRAMEBUFFERS: &str = "/sys/kernel/debug/dri/0/framebuffer";

const LOOK_EVERY: Duration = Duration::from_micros(400);

/// A pause this long between two looks could hide a gap. One look may take
/// longer than that: the kernel answers when it is done with a change, and
/// meanwhile nobody else can make another.
const BLINK: Duration = Duration::from_millis(10);

/// What these programs draw is a picture. All else is the kernel's console.
const PAINTERS: [&str; 4] = [SPLASH, GREETER, DESKTOP, X_SERVER];
pub const SPLASH: &str = "plymouthd";
pub const GREETER: &str = "mrrp-greeter";
pub const DESKTOP: &str = "mango";
pub const X_SERVER: &str = "Xorg";

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

/// What there was to see, from `at` until the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    pub at: Instant,
    /// The VT in front.
    pub vt: u32,
    /// Who has drawn it. None: the screen is black, for there is nothing.
    pub painter: Option<String>,
}

impl Scene {
    fn is_gap(&self) -> bool {
        !self.painter.as_ref().is_some_and(|painter| PAINTERS.contains(&painter.as_str()))
    }

    pub fn is_by(&self, painter: &str) -> bool {
        self.painter.as_deref() == Some(painter)
    }
}

impl fmt::Display for Scene {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VT {}, {}", self.vt, self.painter.as_deref().unwrap_or("nothing"))
    }
}

#[derive(Debug, Default)]
struct Film {
    scenes: Vec<Scene>,
    /// When nobody has looked for longer than a [`BLINK`], and for how long.
    blinks: Vec<(Instant, Duration)>,
    failure: Option<String>,
}

/// Watches the screen for as long as it lives.
pub struct Monitor {
    film: Arc<Mutex<Film>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    /// Begins to look. Returns when there is a first scene.
    pub fn start() -> Result<Self> {
        let deadline = Instant::now() + PATIENCE;
        // During boot, the driver may still be loading.
        let card = loop {
            match open() {
                Ok(card) => break card,
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        };
        let (film, stop) = (Arc::new(Mutex::new(Film::default())), Arc::new(AtomicBool::new(false)));
        let (theirs, until) = (film.clone(), stop.clone());
        let active = ActiveVt::open()?;
        let thread = thread::spawn(move || {
            if let Err(e) = watch(&card, &active, &theirs, &until) {
                lock(&theirs).failure = Some(format!("{e:#}"));
            }
        });
        let monitor = Self { film, stop, thread: Some(thread) };
        while monitor.film()?.scenes.is_empty() {
            ensure!(Instant::now() < deadline, "there is nothing to look at");
            thread::sleep(LOOK_EVERY);
        }
        Ok(monitor)
    }

    /// Waits for the first picture by this program, and only then begins to
    /// look. The card may belong to nobody before, and a moment is enough to
    /// be in the way of whoever opens it.
    pub fn start_after(painter: &str) -> Result<Self> {
        let line = format!("allocated by = {painter}\n");
        wait_for(&format!("{painter} has made a picture"), || {
            Ok(fs::read_to_string(FRAMEBUFFERS).is_ok_and(|list| list.contains(&line)))
        })?;
        let monitor = Self::start()?;
        monitor.wait_for(painter)?;
        Ok(monitor)
    }

    fn film(&self) -> Result<MutexGuard<'_, Film>> {
        let film = lock(&self.film);
        if let Some(e) = &film.failure {
            bail!("watching the screen: {e}");
        }
        Ok(film)
    }

    /// What there is to see now.
    pub fn now(&self) -> Result<Scene> {
        self.film()?.scenes.last().cloned().context("there is nothing to look at")
    }

    /// What there was to see since then, with what was there already.
    pub fn since(&self, start: Instant) -> Result<Vec<Scene>> {
        let film = self.film()?;
        let first = film.scenes.iter().rposition(|scene| scene.at <= start).unwrap_or(0);
        Ok(film.scenes[first..].to_vec())
    }

    /// Waits until the picture is by this program.
    pub fn wait_for(&self, painter: &str) -> Result<Scene> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let scene = self.now()?;
            if scene.is_by(painter) {
                return Ok(scene);
            }
            ensure!(Instant::now() < deadline, "waited in vain for a picture by {painter}, there is {scene}");
            thread::sleep(LOOK_EVERY);
        }
    }

    /// Fails if there was a moment without a picture since then.
    pub fn expect_no_gap(&self, start: Instant) -> Result<()> {
        let scenes = self.since(start)?;
        ensure!(!scenes.iter().any(Scene::is_gap), "there was a gap:\n{}", describe(&scenes, start));
        let film = self.film()?;
        // One that was over before it began does not count.
        if let Some((_, length)) = film.blinks.iter().find(|(at, length)| *at + *length > start) {
            let (length, scenes) = (length.as_millis(), describe(&scenes, start));
            bail!("nobody has looked for {length} ms, so there may have been a gap:\n{scenes}");
        }
        Ok(())
    }

    /// For how long there was no picture since then.
    pub fn gaps(&self, start: Instant) -> Result<Duration> {
        let scenes = self.since(start)?;
        let ends = scenes.iter().skip(1).map(|scene| scene.at).chain([Instant::now()]);
        let gaps = scenes.iter().zip(ends).filter(|(scene, _)| scene.is_gap());
        Ok(gaps.map(|(scene, end)| end.saturating_duration_since(scene.at.max(start))).sum())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A line for each scene, with the milliseconds since `start`.
pub fn describe(scenes: &[Scene], start: Instant) -> String {
    let line = |scene: &Scene| match scene.at.checked_duration_since(start) {
        Some(after) => format!("  {:>8.1} ms  {scene}", after.as_secs_f64() * 1000.0),
        None => format!("    before     {scene}"),
    };
    scenes.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn lock(film: &Mutex<Film>) -> MutexGuard<'_, Film> {
    film.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open() -> Result<Card> {
    let card = Card(OpenOptions::new().read(true).write(true).open(CARD).context(CARD)?);
    // Whoever opens it first becomes its master, and nobody else could draw.
    if let Err(e) = drm::Device::release_master_lock(&card)
        && e.raw_os_error() != Some(libc::EINVAL)
    {
        return Err(e).context("giving the card up");
    }
    ensure!(!card.resource_handles()?.crtcs().is_empty(), "{CARD} drives no monitor");
    Ok(card)
}

fn watch(card: &Card, active: &ActiveVt, film: &Mutex<Film>, stop: &AtomicBool) -> Result<()> {
    // Before everybody else, so that this never waits for a processor.
    let thread = fs::read_link("/proc/thread-self")?;
    let thread = thread.file_name().and_then(|name| name.to_str()).context("this thread has no number")?;
    run("chrt", &["--fifo", "--pid", "50", thread])?;
    let crtcs = card.resource_handles()?.crtcs().to_vec();
    let mut before: Option<(u32, Option<framebuffer::Handle>)> = None;
    let mut looked = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let pause = now.duration_since(looked);
        let seen = (active.get()?, shown(card, &crtcs)?);
        looked = Instant::now();
        if pause > BLINK {
            lock(film).blinks.push((now - pause, pause));
        }
        if before != Some(seen) {
            let (vt, framebuffer) = seen;
            let painter = framebuffer.map(|framebuffer| painter(framebuffer.into())).transpose()?;
            before = Some(seen);
            let mut film = lock(film);
            // A program draws into several framebuffers in turn.
            if film.scenes.last().is_none_or(|last| last.vt != vt || last.painter != painter) {
                film.scenes.push(Scene { at: now, vt, painter });
            }
        }
        thread::sleep(LOOK_EVERY);
    }
    Ok(())
}

/// What the first display in use shows. The VM has one.
fn shown(card: &Card, crtcs: &[crtc::Handle]) -> io::Result<Option<framebuffer::Handle>> {
    for crtc in crtcs {
        if let Some(framebuffer) = card.get_crtc(*crtc)?.framebuffer() {
            return Ok(Some(framebuffer));
        }
    }
    Ok(None)
}

/// Who has made a framebuffer. One that is gone again was nobody's.
fn painter(framebuffer: u32) -> Result<String> {
    let list = fs::read_to_string(FRAMEBUFFERS).context(FRAMEBUFFERS)?;
    Ok(find_painter(&list, framebuffer).unwrap_or("somebody who is gone").to_owned())
}

/// Finds it in the kernel's list: `framebuffer[40]:`, and below it, indented,
/// `allocated by = mango`.
fn find_painter(list: &str, framebuffer: u32) -> Option<&str> {
    let (_, entry) = list.split_once(&format!("framebuffer[{framebuffer}]:"))?;
    let entry = entry.split("framebuffer[").next()?;
    entry.lines().find_map(|line| line.trim().strip_prefix("allocated by = "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "framebuffer[41]:\n\tallocated by = mrrp-greeter\n\trefcount=2\n\tformat=XR24\n\
                        framebuffer[4]:\n\trefcount=1\n\
                        framebuffer[38]:\n\tallocated by = kworker/0:2\n\trefcount=1\n";

    #[test]
    fn the_kernel_says_who_has_drawn_it() {
        assert_eq!(find_painter(LIST, 41), Some("mrrp-greeter"));
        assert_eq!(find_painter(LIST, 38), Some("kworker/0:2"));
        assert_eq!(find_painter(LIST, 4), None, "that is the next one's");
        assert_eq!(find_painter(LIST, 1), None);
    }

    #[test]
    fn a_console_and_a_dark_screen_are_gaps() {
        let scene = |painter: Option<&str>| Scene { at: Instant::now(), vt: 1, painter: painter.map(str::to_owned) };
        assert!(scene(None).is_gap() && scene(Some("kworker/0:2")).is_gap());
        assert!(!scene(Some(DESKTOP)).is_gap());
    }
}
