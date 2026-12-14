//! Pictures, made ready for a monitor: Slint's CPU renderer scales without
//! smoothing (docs/design/rendering.md, "Images and fonts").
//!
//! That is done once for each size, and the result is kept in a folder.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Limits, Pixel, Rgb, RgbImage, Rgba, RgbaImage};
use mrrp_core::config::{Fit, Options, Recipe};
use slint::{Image, SharedPixelBuffer};

use crate::Monitor;

/// The longest file that is read.
const LONGEST_FILE: u64 = 64 << 20;

/// The longest side of a picture, and how much memory one may take. A small
/// file can claim to be enormous.
const LONGEST_SIDE: u32 = 16384;
const MOST_MEMORY: u64 = 512 << 20;

/// What a prepared picture begins with in the cache. To be changed together
/// with how pictures are prepared.
const MAGIC: &str = "mrrp image 1";

/// A picture that was opened by somebody who may, for somebody who may not.
/// Two are equal if they are the same one.
#[derive(Debug, Clone)]
pub struct Picture(Rc<File>);

impl From<File> for Picture {
    fn from(file: File) -> Self {
        Self(Rc::new(file))
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Picture {}

/// Files outside of the theme that its options name. Opened before the
/// sandbox closes, and read after that.
#[derive(Debug, Default)]
pub struct Outside(HashMap<PathBuf, File>);

impl Outside {
    /// Which options are pictures is not known before the theme runs, so
    /// this takes every text that is the path of a file.
    pub fn open(options: &Options) -> Self {
        let texts = options.values().flat_map(|setting| setting.value.texts());
        let paths: BTreeSet<&Path> = texts.map(Path::new).filter(|path| path.is_absolute()).collect();
        Self(paths.into_iter().filter_map(|path| Some((path.to_owned(), open(path).ok()?))).collect())
    }
}

/// Opens a regular file, and waits for nothing.
fn open(path: &Path) -> io::Result<File> {
    const NONBLOCK: i32 = 0o4000;
    let file = OpenOptions::new().read(true).custom_flags(NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("this is no file"));
    }
    Ok(file)
}

/// Makes pictures ready, and keeps them.
#[derive(Debug, Default)]
pub struct Images {
    outside: Outside,
    /// None: nothing is kept for the next time.
    cache: Option<PathBuf>,
    /// For the next monitor of the same size.
    ready: HashMap<String, Image>,
    /// The last one that was decoded, by what identifies the file: it may be
    /// wanted in more than one way.
    decoded: Option<(String, Rc<DynamicImage>)>,
}

impl Images {
    pub fn new(outside: Outside, cache: Option<PathBuf>) -> Self {
        Self { outside, cache, ready: HashMap::new(), decoded: None }
    }

