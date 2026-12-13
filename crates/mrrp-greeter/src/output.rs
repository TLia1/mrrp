//! Pictures on monitors, through the kernel's mode setting (docs/DESIGN.md,
//! "Rendering stack").
//!
//! A [`Card`] is a graphics card, an [`Output`] one of its monitors with two
//! buffers: one is on the screen, the next frame goes into the other.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use drm::buffer::{Buffer as _, DrmFourcc};
use drm::control::dumbbuffer::{DumbBuffer, DumbMapping};
use drm::control::{
    Device as ControlDevice, Event, Mode, ModeFlags, ModeTypeFlags, PageFlipFlags, ResourceHandles, connector, crtc,
    framebuffer, property,
};
use mrrp_core::config;
use mrrp_sys::log;
use rustix::io::Errno;

use crate::cursor;
use crate::pixels::{BYTES, Picture, Rect};
use crate::seat::{Device, Seat};

/// What `XRGB8888` looks like to `DRM_IOCTL_MODE_ADDFB`.
const DEPTH: u32 = 24;
const BITS: u32 = BYTES as u32 * 8;

/// The value of the property `DPMS` that switches a monitor off.
const DPMS_OFF: u64 = 3;

/// The size of the cursor's plane where the driver names none.
const CURSOR_PLANE: u32 = 64;

/// A graphics card that can drive monitors.
#[derive(Debug)]
pub struct Card {
    device: Device,
    node: PathBuf,
    /// What drives its monitors. These never change.
    crtcs: Vec<crtc::Handle>,
    /// The largest cursor, and also the only size that all drivers take.
    cursor_plane: (u32, u32),
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.device.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

impl Card {
    /// Fails for a card that only computes.
    pub fn open(seat: &Seat, node: &Path) -> io::Result<Self> {
        let device = seat.open_device(node)?;
        let mut card = Self { device, node: node.to_owned(), crtcs: Vec::new(), cursor_plane: (0, 0) };
        card.crtcs = card.resource_handles()?.crtcs().to_vec();
        if card.crtcs.is_empty() {
            return Err(io::Error::other("it drives no monitors"));
        }
        let size =
            |what| drm::Device::get_driver_capability(&card, what).ok().and_then(|size| u32::try_from(size).ok());
        let side = |what| size(what).filter(|size| *size > 0).unwrap_or(CURSOR_PLANE);
        let plane = (side(drm::DriverCapability::CursorWidth), side(drm::DriverCapability::CursorHeight));
        card.cursor_plane = plane;
        Ok(card)
    }

    pub fn node(&self) -> &Path {
        &self.node
    }

    pub fn driver(&self) -> String {
        drm::Device::get_driver(self).map_or_else(|_| "?".to_owned(), |d| d.name().to_string_lossy().into_owned())
    }

    /// The monitors that are plugged in. The kernel remembers what it has
    /// seen; to `probe` asks the monitors themselves, which takes a while.
    pub fn monitors(&self, probe: bool) -> io::Result<Vec<Monitor>> {
        let resources = self.resource_handles()?;
        let mut monitors = Vec::new();
        for &handle in resources.connectors() {
            let mut info = self.get_connector(handle, probe)?;
            let unsure = match info.state() {
                connector::State::Connected => info.modes().is_empty(),
                connector::State::Disconnected => false,
                connector::State::Unknown => true,
            };
            if unsure && !probe {
                info = self.get_connector(handle, true)?;
            }
            if info.state() == connector::State::Connected && !info.modes().is_empty() {
                monitors.push(self.describe(&resources, &info));
            }
        }
        Ok(monitors)
    }

    fn describe(&self, resources: &ResourceHandles, info: &connector::Info) -> Monitor {
        let crtcs = resources.crtcs();
        let position = |crtc: crtc::Handle| crtcs.iter().position(|other| *other == crtc);
        let encoder = |handle| self.get_encoder(handle).ok();
        let possible = |encoder: drm::control::encoder::Info| resources.filter_crtcs(encoder.possible_crtcs());
        Monitor {
            name: info.to_string(),
            connector: info.handle(),
            built_in: matches!(
                info.interface(),
                connector::Interface::EmbeddedDisplayPort | connector::Interface::LVDS | connector::Interface::DSI
            ),
            modes: info.modes().to_vec(),
            millimetres: info.size(),
            crtcs: info.encoders().iter().filter_map(|handle| encoder(*handle)).flat_map(possible).collect(),
            lit_by: info.current_encoder().and_then(encoder).and_then(|encoder| encoder.crtc()).filter(|crtc| {
                // Some drivers report one that is off.
                position(*crtc).is_some()
            }),
        }
    }

