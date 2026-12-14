//! `cargo xtask golden`: pictures of the bundled themes, compared with those
//! in `tests/golden` (docs/DESIGN.md, "Testing strategy").
//!
//! Only the font that is part of Mrrp is used, so they are the same on every
//! computer.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, thread};

use anyhow::{Context, Result, bail};
use image::RgbImage;

use crate::{cargo, root, target_dir};

const THEMES: [&str; 2] = ["default", "side-panel"];
const SIZES: [(&str, &str); 3] = [("1366x768", "1"), ("1920x1080", "1"), ("3840x2160", "2")];
const MOMENTS: [&str; 5] = ["idle", "busy", "prompt", "starting", "failed"];

/// How much a colour may be off. Another processor may round a gradient in
/// another way, and nobody can see that.
const TOLERANCE: u8 = 4;

struct Picture {
    /// Below the folder of golden images.
    name: String,
    arguments: Vec<String>,
}

fn pictures() -> Vec<Picture> {
    let picture = |theme: &str, size: &str, name: &str, rest: &[&str]| {
        let folder = root().join("themes").join(theme).display().to_string();
        let arguments = [&[folder.as_str(), "--no-fonts", "--size", size], rest].concat();
        let arguments = arguments.into_iter().map(str::to_owned).collect();
        Picture { name: format!("{theme}/{name}.png"), arguments }
    };
    let mut pictures = Vec::new();
    for theme in THEMES {
        for (size, scale) in SIZES {
            for moment in MOMENTS {
                let rest = ["--scale", scale, "--moment", moment];
                pictures.push(picture(theme, size, &format!("{size}-{moment}"), &rest));
            }
        }
        // What none of the others has.
        let rest = ["--monitors", "2", "--notice", "--moment", "prompt"];
        pictures.push(picture(theme, "1366x768", "two-monitors", &rest));
    }
    pictures
}

pub fn run(update: bool) -> Result<()> {
    cargo(&["build", "-p", "mrrp-preview"])?;
    let golden = root().join("tests/golden");
    let fresh = target_dir().join("golden");
    let folder = if update { &golden } else { &fresh };
    if folder.exists() {
        fs::remove_dir_all(folder).with_context(|| format!("emptying {}", folder.display()))?;
    }
    let pictures = pictures();
    let next = AtomicUsize::new(0);
    let work = || -> Result<Vec<String>> {
        let mut different = Vec::new();
        while let Some(picture) = pictures.get(next.fetch_add(1, Ordering::Relaxed)) {
            let file = folder.join(&picture.name);
            render(picture, &file).with_context(|| picture.name.clone())?;
            if !update && let Some(difference) = compare(&golden.join(&picture.name), &file)? {
                different.push(format!("{}: {difference}", picture.name));
            }
        }
        Ok(different)
    };
    let workers = thread::available_parallelism().map_or(1, usize::from);
    let mut different = thread::scope(|scope| {
        let workers: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        workers.into_iter().map(|worker| worker.join().expect("no worker panics")).collect::<Result<Vec<_>>>()
    })?
    .concat();
    if update {
        eprintln!("xtask: wrote {} pictures to {}", pictures.len(), folder.display());
        return Ok(());
    }
    different.sort();
    if !different.is_empty() {
        different.iter().for_each(|difference| eprintln!("xtask: {difference}"));
        bail!(
            "{} of {} pictures are not as they were. The new ones are in {}. If they are right: cargo xtask golden --update",
            different.len(),
            pictures.len(),
            fresh.display()
        );
    }
    eprintln!("xtask: all {} pictures are as they were", pictures.len());
    Ok(())
}

fn render(picture: &Picture, file: &Path) -> Result<()> {
    fs::create_dir_all(file.parent().expect("it is in a theme's folder"))?;
    let preview = target_dir().join("debug/mrrp-preview");
    let output = Command::new(preview).args(&picture.arguments).arg("--screenshot").arg(file).output()?;
    // A theme that loads with a complaint is not one to bundle.
    if !output.status.success() || !output.stderr.is_empty() {
        bail!("mrrp-preview: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

/// What is different, if anything is.
fn compare(golden: &PathBuf, fresh: &PathBuf) -> Result<Option<String>> {
    if !golden.exists() {
        return Ok(Some("there is no such picture yet".to_owned()));
    }
    let open = |path: &PathBuf| Ok::<_, anyhow::Error>(image::open(path).context("reading a picture")?.into_rgb8());
    Ok(difference(&open(golden)?, &open(fresh)?))
}

fn difference(golden: &RgbImage, fresh: &RgbImage) -> Option<String> {
    if golden.dimensions() != fresh.dimensions() {
        return Some(format!("it has {:?} pixels, not {:?}", fresh.dimensions(), golden.dimensions()));
    }
    let is_off = |(a, b): (&u8, &u8)| a.abs_diff(*b) > TOLERANCE;
    let pixels = golden.enumerate_pixels().zip(fresh.pixels());
    let mut off = pixels.filter(|((.., a), b)| a.0.iter().zip(&b.0).any(is_off)).map(|((x, y, _), _)| (x, y));
    let (x, y) = off.next()?;
    Some(format!("{} pixels are different, the first at {x}, {y}", off.count() + 1))
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;

    #[test]
    fn a_small_difference_is_none() {
        let golden = RgbImage::from_pixel(4, 4, Rgb([10, 10, 10]));
        let mut fresh = golden.clone();
        fresh.put_pixel(1, 2, Rgb([10, 14, 6]));
        assert_eq!(difference(&golden, &fresh), None);
        fresh.put_pixel(3, 2, Rgb([10, 15, 10]));
        fresh.put_pixel(0, 3, Rgb([0, 0, 0]));
        assert_eq!(difference(&golden, &fresh).unwrap(), "2 pixels are different, the first at 3, 2");
        assert!(difference(&golden, &RgbImage::new(4, 5)).is_some());
    }

    #[test]
    fn every_picture_has_a_name_of_its_own() {
        let mut names: Vec<_> = pictures().into_iter().map(|picture| picture.name).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!((count, names.len()), (32, 32));
    }
}