    /// The picture in a file. Without a `recipe` it stays as it is.
    pub fn file(&mut self, path: &Path, recipe: Option<(&Recipe, Monitor)>) -> Result<Image, String> {
        let file = match self.outside.0.get(path) {
            Some(file) => file.try_clone(),
            None => open(path),
        };
        let file = file.map_err(|e| format!("{}: {e}", path.display()))?;
        let is_drawing = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
        let image = if is_drawing {
            // These are drawn anew in every size.
            match recipe {
                Some((recipe, _)) if recipe.blur > 0 => Err("an SVG cannot be blurred".to_owned()),
                _ => read(&file).and_then(|data| {
                    Image::load_from_svg_data(&data).map_err(|_| "this is no SVG that Slint can draw".to_owned())
                }),
            }
        } else {
            self.prepare(&file, recipe)
        };
        image.map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn picture(&mut self, picture: &Picture, recipe: &Recipe, monitor: Monitor) -> Result<Image, String> {
        self.prepare(&picture.0, Some((recipe, monitor)))
    }

    /// Forgets what was only needed while one theme was set up.
    pub fn settle(&mut self) {
        self.decoded = None;
    }

    fn prepare(&mut self, file: &File, recipe: Option<(&Recipe, Monitor)>) -> Result<Image, String> {
        let plan = recipe.map(|(recipe, monitor)| Plan::new(recipe, monitor)).unwrap_or_default();
        let identity = identity(file).map_err(|e| e.to_string())?;
        let key = format!("{identity} {plan:?}");
        if let Some(image) = self.ready.get(&key) {
            return Ok(image.clone());
        }
        // To read it from the cache would be no faster than from the file.
        let cache = self.cache.as_ref().filter(|_| plan != Plan::default()).map(|folder| Entry::new(folder, &key));
        let image = match cache.as_ref().and_then(Entry::read) {
            Some(pixels) => pixels.into(),
            None => {
                let pixels = plan.apply(&*self.decode(file, &identity)?);
                if let Some(cache) = &cache {
                    // A full disk is no reason to show nothing.
                    let _ = cache.write(&pixels);
                }
                pixels.into()
            }
        };
        self.ready.insert(key, Image::clone(&image));
        Ok(image)
    }

    fn decode(&mut self, file: &File, identity: &str) -> Result<Rc<DynamicImage>, String> {
        if let Some((decoded, image)) = &self.decoded
            && decoded == identity
        {
            return Ok(image.clone());
        }
        let image = Rc::new(decode(&read(file)?)?);
        self.decoded = Some((identity.to_owned(), image.clone()));
        Ok(image)
    }
}

/// Which file it is, and which version of it.
fn identity(file: &File) -> io::Result<String> {
    let data = file.metadata()?;
    Ok(format!("{}:{} {} {}.{}", data.dev(), data.ino(), data.size(), data.mtime(), data.mtime_nsec()))
}

fn read(mut file: &File) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    // Somebody may have read it before.
    file.rewind().and_then(|()| file.take(LONGEST_FILE + 1).read_to_end(&mut data)).map_err(|e| e.to_string())?;
    if data.len() as u64 > LONGEST_FILE {
        return Err(format!("the file is longer than {} MB", LONGEST_FILE >> 20));
    }
    Ok(data)
}

fn decode(data: &[u8]) -> Result<DynamicImage, String> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(MOST_MEMORY);
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(limits);
    let decode = || {
        let mut decoder = reader.into_decoder()?;
        // Cameras say in which way they were held.
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    };
    decode().map_err(|e: image::ImageError| e.to_string())
}

/// What to do with a picture, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Plan {
    size: Option<(u32, u32, Fit)>,
    /// How far a point spreads.
    sigma: f32,
}

impl Plan {
    fn new(recipe: &Recipe, monitor: Monitor) -> Self {
        let side = recipe.size.map(|size| ((size as f32 * monitor.scale).round() as u32).clamp(1, LONGEST_SIDE));
        let size = match (side, recipe.fit) {
            (Some(side), fit) => Some((side, side, fit.unwrap_or(Fit::Cover))),
            (None, Some(fit)) => Some((monitor.width.max(1), monitor.height.max(1), fit)),
            (None, None) => None,
        };
        Self { size, sigma: recipe.blur as f32 * monitor.scale / 2.0 }
    }

    fn apply(self, image: &DynamicImage) -> Pixels {
        match opaque(image) {
            Some(image) => Pixels::Opaque(self.apply_to(image)),
            // Otherwise the colour of what cannot be seen would come through.
            None => {
                let mut image = self.apply_to(premultiplied(image));
                // Scaling may have made a colour brighter than it can be.
                for Rgba([red, green, blue, alpha]) in image.pixels_mut() {
                    [red, green, blue].into_iter().for_each(|colour| *colour = (*colour).min(*alpha));
                }
                Pixels::Transparent(image)
            }
        }
    }