    /// What is on its monitors, whoever has drawn it. To ask takes no
    /// rights, so this works while the screen is someone else's.
    pub fn shown(&self) -> impl Iterator<Item = framebuffer::Handle> {
        self.crtcs.iter().filter_map(|crtc| self.get_crtc(*crtc).ok()?.framebuffer())
    }

    /// The displays that show their new frame since the last call.
    pub fn flipped(&self) -> io::Result<Vec<crtc::Handle>> {
        let shown = |event| if let Event::PageFlip(flip) = event { Some(flip.crtc) } else { None };
        match self.receive_events() {
            Ok(events) => Ok(events.filter_map(shown).collect()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

/// A monitor that is plugged in.
#[derive(Debug, Clone)]
pub struct Monitor {
    /// Such as `HDMI-A-1`. Another card may have one of the same name.
    pub name: String,
    pub connector: connector::Handle,
    /// A laptop's own.
    pub built_in: bool,
    pub modes: Vec<Mode>,
    millimetres: Option<(u32, u32)>,
    /// What can drive it.
    crtcs: Vec<crtc::Handle>,
    /// What drives it now. To keep that avoids a flicker.
    lit_by: Option<crtc::Handle>,
}

/// The shape of a mode, for choosing one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    size: (u32, u32),
    refresh: f32,
    preferred: bool,
    interlaced: bool,
}

impl Shape {
    fn of(mode: &Mode) -> Self {
        let (width, height) = mode.size();
        let (_, _, across) = mode.hsync();
        let (_, _, down) = mode.vsync();
        let pixels = f32::from(across) * f32::from(down);
        Self {
            size: (width.into(), height.into()),
            // In the mode itself it is rounded to whole Hz.
            refresh: if pixels > 0.0 { mode.clock() as f32 * 1000.0 / pixels } else { mode.vrefresh() as f32 },
            preferred: mode.mode_type().contains(ModeTypeFlags::PREFERRED),
            interlaced: mode.flags().contains(ModeFlags::INTERLACE),
        }
    }
}

/// The index of the mode that fits `wanted`. `60` also means 59.94 Hz.
fn fitting(modes: &[Shape], wanted: config::Mode) -> Option<usize> {
    let fits = |mode: &Shape| {
        mode.size == (wanted.width, wanted.height)
            && wanted.refresh.is_none_or(|refresh| (mode.refresh - refresh).abs() < 0.6)
    };
    // Full pictures first, then the closest, or the fastest.
    let rank = |mode: &Shape| (!mode.interlaced, wanted.refresh.map_or(mode.refresh, |r| -(mode.refresh - r).abs()));
    let candidates = modes.iter().enumerate().filter(|(_, mode)| fits(mode));
    let best = candidates.max_by(|(_, a), (_, b)| rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal));
    best.map(|(index, _)| index)
}

/// The index of the mode that the monitor likes best.
fn preferred(modes: &[Shape]) -> usize {
    modes.iter().position(|mode| mode.preferred).unwrap_or(0)
}

impl Monitor {
    /// The modes to try, the best first.
    fn choose_modes(&self, wanted: Option<config::Mode>) -> Vec<Mode> {
        let shapes: Vec<Shape> = self.modes.iter().map(Shape::of).collect();
        let fitting = wanted.and_then(|wanted| {
            let found = fitting(&shapes, wanted);
            if found.is_none() {
                let config::Mode { width, height, refresh } = wanted;
                let refresh = refresh.map(|refresh| format!("@{refresh}")).unwrap_or_default();
                log!("{} has no mode {width}x{height}{refresh}, so it gets the one it prefers", self.name);
            }
            found
        });
        let preferred = preferred(&shapes);
        fitting.into_iter().chain(Some(preferred)).map(|index| self.modes[index]).collect()
    }

    /// How large to draw on it: by how close its pixels are.
    fn scale(&self, width: u32) -> f32 {
        let Some((across, down)) = self.millimetres else { return 1.0 };
        // Projectors, and monitors that give their aspect ratio instead.
        if across < 100 || down < 50 || (across, down) == (160, 90) || (across, down) == (160, 100) {
            return 1.0;
        }
        match width as f32 / (across as f32 / 25.4) {
            190.0.. => 2.0,
            160.0.. => 1.5,
            _ => 1.0,
        }
    }
}

/// Gives every monitor something that drives it, if that is possible: the
/// one that does so already, or else any. `wishes` has what can drive it.
fn share<T: Copy + PartialEq>(wishes: &[(Option<T>, Vec<T>)]) -> Vec<Option<T>> {
    let mut given = vec![None; wishes.len()];
    for (index, (now, possible)) in wishes.iter().enumerate() {
        if let Some(now) = now.filter(|now| possible.contains(now) && !given.contains(&Some(*now))) {
            given[index] = Some(now);
        }
    }
    for index in 0..wishes.len() {
        if given[index].is_none() {
            give(index, wishes, &mut given, &mut Vec::new());
        }
    }
    given
}

/// Finds one for `index`. The others move over if they can.
fn give<T: Copy + PartialEq>(
    index: usize,
    wishes: &[(Option<T>, Vec<T>)],
    given: &mut [Option<T>],
    tried: &mut Vec<T>,
) -> bool {
    let possible = &wishes[index].1;
    if let Some(free) = possible.iter().find(|one| !given.contains(&Some(**one))) {
        given[index] = Some(*free);
        return true;
    }
    for &one in possible {
        if tried.contains(&one) {
            continue;
        }
        tried.push(one);
        let holder = given.iter().position(|other| *other == Some(one));
        if holder.is_some_and(|holder| give(holder, wishes, given, tried)) {
            given[index] = Some(one);
            return true;
        }
    }
    false
}

/// What drives each of a card's monitors. `kept` is what this greeter uses
/// already.
pub fn assign(monitors: &[Monitor], kept: impl Fn(&Monitor) -> Option<crtc::Handle>) -> Vec<Option<crtc::Handle>> {
    let wish = |monitor: &Monitor| (kept(monitor).or(monitor.lit_by), monitor.crtcs.clone());
    share(&monitors.iter().map(wish).collect::<Vec<_>>())
}

/// Memory that a monitor can show.
struct Buffer {
    buffer: DumbBuffer,
    framebuffer: framebuffer::Handle,
    memory: DumbMapping<'static>,
}

impl Buffer {
    fn new(card: &Card, size: (u32, u32)) -> io::Result<Self> {
        let buffer = card.create_dumb_buffer(size, DrmFourcc::Xrgb8888, BITS)?;
        let give_back = |e| {
            let _ = card.destroy_dumb_buffer(buffer);
            e
        };
        let framebuffer = card.add_framebuffer(&buffer, DEPTH, BITS).map_err(give_back)?;
        let memory = map(card, buffer).map_err(|e| {
            let _ = card.destroy_framebuffer(framebuffer);
            give_back(e)
        })?;
        Ok(Self { buffer, framebuffer, memory })
    }

    fn free(&self, card: &Card) {
        let _ = card.destroy_framebuffer(self.framebuffer);
        let _ = card.destroy_dumb_buffer(self.buffer);
    }
}

/// Maps it for as long as the buffer lives: to do so for every frame costs
/// more than to draw a small one.
fn map(card: &Card, buffer: DumbBuffer) -> io::Result<DumbMapping<'static>> {
    // The mapping borrows the description of the buffer, which is all that
    // is leaked here: 40 bytes for each buffer of each monitor.
    card.map_dumb_buffer(Box::leak(Box::new(buffer)))
}

/// Why a frame is not on the screen.
#[derive(Debug)]
pub enum Refusal {
    /// The screen belongs to someone else now. libseat says so soon.
    Paused,
    Failed(io::Error),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        match Errno::from_io_error(&error) {
            Some(Errno::ACCESS | Errno::PERM) => Self::Paused,
            _ => Self::Failed(error),
        }
    }
}

/// A monitor and all that it takes to show something on it.
pub struct Output {
    card: Rc<Card>,
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    scale: f32,
    buffers: [Buffer; 2],
    /// Which of them gets the next frame.
    back: usize,
    /// What the last frame changed, and the back buffer does not have yet.
    missing: Vec<Rect>,
    /// Whether the mode is set. Not after somebody else had the screen.
    lit: bool,
    /// Since when a frame is on its way to the screen.
    flipping: Option<Instant>,
    dpms: Option<property::Handle>,
    cursor: Option<Cursor>,
}

struct Cursor {
    buffer: DumbBuffer,
    /// The pixel that points at something.
    hot: (i32, i32),
    /// Where it was last told to be, if it is visible.
    at: Option<(i32, i32)>,
}

impl Output {
    /// Sets everything up, but shows nothing yet.
    pub fn new(
        card: &Rc<Card>,
        monitor: &Monitor,
        crtc: crtc::Handle,
        wanted: Option<config::Mode>,
    ) -> io::Result<Self> {
        let mut outcome = Err(io::Error::other("it has no modes"));
        for mode in monitor.choose_modes(wanted) {
            outcome = Self::with_mode(card, monitor, crtc, mode);
            if outcome.is_ok() {
                break;
            }
        }
        outcome
    }

