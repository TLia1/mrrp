//! `theme.toml`, the part of a theme that is no Slint code, and where themes
//! are (docs/DESIGN.md, "Theme folder").

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use toml::Spanned;
use toml::de::{DeTable, DeValue};

use super::options::normalised;
use super::reader::{Mistake, Value, Word, read_file};
use super::{Options, Problem, Renderer, quoted, unusable};

/// Where themes are: those of the administrator win over those of packages.
pub const THEMES: [&str; 2] = ["/etc/mrrp/themes", "/usr/share/mrrp/themes"];

/// In the folder of every theme.
pub const THEME_FILE: &str = "theme.toml";

/// The version of `@mrrp` that this Mrrp has.
const API: u32 = 1;

/// What a theme says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeFile {
    /// For people. The folder's name is the one that counts.
    pub name: Option<String>,
    /// The edition of Slint's language that it is written in.
    pub edition: (u32, u32),
    /// The file that has the `Greeter`.
    pub entry: String,
    pub renderer: Renderer,
    /// Options that are set unless `mrrp.toml` sets them.
    pub defaults: Options,
    /// What to make of pictures before the theme gets them, by the name of
    /// the option.
    pub images: BTreeMap<String, Recipe>,
}

/// How to prepare a picture. Done once for each size of monitor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recipe {
    /// The option that names the picture. None: the one that gets it.
    pub from: Option<String>,
    /// None: it keeps its size, unless `size` says something else.
    pub fit: Option<Fit>,
    /// The length of the sides of a square, in logical pixels.
    pub size: Option<u32>,
    /// In logical pixels, like `drop-shadow-blur`.
    pub blur: u32,
}

/// What to do if the monitor has another shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Nothing stays empty, and something is cut off.
    Cover,
    /// Nothing is cut off, and something stays empty.
    Contain,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self {
            name: None,
            edition: (1, 19),
            entry: "theme.slint".to_owned(),
            renderer: Renderer::Cpu,
            defaults: Options::new(),
            images: BTreeMap::new(),
        }
    }
}

impl ThemeFile {
    /// Reads it from a theme's folder. One that is not there is like an empty
    /// one.
    pub fn load(folder: &Path) -> (Self, Vec<Problem>) {
        let file = folder.join(THEME_FILE);
        match fs::read_to_string(&file) {
            Ok(text) => Self::read(&file, &text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Self::default(), Vec::new()),
            Err(e) => (Self::default(), vec![unusable(&file, &e)]),
        }
    }

    pub fn read(file: &Path, text: &str) -> (Self, Vec<Problem>) {
        let mut theme = Self::default();
        let problems = read_file(file, text, |root| {
            root.section("theme", |s| {
                s.read("name", &mut theme.name);
                s.read("api", &mut Api);
                let mut edition = Edition(theme.edition);
                s.read("slint", &mut edition);
                theme.edition = edition.0;
                s.read("entry", &mut theme.entry);
                s.read("renderer", &mut theme.renderer);
            });
            root.options("defaults", &mut theme.defaults);
            root.sections("images", |name, s| {
                let recipe = theme.images.entry(normalised(name)).or_default();
                s.read("from", &mut recipe.from);
                recipe.from = recipe.from.take().map(|name| normalised(&name));
                s.read("fit", &mut recipe.fit);
                s.read("size", &mut recipe.size);
                s.read("blur", &mut recipe.blur);
            });
        });
        (theme, problems)
    }
}

/// Whether a theme can be called that: it is the name of a folder.
pub fn is_theme_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\0'])
}

/// The text of `mrrp.toml` with another theme, and nothing else changed.
/// None if the text is no TOML, or has something else where the theme goes.
pub fn with_theme(text: &str, name: &str) -> Option<String> {
    let table = DeTable::parse(text).ok()?;
    let find = |table: &DeTable<'_>, key: &str| {
        table.iter().find(|(name, _)| name.get_ref() == key).map(|(name, value)| (name.span(), value.span()))
    };
    let line = format!("theme = {}\n", quoted(name));
    let Some((header, _)) = find(table.get_ref(), "greeter") else {
        // In front of everything that would make it a part of something else.
        let gap = if text.is_empty() || text.ends_with("\n\n") { "" } else { "\n" };
        let end = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        return Some(format!("{text}{end}{gap}[greeter]\n{line}"));
    };
    let greeter = table.get_ref().get("greeter")?.get_ref().as_table()?;
    let mut text = text.to_owned();
    if let Some((_, value)) = find(greeter, "theme") {
        text.replace_range(value, &quoted(name));
        return Some(text);
    }
    // Below `[greeter]`, if that is how it is written.
    let start = text[..header.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[start..].find('\n').map(|at| start + at + 1);
    if !text[start..header.start].trim().starts_with('[') {
        return None;
    }
    match end {
        Some(end) => text.insert_str(end, &line),
        None => text.push_str(&format!("\n{line}")),
    }
    // `[greeter.something]` is another table.
    let is_right = DeTable::parse(&text).is_ok_and(|table| {
        let greeter = table.get_ref().get("greeter").and_then(|greeter| greeter.get_ref().as_table());
        greeter.and_then(|greeter| greeter.get("theme")?.get_ref().as_str()) == Some(name)
    });
    is_right.then_some(text)
}

