//! What the mouse pointer looks like: the arrow of an Xcursor theme, or one
//! that is built in.

use std::fs;
use std::iter;

use xcursor::CursorTheme;
use xcursor::parser::{self, parse_xcursor};

use crate::pixels::BYTES;

/// The arrow has the newer name in some themes, the older one in all others.
const NAMES: [&str; 2] = ["default", "left_ptr"];

/// Used if there is no theme: `#` is black, `.` white.
const ARROW: [&str; 17] = [
    "#",
    "##",
    "#.#",
    "#..#",
    "#...#",
    "#....#",
    "#.....#",
    "#......#",
    "#.......#",
    "#........#",
    "#.........#",
    "#......####",
    "#...#..#",
    "#..##...#",
    "#.#  #..#",
    "##   #...#",
    "#     ###",
];

/// How large a cursor theme would call the arrow above.
const ARROW_SIZE: u32 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    width: usize,
    height: usize,
    /// `ARGB8888`, with the colours multiplied by the opacity.
    pixels: Vec<u8>,
    /// The pixel that points at something.
    pub hot: (i32, i32),
}

impl Image {
    /// The image whose nominal size is closest to `size`, if its sides are no
    /// longer than `limit`.
    pub fn load(theme: &str, size: u32, limit: u32) -> Self {
        let theme = CursorTheme::load(theme);
        let images = NAMES.iter().find_map(|name| parse_xcursor(&fs::read(theme.load_icon(name)?).ok()?));
        images.and_then(|images| Self::choose(images, size, limit)).unwrap_or_else(|| Self::arrow(size, limit))
    }

    fn choose(images: Vec<parser::Image>, size: u32, limit: u32) -> Option<Self> {
        let fits = |image: &parser::Image| image.width.max(image.height) <= limit;
        // The first of those with the same size: the others move it.
        let image = images.into_iter().filter(fits).min_by_key(|image| image.size.abs_diff(size))?;
        Some(Self {
            width: image.width as usize,
            height: image.height as usize,
            hot: (image.xhot as i32, image.yhot as i32),
            // As in the file, which is how the screen wants them.
            pixels: image.pixels_rgba,
        })
    }

    fn arrow(size: u32, limit: u32) -> Self {
        let longest = limit / ARROW.len() as u32;
        let scale = ((size + ARROW_SIZE / 2) / ARROW_SIZE).clamp(1, longest.max(1)) as usize;
        let (width, height) = (ARROW.iter().map(|line| line.len()).max().unwrap_or(0), ARROW.len());
        let lines = ARROW.iter().flat_map(|line| iter::repeat_n(line, scale));
        let pixel = |c| match c {
            b'#' => [0, 0, 0, 255],
            b'.' => [255; 4],
            _ => [0; 4],
        };
        let padded = |line: &&str| line.bytes().chain(iter::repeat(b' ')).take(width).collect::<Vec<u8>>();
        let pixels = lines.flat_map(padded).flat_map(|c| iter::repeat_n(pixel(c), scale)).flatten();
        Self { width: width * scale, height: height * scale, pixels: pixels.collect(), hot: (0, 0) }
    }

    /// Draws it into the upper left corner of `memory`, where `pitch` bytes
    /// are from one line to the next.
    pub fn draw(&self, memory: &mut [u8], pitch: usize, (width, height): (usize, usize)) {
        let line = self.width.min(width) * BYTES;
        for (y, pixels) in self.pixels.chunks_exact(self.width * BYTES).take(height).enumerate() {
            memory[y * pitch..][..line].copy_from_slice(&pixels[..line]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(size: u32, width: u32, first: u8) -> parser::Image {
        let pixels = vec![first; (width * width) as usize * BYTES];
        parser::Image {
            size,
            width,
            height: width,
            xhot: 3,
            yhot: 4,
            delay: 0,
            pixels_argb: Vec::new(),
            pixels_rgba: pixels,
        }
    }

    #[test]
    fn the_closest_size_that_fits() {
        let all = || vec![image(24, 24, 1), image(24, 24, 2), image(32, 40, 3), image(64, 80, 4)];
        let chosen = |size, limit| Image::choose(all(), size, limit).map(|image| (image.width, image.pixels[0]));
        assert_eq!(chosen(24, 256), Some((24, 1)));
        assert_eq!(chosen(30, 256), Some((40, 3)));
        assert_eq!(chosen(96, 256), Some((80, 4)));
        assert_eq!(chosen(96, 64), Some((40, 3)));
        assert_eq!(chosen(24, 16), None);
    }

    #[test]
    fn there_is_always_an_arrow() {
        let arrow = Image::arrow(24, 64);
        assert_eq!((arrow.width, arrow.height, arrow.pixels.len()), (11, 17, 11 * 17 * BYTES));
        assert_eq!((Image::arrow(48, 64).width, Image::arrow(96, 64).width, Image::arrow(1, 64).width), (22, 33, 11));
        assert!(!Image::load("no such theme", 24, 64).pixels.is_empty());
    }

    #[test]
    fn it_is_cut_where_the_plane_ends() {
        let arrow = Image::arrow(24, 64);
        let pitch = 13 * BYTES;
        let mut memory = vec![9; 4 * pitch];
        arrow.draw(&mut memory, pitch, (12, 4));
        let opacity = |x: usize, y: usize| memory[y * pitch + x * BYTES + 3];
        assert_eq!([opacity(0, 0), opacity(1, 0), opacity(10, 0), opacity(11, 0)], [255, 0, 0, 9]);
        assert_eq!([opacity(3, 3), opacity(4, 3)], [255, 0]);
    }
}