    fn with_mode(card: &Rc<Card>, monitor: &Monitor, crtc: crtc::Handle, mode: Mode) -> io::Result<Self> {
        let (width, height) = mode.size();
        let size = (width.into(), height.into());
        let first = Buffer::new(card, size)?;
        let second = Buffer::new(card, size).inspect_err(|_| first.free(card))?;
        Ok(Self {
            card: card.clone(),
            connector: monitor.connector,
            crtc,
            mode,
            scale: monitor.scale(width.into()),
            buffers: [first, second],
            back: 0,
            missing: Vec::new(),
            lit: false,
            flipping: None,
            dpms: dpms(card, monitor.connector),
            cursor: None,
        })
    }

    pub fn card(&self) -> &Rc<Card> {
        &self.card
    }

    pub fn crtc(&self) -> crtc::Handle {
        self.crtc
    }

    pub fn connector(&self) -> connector::Handle {
        self.connector
    }

    /// Whether the monitor is still the one this was made for.
    pub fn fits(&self, monitor: &Monitor, crtc: crtc::Handle) -> bool {
        self.connector == monitor.connector && self.crtc == crtc && monitor.modes.contains(&self.mode)
    }

    /// Whether the picture in this memory is one of its own.
    pub fn has_drawn(&self, framebuffer: framebuffer::Handle) -> bool {
        self.buffers.iter().any(|buffer| buffer.framebuffer == framebuffer)
    }

