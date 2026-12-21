//! The last picture of Mlem, the boot splash, on each monitor, which a theme
//! can start from as `Mrrp.splash` (docs/design/handoff.md, "From the boot
//! splash").
//!
//! When it lets go of the screen, Mlem writes `/run/mlem/handoff.toml`, and
//! beside it a file for each monitor with its last frame, as raw
//! `XRGB8888`, row after row. Only root can read the frames, so the daemon
//! opens them and gives them to the login screen. Without Mlem there is no
//! record, and `Mrrp.splash` is empty.
//!
//! ```toml
//! version = 1
//!
//! [[outputs]]
//! connector = "Virtual-1"
//! mode = [1280, 800]
//! frame = "frame-1.xrgb"
//! ```
//!
//! Mlem's record says more, about what was on the screen before it; Mrrp
//! needs only this.

use toml::de::{DeTable, DeValue};

/// Where Mlem puts it.
pub const FOLDER: &str = "/run/mlem";
pub const RECORD: &str = "handoff.toml";
/// The longest record read. A few lines for each monitor.
pub const RECORD_LIMIT: u64 = 64 * 1024;
/// The largest frame taken: 8K.
pub const MOST_PIXELS: u64 = 7680 * 4320;
const VERSION: &str = "1";

/// One monitor's last frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Such as `eDP-1`, as the login screen calls it too.
    pub output: String,
    pub width: u32,
    pub height: u32,
    /// Its file, in [`FOLDER`].
    pub file: String,
}

impl Frame {
    /// How long its file is.
    pub fn file_len(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * 4
    }
}

/// The frames that the record names. What makes no sense is left out: a
/// monitor without a frame, a frame of no size or larger than 8K, and a
/// file that is not one of Mlem's names, such as one in another folder.
pub fn frames(record: &str) -> Vec<Frame> {
    let Ok(table) = DeTable::parse(record) else { return Vec::new() };
    let table = table.get_ref();
    if get(table, "version").and_then(DeValue::as_integer).is_none_or(|version| version.as_str() != VERSION) {
        return Vec::new();
    }
    let outputs = get(table, "outputs").and_then(DeValue::as_array).into_iter().flatten();
    let mut frames = Vec::new();
    for output in outputs {
        let Some(output) = output.get_ref().as_table() else { continue };
        let text = |key| get(output, key).and_then(DeValue::as_str).map(str::to_owned);
        let number = |value: &DeValue<'_>| value.as_integer()?.as_str().parse::<u32>().ok();
        let mode = get(output, "mode").and_then(DeValue::as_array);
        let mode: Vec<u32> = mode.into_iter().flatten().filter_map(|n| number(n.get_ref())).collect();
        let (Some(output), Some(file), &[width, height]) = (text("connector"), text("frame"), &mode[..]) else {
            continue;
        };
        let frame = Frame { output, width, height, file };
        if width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MOST_PIXELS && is_frame_name(&frame.file)
        {
            frames.push(frame);
        }
    }
    frames
}

fn get<'a>(table: &'a DeTable<'a>, key: &str) -> Option<&'a DeValue<'a>> {
    table.iter().find(|(name, _)| name.get_ref() == key).map(|(_, value)| value.get_ref())
}

/// `frame-N.xrgb`, and nothing else.
fn is_frame_name(name: &str) -> bool {
    name.strip_prefix("frame-")
        .and_then(|rest| rest.strip_suffix(".xrgb"))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Mlem writes it.
    const RECORD_FROM_MLEM: &str = "\
# Written by mlemd when the display manager took over, and deleted at quit
version = 1

[[outputs]]
connector = \"Virtual-1\"
mode = [1280, 800]
frame = \"frame-1.xrgb\"
bridge = \"catnip\"
color = \"#1e1e2e\"
picture = [540, 300, 200, 200]

[[outputs]]
connector = \"HDMI-A-1\"
mode = [1920, 1080]
bridge = \"color\"
color = \"#000000\"
";

    #[test]
    fn the_frames_of_mlem_s_record() {
        let frames = frames(RECORD_FROM_MLEM);
        let first = Frame { output: "Virtual-1".to_owned(), width: 1280, height: 800, file: "frame-1.xrgb".to_owned() };
        assert_eq!(frames, [first], "the monitor without a frame has none");
        assert_eq!(frames[0].file_len(), 1280 * 800 * 4);
    }

    #[test]
    fn what_makes_no_sense_is_left_out() {
        let record = |version: &str, mode: &str, frame: &str| {
            format!("version = {version}\n[[outputs]]\nconnector = \"eDP-1\"\nmode = {mode}\nframe = \"{frame}\"\n")
        };
        assert_eq!(frames(&record("1", "[2, 1]", "frame-12.xrgb")).len(), 1);
        assert!(frames(&record("2", "[2, 1]", "frame-1.xrgb")).is_empty(), "another version");
        assert!(frames(&record("1", "[0, 1]", "frame-1.xrgb")).is_empty(), "no size");
        assert!(frames(&record("1", "[7681, 4320]", "frame-1.xrgb")).is_empty(), "larger than 8K");
        assert!(frames(&record("1", "[2]", "frame-1.xrgb")).is_empty());
        for name in ["../../etc/shadow", "frame-.xrgb", "frame-1.xrgb/", "/run/mlem/frame-1.xrgb", "frame-1a.xrgb"] {
            assert!(frames(&record("1", "[2, 1]", name)).is_empty(), "{name}");
        }
        assert!(frames("version = 1\noutputs = 3\n").is_empty());
        assert!(frames("not toml [").is_empty());
    }
}
