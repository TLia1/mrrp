//! The picture in ordinary memory, and what is copied from it to the screen
//! (docs/design/rendering.md, "Drawing a frame").

use slint::platform::software_renderer::{PremultipliedRgbaColor, TargetPixel};

/// `XRGB8888`, which every display driver takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Xrgb(u32);

/// Bytes of one pixel on the screen.
pub const BYTES: usize = size_of::<Xrgb>();

impl TargetPixel for Xrgb {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        // Two channels at a time, each with 8 free bits above it. Adding the
        // half and the 256th makes the shift a division by 255.
        let rest = u32::from(u8::MAX - color.alpha);
        let scale = |pair: u32| {
            let product = pair * rest + 0x0080_0080;
            ((product + ((product >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
        };
        let below = scale(self.0 & 0x00ff_00ff) | (scale((self.0 >> 8) & 0x00ff_00ff) << 8);
        // More than 255 only if the colour was not premultiplied.
        let [blue, green, red, _] = below.to_le_bytes();
        *self = Self::from_rgb(
            red.saturating_add(color.red),
            green.saturating_add(color.green),
            blue.saturating_add(color.blue),
        );
    }

    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self(u32::from_le_bytes([blue, green, red, 0]))
    }
}

/// A part of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// One monitor's picture.
#[derive(Debug)]
pub struct Picture {
    pub pixels: Vec<Xrgb>,
    pub width: usize,
    pub height: usize,
}

impl Picture {
    pub fn new(width: usize, height: usize) -> Self {
        Self { pixels: vec![Xrgb::default(); width * height], width, height }
    }

    /// All of it.
    pub fn whole(&self) -> Rect {
        Rect { x: 0, y: 0, width: self.width, height: self.height }
    }

    /// Copies a part to the screen's memory, where `pitch` bytes are from one
    /// line to the next.
    pub fn copy(&self, rect: Rect, screen: &mut [u8], pitch: usize) {
        let right = (rect.x + rect.width).min(self.width);
        for y in rect.y..(rect.y + rect.height).min(self.height) {
            let line = &self.pixels[y * self.width..][rect.x.min(right)..right];
            let target = &mut screen[y * pitch + rect.x.min(right) * BYTES..][..line.len() * BYTES];
            for (target, pixel) in target.as_chunks_mut::<BYTES>().0.iter_mut().zip(line) {
                target.copy_from_slice(&pixel.0.to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_blended_like_slint_does_it() {
        let colours = [0u8, 1, 2, 63, 64, 127, 128, 200, 254, 255];
        for alpha in colours {
            for below in colours {
                for above in colours {
                    let above = (u16::from(above) * u16::from(alpha) / 255) as u8;
                    let color = PremultipliedRgbaColor { red: above, green: 0, blue: above, alpha };
                    let mut ours = Xrgb::from_rgb(below, below, 0);
                    ours.blend(color);
                    let [blue, green, red, rest] = ours.0.to_le_bytes();
                    let exact =
                        |below: u8, above: u8| f32::from(below) * f32::from(255 - alpha) / 255.0 + f32::from(above);
                    assert!((f32::from(red) - exact(below, above)).abs() <= 0.5);
                    assert!((f32::from(green) - exact(below, 0)).abs() <= 0.5);
                    assert_eq!((blue, rest), (above, 0));
                }
            }
        }
        let mut pixel = Xrgb::from_rgb(200, 0, 0);
        pixel.blend(PremultipliedRgbaColor { red: 255, green: 1, blue: 2, alpha: 0 });
        assert_eq!(pixel, Xrgb::from_rgb(255, 1, 2), "impossible, and no reason to panic");
    }

    #[test]
    fn only_the_part_that_changed_is_copied() {
        let mut picture = Picture::new(4, 3);
        for (number, pixel) in picture.pixels.iter_mut().enumerate() {
            *pixel = Xrgb::from_rgb(number as u8 + 1, 0, 0);
        }
        // Lines on the screen can be longer than the picture.
        let pitch = 5 * BYTES;
        let red = |screen: &[u8]| -> Vec<u8> { screen.chunks(BYTES).map(|pixel| pixel[2]).collect() };
        let mut screen = vec![0; 3 * pitch];
        picture.copy(Rect { x: 1, y: 1, width: 2, height: 2 }, &mut screen, pitch);
        assert_eq!(red(&screen), [0, 0, 0, 0, 0, /**/ 0, 6, 7, 0, 0, /**/ 0, 10, 11, 0, 0]);
        picture.copy(Rect { x: 3, y: 2, width: 9, height: 9 }, &mut screen, pitch);
        picture.copy(Rect { x: 9, y: 0, width: 1, height: 1 }, &mut screen, pitch);
        assert_eq!(red(&screen), [0, 0, 0, 0, 0, /**/ 0, 6, 7, 0, 0, /**/ 0, 10, 11, 12, 0]);
        picture.copy(picture.whole(), &mut screen, pitch);
        assert_eq!(red(&screen), [1, 2, 3, 4, 0, /**/ 5, 6, 7, 8, 0, /**/ 9, 10, 11, 12, 0]);
    }
}