    pub fn size(&self) -> (u32, u32) {
        let (width, height) = self.mode.size();
        (width.into(), height.into())
    }

    pub fn refresh(&self) -> f32 {
        Shape::of(&self.mode).refresh
    }

    /// The scale that suits the monitor, if nothing else is asked for.
    pub fn natural_scale(&self) -> f32 {
        self.scale
    }

    /// Whether the last frame is still on its way. The next one waits.
    pub fn flipping_since(&self) -> Option<Instant> {
        self.flipping
    }

    pub fn flipped(&mut self) {
        self.flipping = None;
    }

    pub fn is_lit(&self) -> bool {
        self.lit
    }

    /// Somebody else has used the screen: the next frame sets the mode again.
    pub fn forget(&mut self) {
        self.lit = false;
        self.flipping = None;
    }

    /// Shows what has `changed` in the picture, or all of it.
    pub fn show(&mut self, picture: &Picture, changed: &[Rect], now: Instant) -> Result<(), Refusal> {
        if !self.lit {
            return self.light(picture);
        }
        let back = &mut self.buffers[self.back];
        let pitch = back.buffer.pitch() as usize;
        for rect in self.missing.iter().chain(changed) {
            picture.copy(*rect, &mut back.memory, pitch);
        }
        let flip = self.card.page_flip(self.crtc, back.framebuffer, PageFlipFlags::EVENT, None);
        if let Err(e) = flip {
            // Whatever is the matter, the next try starts from the beginning.
            self.lit = false;
            return Err(e.into());
        }
        self.flipping = Some(now);
        self.back = 1 - self.back;
        self.missing = changed.to_vec();
        Ok(())
    }

    /// Sets the mode, with the whole picture. Returns when it is visible.
    fn light(&mut self, picture: &Picture) -> Result<(), Refusal> {
        let back = &mut self.buffers[self.back];
        let pitch = back.buffer.pitch() as usize;
        picture.copy(picture.whole(), &mut back.memory, pitch);
        self.card.set_crtc(self.crtc, Some(back.framebuffer), (0, 0), &[self.connector], Some(self.mode))?;
        self.back = 1 - self.back;
        self.missing = vec![picture.whole()];
        self.flipping = None;
        self.lit = true;
        self.restore_cursor();
        Ok(())
    }