    fn apply_to<P: Pixel<Subpixel = u8> + 'static>(
        self,
        mut image: ImageBuffer<P, Vec<u8>>,
    ) -> ImageBuffer<P, Vec<u8>> {
        if let Some((width, height, fit)) = self.size {
            let ((x, y, part_w, part_h), to) = resized(image.dimensions(), (width, height), fit);
            if (part_w, part_h) != to || image.dimensions() != to {
                let part = imageops::crop_imm(&image, x, y, part_w, part_h);
                image = imageops::resize(&*part, to.0, to.1, FilterType::CatmullRom);
            }
        }
        if self.sigma > 0.0 { imageops::fast_blur(&image, self.sigma) } else { image }
    }
}

/// Which part of a picture to take, and how large it gets.
fn resized((width, height): (u32, u32), (wide, high): (u32, u32), fit: Fit) -> ((u32, u32, u32, u32), (u32, u32)) {
    let (w, h, wide_f, high_f) = (f64::from(width), f64::from(height), f64::from(wide), f64::from(high));
    let round = |length: f64, limit: u32| (length.round() as u32).clamp(1, limit.max(1));
    match fit {
        Fit::Cover => {
            let scale = (wide_f / w).max(high_f / h);
            let (part_w, part_h) = (round(wide_f / scale, width), round(high_f / scale, height));
            (((width - part_w) / 2, (height - part_h) / 2, part_w, part_h), (wide, high))
        }
        Fit::Contain => {
            let scale = (wide_f / w).min(high_f / h);
            ((0, 0, width, height), (round(w * scale, wide), round(h * scale, high)))
        }
    }
}

/// The picture without transparency, if it has none.
fn opaque(image: &DynamicImage) -> Option<RgbImage> {
    if image.color().has_alpha() && image.to_rgba8().pixels().any(|Rgba([.., alpha])| *alpha != u8::MAX) {
        return None;
    }
    Some(image.to_rgb8())
}

fn premultiplied(image: &DynamicImage) -> RgbaImage {
    let mut image = image.to_rgba8();
    for Rgba([red, green, blue, alpha]) in image.pixels_mut() {
        for colour in [red, green, blue] {
            *colour = (u16::from(*colour) * u16::from(*alpha) / 255) as u8;
        }
    }
    image
}

/// A picture that is ready.
#[derive(Debug, PartialEq)]
enum Pixels {
    Opaque(RgbImage),
    /// With the colours multiplied by the transparency.
    Transparent(RgbaImage),
}

impl Pixels {
    /// The word for it in the cache, its size and its bytes.
    fn parts(&self) -> (&'static str, (u32, u32), &[u8]) {
        match self {
            Self::Opaque(image) => ("rgb", image.dimensions(), image.as_raw()),
            Self::Transparent(image) => ("rgba", image.dimensions(), image.as_raw()),
        }
    }
}

impl From<Pixels> for Image {
    fn from(pixels: Pixels) -> Self {
        let (_, (width, height), bytes) = pixels.parts();
        match &pixels {
            Pixels::Opaque(_) => Self::from_rgb8(SharedPixelBuffer::clone_from_slice(bytes, width, height)),
            Pixels::Transparent(_) => {
                Self::from_rgba8_premultiplied(SharedPixelBuffer::clone_from_slice(bytes, width, height))
            }
        }
    }
}

/// A file in the cache. It names what it was made of, so that two that get
/// the same name are not mistaken for each other.
struct Entry {
    path: PathBuf,
    key: String,
}

impl Entry {
    fn new(folder: &Path, key: &str) -> Self {
        // FNV-1a: the same in every build.
        let hash = key
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
        Self { path: folder.join(format!("{hash:016x}.image")), key: key.to_owned() }
    }