impl Word for Fit {
    const ALL: &'static [(&'static str, Self)] = &[("cover", Self::Cover), ("contain", Self::Contain)];
}

/// Holds nothing: there is only one that can be read.
struct Api;

impl Value for Api {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match u32::read(value)? {
            API => Ok(Self),
            other => Err(Mistake::new(value, format!("this Mrrp has version {API} of @mrrp, not {other}"))),
        }
    }
}

struct Edition((u32, u32));

impl Value for Edition {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let text = String::read(value)?;
        let parse = || {
            let (major, minor) = text.split_once('.')?;
            Some(Self((major.parse().ok()?, minor.parse().ok()?)))
        };
        let newest = ThemeFile::default().edition;
        match parse() {
            None => Err(Mistake::new(value, format!("expected an edition such as \"1.19\", not {text:?}"))),
            Some(Self(edition)) if edition > newest => {
                Err(Mistake::new(value, format!("this Mrrp knows Slint up to {}.{}, not {text}", newest.0, newest.1)))
            }
            Some(edition) => Ok(edition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Loose;

    fn read(text: &str) -> (ThemeFile, Vec<String>) {
        let (theme, problems) = ThemeFile::read(Path::new("/t/theme.toml"), text);
        (theme, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn the_whole_file() {
        let (theme, problems) = read(concat!(
            "[theme]\nname = \"Side Panel\"\napi = 1\nslint = \"1.18\"\nentry = \"panel.slint\"\nrenderer = \"cpu\"\n",
            "[defaults]\nwallpaper = \"wallpaper.png\"\n",
            "[images]\nwallpaper = { fit = \"cover\" }\n",
            "wallpaper_blurred = { from = \"wallpaper\", fit = \"cover\", blur = 32 }\navatar = { size = 96 }\n",
        ));
        assert_eq!(problems, [""; 0]);
        assert_eq!((theme.name.as_deref(), theme.edition), (Some("Side Panel"), (1, 18)));
        assert_eq!((theme.entry.as_str(), theme.renderer), ("panel.slint", Renderer::Cpu));
        assert_eq!(theme.defaults["wallpaper"].value, Loose::Text("wallpaper.png".into()));
        let cover = Recipe { fit: Some(Fit::Cover), ..Recipe::default() };
        assert_eq!(theme.images["wallpaper"], cover);
        let blurred = Recipe { from: Some("wallpaper".into()), blur: 32, ..cover };
        assert_eq!(theme.images["wallpaper-blurred"], blurred);
        assert_eq!(theme.images["avatar"].size, Some(96));
    }

    #[test]
    fn a_theme_for_another_mrrp_is_pointed_out() {
        let (theme, problems) = read("[theme]\napi = 2\nslint = \"1.99\"\n[images]\na = { fit = \"stretch\" }\n");
        assert_eq!(theme.edition, (1, 19));
        assert_eq!(
            problems,
            [
                "theme.toml:2:7 theme.api: this Mrrp has version 1 of @mrrp, not 2",
                "theme.toml:3:9 theme.slint: this Mrrp knows Slint up to 1.19, not 1.99",
                "theme.toml:5:13 images.a.fit: expected \"cover\" or \"contain\", not \"stretch\"",
            ]
        );
        assert_eq!(read("").0, ThemeFile::default());
    }

    #[test]
    fn names_are_no_paths() {
        assert!(is_theme_name("side-panel"));
        for wrong in ["", ".", "..", "../x", "/etc", "a/b", ".hidden"] {
            assert!(!is_theme_name(wrong), "{wrong}");
        }
    }

    #[test]
    fn only_the_theme_changes() {
        let apply = |text| with_theme(text, "x").unwrap();
        assert_eq!(apply(""), "[greeter]\ntheme = \"x\"\n");
        assert_eq!(apply("version = 1"), "version = 1\n\n[greeter]\ntheme = \"x\"\n");
        assert_eq!(
            apply("# mine\n[greeter]\ntheme   = 'old'   # nice\npower = []\n[users]\n"),
            "# mine\n[greeter]\ntheme   = \"x\"   # nice\npower = []\n[users]\n"
        );
        assert_eq!(apply("[greeter] # a\npower = []\n"), "[greeter] # a\ntheme = \"x\"\npower = []\n");
        assert_eq!(apply("[greeter]"), "[greeter]\ntheme = \"x\"\n");
        assert_eq!(apply("greeter.theme = \"a\"\n"), "greeter.theme = \"x\"\n");
        assert_eq!(apply("greeter = { theme = \"a\" }\n"), "greeter = { theme = \"x\" }\n");
        // Here, a person has to look.
        for odd in ["greeter = { power = [] }", "greeter.power = []", "greeter = 1", "[greeter"] {
            assert_eq!(with_theme(odd, "x"), None, "{odd}");
        }
    }
}