    /// Switches the monitor off. The next frame switches it on.
    pub fn darken(&mut self) -> io::Result<()> {
        self.forget();
        match self.dpms {
            Some(dpms) => self.card.set_property(self.connector, dpms, DPMS_OFF),
            None => Err(io::Error::other("it cannot be switched off")),
        }
    }

    /// Gives the monitor a pointer. It is not visible yet.
    pub fn set_cursor(&mut self, image: &cursor::Image) -> io::Result<()> {
        self.free_cursor();
        let (width, height) = self.card.cursor_plane;
        let mut buffer = self.card.create_dumb_buffer((width, height), DrmFourcc::Argb8888, BITS)?;
        let pitch = buffer.pitch() as usize;
        let drawn = self.card.map_dumb_buffer(&mut buffer).map(|mut memory| {
            memory.fill(0);
            image.draw(&mut memory, pitch, (width as usize, height as usize));
        });
        if let Err(e) = drawn {
            let _ = self.card.destroy_dumb_buffer(buffer);
            return Err(e);
        }
        self.cursor = Some(Cursor { buffer, hot: image.hot, at: None });
        Ok(())
    }

    /// The largest cursor that the monitor can show.
    pub fn cursor_limit(&self) -> u32 {
        self.card.cursor_plane.0.min(self.card.cursor_plane.1)
    }

    /// Moves the pointer to a pixel, or hides it.
    pub fn point(&mut self, at: Option<(i32, i32)>) {
        let Some(cursor) = &mut self.cursor else { return };
        if cursor.at == at || !self.lit {
            cursor.at = at;
            return;
        }
        let was_visible = cursor.at.is_some();
        cursor.at = at;
        let outcome = match at {
            Some(at) if was_visible => place(&self.card, self.crtc, cursor, at),
            Some(at) => reveal(&self.card, self.crtc, cursor, at),
            None => hide(&self.card, self.crtc),
        };
        self.check_cursor(outcome);
    }

    /// After a new mode, what the last one to use the screen had there may
    /// still be visible.
    fn restore_cursor(&mut self) {
        let outcome = match &self.cursor {
            Some(cursor @ Cursor { at: Some(at), .. }) => reveal(&self.card, self.crtc, cursor, *at),
            _ => hide(&self.card, self.crtc),
        };
        self.check_cursor(outcome);
    }

    fn check_cursor(&mut self, outcome: io::Result<()>) {
        match outcome.map_err(Refusal::from) {
            Ok(()) | Err(Refusal::Paused) => {}
            Err(Refusal::Failed(e)) => {
                if self.cursor.is_some() {
                    log!("no pointer on {}: {e}", self.card.node.display());
                }
                self.free_cursor();
            }
        }
    }