    fn read(&self) -> Option<Pixels> {
        let mut file = BufReader::new(File::open(&self.path).ok()?);
        let mut line = || {
            let mut line = String::new();
            (&mut file).take(1024).read_line(&mut line).ok()?;
            Some(line.trim_end_matches('\n').to_owned())
        };
        if line()? != MAGIC || line()? != self.key {
            return None;
        }
        let kind = line()?;
        let [kind, width, height] = kind.split(' ').collect::<Vec<_>>()[..] else { return None };
        let (width, height): (u32, u32) = (width.parse().ok()?, height.parse().ok()?);
        if width.max(height) > LONGEST_SIDE {
            return None;
        }
        let mut pixels = |channels: usize| {
            let mut bytes = vec![0; width as usize * height as usize * channels];
            file.read_exact(&mut bytes).ok()?;
            Some(bytes)
        };
        match kind {
            "rgb" => RgbImage::from_raw(width, height, pixels(size_of::<Rgb<u8>>())?).map(Pixels::Opaque),
            "rgba" => RgbaImage::from_raw(width, height, pixels(size_of::<Rgba<u8>>())?).map(Pixels::Transparent),
            _ => None,
        }
    }

    /// Whoever reads it at the same time sees all of it, or nothing.
    fn write(&self, pixels: &Pixels) -> io::Result<()> {
        let (kind, (width, height), bytes) = pixels.parts();
        let draft = self.path.with_extension(format!("{}.draft", std::process::id()));
        let write = || {
            let mut file = File::create(&draft)?;
            write!(file, "{MAGIC}\n{}\n{kind} {width} {height}\n", self.key)?;
            file.write_all(bytes)?;
            fs::rename(&draft, &self.path)
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(&draft);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Monitor = Monitor { width: 64, height: 36, scale: 2.0 };

    /// Left red, right green, and the lower half transparent if it can be.
    fn sample(width: u32, height: u32, see_through: bool) -> DynamicImage {
        let colour = |x| if x < width / 2 { [255, 0, 0] } else { [0, 255, 0] };
        if see_through {
            let alpha = |y| if y < height / 2 { 255 } else { 0 };
            RgbaImage::from_fn(width, height, |x, y| {
                let [red, green, blue] = colour(x);
                Rgba([red, green, blue, alpha(y)])
            })
            .into()
        } else {
            RgbImage::from_fn(width, height, |x, _| Rgb(colour(x))).into()
        }
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("mrrp-images-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn what_fits_where() {
        let cover = |from, to| resized(from, to, Fit::Cover);
        assert_eq!(cover((200, 100), (100, 50)), ((0, 0, 200, 100), (100, 50)));
        assert_eq!(cover((200, 100), (100, 100)), ((50, 0, 100, 100), (100, 100)));
        assert_eq!(cover((100, 300), (160, 90)), ((0, 122, 100, 56), (160, 90)));
        assert_eq!(cover((1, 1), (3840, 2160)), ((0, 0, 1, 1), (3840, 2160)));
        let contain = |from, to| resized(from, to, Fit::Contain);
        assert_eq!(contain((200, 100), (100, 100)), ((0, 0, 200, 100), (100, 50)));
        assert_eq!(contain((1, 5000), (100, 100)), ((0, 0, 1, 5000), (1, 100)));
    }

    #[test]
    fn a_wallpaper_covers_the_monitor_and_an_avatar_is_a_square() {
        let image = sample(300, 100, false);
        let cover = Recipe { fit: Some(Fit::Cover), ..Recipe::default() };
        let Pixels::Opaque(wallpaper) = Plan::new(&cover, MONITOR).apply(&image) else { panic!("transparent") };
        assert_eq!(wallpaper.dimensions(), (64, 36));
        assert_eq!((wallpaper.get_pixel(0, 0), wallpaper.get_pixel(63, 35)), (&Rgb([255, 0, 0]), &Rgb([0, 255, 0])));
        let avatar = Recipe { size: Some(24), ..Recipe::default() };
        let Pixels::Opaque(avatar) = Plan::new(&avatar, MONITOR).apply(&image) else { panic!("transparent") };
        assert_eq!(avatar.dimensions(), (48, 48), "24 logical pixels at scale 2");
    }

    #[test]
    fn what_is_transparent_leaves_no_colour_at_the_edge() {
        let small = Recipe { size: Some(8), ..Recipe::default() };
        let Pixels::Transparent(image) = Plan::new(&small, MONITOR).apply(&sample(100, 100, true)) else {
            panic!("opaque")
        };
        for Rgba([red, green, _, alpha]) in image.pixels() {
            assert!(red.max(green) <= alpha, "{red} {green} {alpha}");
        }
        // Nothing can be seen through it, whatever its format says.
        let solid = DynamicImage::from(sample(8, 8, false).to_rgba8());
        assert!(matches!(Plan::default().apply(&solid), Pixels::Opaque(_)));
    }

    #[test]
    fn blur_mixes_the_colours() {
        let blurred = Recipe { fit: Some(Fit::Cover), blur: 8, ..Recipe::default() };
        let Pixels::Opaque(image) = Plan::new(&blurred, MONITOR).apply(&sample(640, 360, false)) else {
            panic!("transparent")
        };
        let Rgb([red, green, _]) = image.get_pixel(32, 18);
        assert!((90..=165).contains(red) && (90..=165).contains(green), "{red} {green}");
    }

    #[test]
    fn the_cache_returns_what_was_put_in() {
        let folder = folder("cache");
        for see_through in [true, false] {
            let pixels = Plan::default().apply(&sample(20, 10, see_through));
            let entry = Entry::new(&folder, "a b");
            assert_eq!(entry.read().is_some(), !see_through, "only the one before");
            entry.write(&pixels).unwrap();
            assert_eq!(entry.read(), Some(pixels));
            // Another one with the same name by accident.
            assert_eq!(Entry { path: entry.path.clone(), key: "a c".into() }.read(), None);
        }
        // Half of one.
        let entry = Entry::new(&folder, "a b");
        let bytes = fs::read(&entry.path).unwrap();
        fs::write(&entry.path, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(entry.read(), None);
        fs::write(&entry.path, format!("{MAGIC}\na b\nrgb 4000000000 4000000000\n")).unwrap();
        assert_eq!(entry.read(), None);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "no drafts are left");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_picture_is_prepared_once() {
        let folder = folder("once");
        let path = folder.join("a.png");
        sample(300, 100, false).save(&path).unwrap();
        let cover = Recipe { fit: Some(Fit::Cover), ..Recipe::default() };
        let cached = || fs::read_dir(&folder).unwrap().count() - 1;
        let mut images = Images::new(Outside::default(), Some(folder.clone()));
        let image = images.file(&path, Some((&cover, MONITOR))).unwrap();
        assert_eq!((image.size().width, image.size().height, cached()), (64, 36, 1));
        // The next start, without the file itself being decoded.
        let mut images = Images::new(Outside::default(), Some(folder.clone()));
        images.file(&path, Some((&cover, MONITOR))).unwrap();
        assert!(images.decoded.is_none());
        images.file(&path, Some((&cover, Monitor { width: 100, ..MONITOR }))).unwrap();
        assert_eq!(cached(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_is_no_picture_is_an_error() {
        let folder = folder("errors");
        let mut images = Images::default();
        let mut error = |name: &str, text: &[u8]| {
            fs::write(folder.join(name), text).unwrap();
            images.file(&folder.join(name), None).unwrap_err()
        };
        assert!(error("a.png", b"hello").contains("a.png: "));
        assert!(error("a.svg", b"hello").contains("no SVG"));
        assert!(images.file(&folder.join("none.png"), None).unwrap_err().contains("No such file"));
        assert!(images.file(&folder, None).unwrap_err().contains("no file"));
        let mut svg = || {
            let text =
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#;
            fs::write(folder.join("b.svg"), text).unwrap();
            images.file(&folder.join("b.svg"), None)
        };
        assert_eq!(svg().unwrap().size().width, 8);
        fs::remove_dir_all(folder).unwrap();
    }
}
