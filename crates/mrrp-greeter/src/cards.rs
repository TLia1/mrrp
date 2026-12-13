//! Which graphics cards there are, and which of them to use (docs/DESIGN.md,
//! "Finding the screens").

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};

use udev::{Device, Enumerator, EventType, MonitorBuilder, MonitorSocket};

const SUBSYSTEM: &str = "drm";

/// The kernel's drivers for a picture that the firmware has set up. They
/// vanish when the real one loads.
const STAND_INS: [&str; 4] = ["simple-framebuffer", "efi-framebuffer", "vesa-framebuffer", "of-display"];

/// A graphics card that udev knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Such as `/dev/dri/card0`.
    pub node: PathBuf,
    pub stand_in: bool,
    /// The one that the computer started with.
    pub boot: bool,
}

/// Those on `seat`.
pub fn find(seat: &str) -> io::Result<Vec<Found>> {
    let mut enumerator = Enumerator::new()?;
    enumerator.match_subsystem(SUBSYSTEM)?;
    enumerator.match_is_initialized()?;
    let mut found: Vec<Found> =
        enumerator.scan_devices()?.filter(|device| seat_of(device) == seat).filter_map(|d| describe(&d)).collect();
    // `card10` comes after `card9`.
    found.sort_by_key(|card| (card.node.as_os_str().len(), card.node.clone()));
    Ok(found)
}

fn describe(device: &Device) -> Option<Found> {
    is_card(device).then_some(())?;
    let node = device.devnode()?.to_owned();
    let parent = device.parent();
    let driver = parent.as_ref().and_then(Device::driver).unwrap_or_default();
    let stand_in = STAND_INS.iter().any(|name| driver == *name);
    // The mark can be further up, as for virtio.
    let marks = |device: &Device| {
        ["boot_display", "boot_vga"].iter().any(|name| device.attribute_value(name).is_some_and(|value| value == "1"))
    };
    let boot = marks(device) || std::iter::successors(parent, Device::parent).any(|device| marks(&device));
    Some(Found { node, stand_in, boot })
}

/// Not one of its sockets or its render node.
fn is_card(device: &Device) -> bool {
    let name = device.sysname().to_str().and_then(|name| name.strip_prefix("card"));
    name.is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

fn seat_of(device: &Device) -> &str {
    device.property_value("ID_SEAT").and_then(|seat| seat.to_str()).unwrap_or("seat0")
}

/// Those to use now. None yet if a better one may still come; `waited` ends
/// the hoping.
pub fn choose(found: &[Found], waited: bool) -> Vec<&Path> {
    let nodes = |stand_in| found.iter().filter(move |card| card.stand_in == stand_in).map(|card| card.node.as_path());
    if !waited && !found.iter().any(|card| card.boot && !card.stand_in) {
        return Vec::new();
    }
    let real: Vec<&Path> = nodes(false).collect();
    if real.is_empty() { nodes(true).collect() } else { real }
}

/// Tells when cards and monitors come and go.
pub struct Watch(MonitorSocket);

/// What has happened since the last look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct News {
    pub cards: bool,
    pub monitors: bool,
}

impl Watch {
    pub fn new() -> io::Result<Self> {
        Ok(Self(MonitorBuilder::new()?.match_subsystem(SUBSYSTEM)?.listen()?))
    }

    pub fn news(&self) -> News {
        let mut news = News::default();
        for event in self.0.iter() {
            if event.event_type() == EventType::Change {
                news.monitors |= event.property_value("HOTPLUG").is_some_and(|value| value == "1");
            } else {
                news.cards |= is_card(&event);
            }
        }
        news
    }
}

impl AsFd for Watch {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(node: &str, stand_in: bool, boot: bool) -> Found {
        Found { node: node.into(), stand_in, boot }
    }

    fn paths(nodes: &[&'static str]) -> Vec<&'static Path> {
        nodes.iter().map(|node| Path::new(*node)).collect()
    }

    #[test]
    fn the_firmwares_picture_is_the_last_resort() {
        // Also if it is marked: it hangs on the card that will replace it.
        let early = [card("card0", true, true)];
        assert_eq!(choose(&early, false), paths(&[]));
        assert_eq!(choose(&early, true), paths(&["card0"]));
        let later = [card("card0", true, true), card("card1", false, true)];
        assert_eq!(choose(&later, false), paths(&["card1"]));
        assert_eq!(choose(&later, true), paths(&["card1"]));
    }

    #[test]
    fn the_card_the_computer_started_with_is_waited_for() {
        let nvidia = card("card0", false, false);
        assert_eq!(choose(std::slice::from_ref(&nvidia), false), paths(&[]));
        assert_eq!(choose(std::slice::from_ref(&nvidia), true), paths(&["card0"]));
        let both = [nvidia, card("card1", false, true)];
        assert_eq!(choose(&both, false), paths(&["card0", "card1"]));
        assert_eq!(choose(&[], true), paths(&[]));
    }
}