    fn free_cursor(&mut self) {
        if let Some(cursor) = self.cursor.take() {
            let _ = self.card.destroy_dumb_buffer(cursor.buffer);
        }
    }
}

// The calls for the cursor are old and work everywhere. Drivers turn them
// into an update of the cursor's plane, without waiting for the next frame.

#[allow(deprecated)]
fn reveal(card: &Card, crtc: crtc::Handle, cursor: &Cursor, at: (i32, i32)) -> io::Result<()> {
    place(card, crtc, cursor, at)?;
    card.set_cursor2(crtc, Some(&cursor.buffer), cursor.hot)
        // Only virtual machines want to know which pixel points.
        .or_else(|_| card.set_cursor(crtc, Some(&cursor.buffer)))
}

#[allow(deprecated)]
fn place(card: &Card, crtc: crtc::Handle, cursor: &Cursor, (x, y): (i32, i32)) -> io::Result<()> {
    card.move_cursor(crtc, (x - cursor.hot.0, y - cursor.hot.1))
}

#[allow(deprecated)]
fn hide(card: &Card, crtc: crtc::Handle) -> io::Result<()> {
    card.set_cursor(crtc, None::<&DumbBuffer>)
}

fn dpms(card: &Card, connector: connector::Handle) -> Option<property::Handle> {
    let properties = card.get_properties(connector).ok()?;
    let (handles, _) = properties.as_props_and_values();
    let is_dpms = |handle: &property::Handle| card.get_property(*handle).is_ok_and(|info| info.name() == c"DPMS");
    handles.iter().copied().find(is_dpms)
}

impl Drop for Output {
    /// A monitor that still shows one of the buffers goes dark.
    fn drop(&mut self) {
        self.free_cursor();
        for buffer in &self.buffers {
            buffer.free(&self.card);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn shape(width: u32, height: u32, refresh: f32) -> Shape {
        Shape { size: (width, height), refresh, preferred: false, interlaced: false }
    }

    fn wanted(width: u32, height: u32, refresh: Option<f32>) -> config::Mode {
        config::Mode { width, height, refresh }
    }

    #[test]
    fn the_mode_that_was_asked_for() {
        let interlaced = Shape { interlaced: true, ..shape(1920, 1080, 120.0) };
        let modes = [
            shape(2560, 1440, 59.95),
            shape(2560, 1440, 143.97),
            interlaced,
            shape(1920, 1080, 60.0),
            shape(1920, 1080, 59.94),
            shape(1920, 1080, 50.0),
        ];
        let found = |width, height, refresh| fitting(&modes, wanted(width, height, refresh));
        assert_eq!(found(2560, 1440, None), Some(1), "the fastest");
        assert_eq!(found(2560, 1440, Some(60.0)), Some(0));
        assert_eq!(found(1920, 1080, None), Some(3), "no half pictures");
        assert_eq!(found(1920, 1080, Some(59.94)), Some(4));
        assert_eq!(found(1920, 1080, Some(60.0)), Some(3));
        assert_eq!(found(1920, 1080, Some(120.0)), Some(2), "unless there is no other");
        assert_eq!(found(1920, 1080, Some(75.0)), None);
        assert_eq!(found(800, 600, None), None);
    }

    #[test]
    fn the_mode_that_the_monitor_prefers() {
        let second = [shape(3840, 2160, 60.0), Shape { preferred: true, ..shape(2560, 1440, 60.0) }];
        assert_eq!(preferred(&second), 1);
        assert_eq!(preferred(&[shape(1024, 768, 60.0), shape(800, 600, 60.0)]), 0);
    }

    #[test]
    fn small_pixels_make_large_letters() {
        let monitor = |millimetres| Monitor {
            name: String::new(),
            connector: drm::control::from_u32(1).unwrap(),
            built_in: false,
            modes: Vec::new(),
            millimetres,
            crtcs: Vec::new(),
            lit_by: None,
        };
        let scale = |millimetres, width| monitor(millimetres).scale(width);
        assert_eq!(scale(Some((344, 194)), 1920), 1.0); // 15.6 inches
        assert_eq!(scale(Some((600, 340)), 3840), 1.5); // 27 inches
        assert_eq!(scale(Some((286, 179)), 2560), 2.0); // 13.3 inches
        assert_eq!(scale(Some((160, 90)), 1920), 1.0); // 72 inches in truth
        assert_eq!(scale(Some((0, 0)), 3840), 1.0);
        assert_eq!(scale(None, 3840), 1.0);
    }

    #[test]
    fn every_monitor_is_driven_if_there_is_a_way() {
        // What drives a monitor already keeps doing so.
        assert_eq!(share(&[(Some('b'), vec!['a', 'b']), (None, vec!['a', 'b'])]), [Some('b'), Some('a')]);
        // Unless only that can drive another.
        assert_eq!(share(&[(Some('a'), vec!['a', 'b']), (None, vec!['a'])]), [Some('b'), Some('a')]);
        let chain = [(Some('a'), vec!['a', 'b']), (Some('b'), vec!['b', 'c']), (None, vec!['a'])];
        assert_eq!(share(&chain), [Some('b'), Some('c'), Some('a')]);
        // Two that claim the same, and more monitors than the card can drive.
        assert_eq!(share(&[(Some('a'), vec!['a', 'b']), (Some('a'), vec!['a', 'b'])]), [Some('a'), Some('b')]);
        let three = share(&[(None, vec!['a', 'b']), (None, vec!['a', 'b']), (None, vec!['a', 'b'])]);
        assert_eq!(three, [Some('a'), Some('b'), None]);
        assert_eq!(share(&[(Some('x'), vec!['a']), (None, vec![])]), [Some('a'), None]);
    }
}
