//! Shows a theme in a desktop window, or writes a picture of it to a file
//! (docs/themes.md, "Previewing").
//!
//! It is drawn by the login screen's own code into monitors that exist only
//! here, so a theme looks the same at every size and scale, whatever the
//! desktop's are.

#![forbid(unsafe_code)]

mod desktop;
mod made_up;
mod stage;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use mrrp_core::config::{Options, Problem, Severity, from_argument};
use mrrp_core::session::Locale;
use mrrp_theme::{Fonts, Monitor, Source, Windows};

use made_up::{MadeUp, Moment, Play};
use stage::Stage;

/// Shows a Mrrp theme in a window, and again whenever one of its files
/// changes. Log in with any password: "wrong" is refused.
#[derive(Debug, Parser)]
#[command(version, after_help = desktop::KEYS)]
struct Arguments {
    /// The name of an installed theme, or a theme's folder
    #[arg(default_value = mrrp_theme::DEFAULT)]
    theme: String,
    /// Set an option of the theme, as [theme_options] in mrrp.toml does
    #[arg(short, long = "option", value_name = "NAME=VALUE", value_parser = from_argument_boxed)]
    options: Vec<(String, Box<mrrp_core::config::Setting>)>,
    /// People, sessions and questions to show, as a TOML file
    #[arg(long, value_name = "FILE")]
    data: Option<PathBuf>,
    /// Size of a monitor in pixels
    #[arg(long, value_name = "WIDTHxHEIGHT", default_value = "1920x1080", value_parser = size)]
    size: (u32, u32),
    /// How many pixels are one of the theme's own
    #[arg(long, default_value_t = 1.0, value_parser = scale)]
    scale: f32,
    /// How many monitors there are
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
    monitors: u8,
    /// Show it in another language, such as fr, as far as it is translated
    #[arg(long, value_name = "NAME")]
    language: Option<String>,
    /// What the login screen is in the middle of
    #[arg(long, value_enum, default_value_t = Moment::Prompt)]
    moment: Moment,
    /// Show a notice, as for a broken mrrp.toml
    #[arg(long)]
    notice: bool,
    /// Use only the font that is part of Mrrp, as if no other was installed
    #[arg(long)]
    no_fonts: bool,
    /// A picture as the boot splash would leave it, for a theme that starts
    /// from Mrrp.splash: a PNG, stretched to the monitor
    #[arg(long, value_name = "FILE")]
    splash: Option<PathBuf>,
    /// Write one picture to this PNG file, without opening a window
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,
}

fn from_argument_boxed(text: &str) -> Result<(String, Box<mrrp_core::config::Setting>), String> {
    from_argument(text).map(|(name, setting)| (name, Box::new(setting)))
}

fn size(text: &str) -> Result<(u32, u32), String> {
    let side = |text: &str| text.parse().ok().filter(|side| (100..=8192).contains(side));
    let sides = text.split_once('x').and_then(|(width, height)| Some((side(width)?, side(height)?)));
    sides.ok_or_else(|| "expected something like 1920x1080".to_owned())
}

fn scale(text: &str) -> Result<f32, String> {
    let scale = text.parse().ok().filter(|scale| (0.5..=4.0).contains(scale));
    scale.ok_or_else(|| "expected a number from 0.5 to 4".to_owned())
}

/// Says what is wrong with a theme. Returns whether any of it is an error.
fn report(problems: &[Problem]) -> bool {
    problems.iter().for_each(|problem| eprintln!("{problem}"));
    problems.iter().any(|problem| problem.severity == Severity::Error)
}

/// One picture, after every animation has come to its end.
/// A PNG as the boot splash's last picture, stretched to the monitor, as
/// Mlem would leave one of that size.
fn splash(file: &Path, monitor: Monitor) -> Result<slint::Image, String> {
    let picture = image::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let picture =
        picture.resize_exact(monitor.width, monitor.height, image::imageops::FilterType::Triangle).into_rgb8();
    let buffer = slint::SharedPixelBuffer::clone_from_slice(picture.as_raw(), monitor.width, monitor.height);
    Ok(slint::Image::from_rgb8(buffer))
}

fn screenshot(mut stage: Stage, play: &mut Play, windows: &Windows, file: &Path) -> Result<bool, String> {
    windows.stop_time(Duration::ZERO);
    let is_broken = report(&stage.load().map_err(|e| e.to_string())?);
    if let Some(notice) = stage.notice.take() {
        play.view_mut().notice = notice;
    }
    // Some animations only start when another one has ended.
    for seconds in 0..=10 {
        windows.stop_time(Duration::from_secs(seconds));
        stage.draw(play.view());
    }
    stage.save(file)?;
    Ok(!is_broken)
}

fn run(arguments: Arguments) -> Result<bool, String> {
    let language = arguments.language.as_deref().map(Locale::from_name).unwrap_or_default();
    let source = Source::named(&arguments.theme)?.speaking(&language);
    let options: Options = arguments.options.into_iter().map(|(name, setting)| (name, *setting)).collect();
    let mut play = Play::new(MadeUp::load(arguments.data.as_deref())?, source.words());
    play.go_to(arguments.moment);
    if arguments.notice {
        play.toggle_notice();
    }
    let fonts = if arguments.no_fonts { Fonts::built_in() } else { Fonts::find() };
    fonts.install().map_err(|e| e.to_string())?;
    let windows = Windows::install().map_err(|e| e.to_string())?;
    let monitor = Monitor { width: arguments.size.0, height: arguments.size.1, scale: arguments.scale };
    let mut stage = Stage::new(windows.clone(), &source, language, options, monitor, arguments.monitors.into());
    if let Some(file) = &arguments.splash {
        stage.splash = Some(splash(file, monitor)?);
    }
    match &arguments.screenshot {
        Some(file) => screenshot(stage, &mut play, &windows, file),
        None => desktop::show(stage, play, arguments.data).map(|()| true),
    }
}

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("mrrp-preview: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_manual_has_every_option() {
        let page = include_str!("../../../packaging/man/mrrp-preview.1").replace('\\', "");
        for argument in Arguments::command().get_arguments().filter_map(clap::Arg::get_long) {
            assert!(page.contains(&format!("--{argument}")), "the manual does not have --{argument}");
        }
    }

    #[test]
    fn the_arguments_are_consistent() {
        Arguments::command().debug_assert();
        assert_eq!((size("3840x2160"), size("1920"), size("1x1").is_ok()), (Ok((3840, 2160)), size("x"), false));
        assert_eq!((scale("1.5"), scale("NaN").is_ok()), (Ok(1.5), false));
    }
}
