//! `mrrp theme`, and what `mrrp check` says about a theme.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process;

use clap::Subcommand;
use mrrp_core::config::{
    Config, FOLDER, MAIN_FILE, Options, Problem, Renderer, Severity, THEMES, is_theme_name, with_theme,
};
use mrrp_theme::{DEFAULT, Described, Fonts, Images, Outside, Source, Theme, Windows, installed};

/// Shows themes on the desktop. A program of its own, since only it needs
/// to know about desktops.
const PREVIEW: &str = "mrrp-preview";

/// What a new theme begins with.
const TEMPLATE: [(&str, &str); 2] =
    [("theme.toml", include_str!("../template/theme.toml")), ("theme.slint", include_str!("../template/theme.slint"))];

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List the installed themes, with a star at the one in use
    List,
    /// Use a theme, from the next login screen on
    ///
    /// Changes the `theme` line in /etc/mrrp/mrrp.toml and nothing else. A
    /// theme that is broken is refused.
    Apply {
        /// The name of an installed theme
        name: String,
    },
    /// Show what [theme_options] in mrrp.toml can set, and what it is now
    Options {
        /// The name of an installed theme, or a theme's folder [default: the one in use]
        theme: Option<String>,
    },
    /// Start a theme of your own
    New {
        /// Its name, for a theme in /etc/mrrp/themes, or a folder to create
        theme: String,
    },
    /// Open a theme in a window, and again whenever one of its files changes
    Preview {
        /// The name of an installed theme, or a theme's folder
        theme: String,
        /// Passed on to mrrp-preview: see `mrrp-preview --help`
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<OsString>,
    },
}

/// Does it, and returns what to print.
pub fn run(command: Command) -> Result<String, String> {
    match command {
        Command::List => Ok(list(&installed(), &Config::load().0.greeter.theme)),
        Command::Apply { name } => apply(&name),
        Command::Options { theme } => {
            let config = Config::load().0;
            let source = Source::named(theme.as_ref().unwrap_or(&config.greeter.theme))?;
            // What is set is for the theme in use.
            let is_in_use = Source::find(&config.greeter.theme).is_ok_and(|used| used.folder() == source.folder());
            let options = if is_in_use { config.theme_options } else { Options::new() };
            let windows = prepare()?;
            let (described, problems) = try_out(source, &options, &windows).map_err(|problems| lines(&problems))?;
            Ok(table(&described) + &errors(&problems))
        }
        Command::New { theme } => {
            let folder = if theme.contains('/') {
                PathBuf::from(&theme)
            } else if is_theme_name(&theme) {
                Path::new(THEMES[0]).join(&theme)
            } else {
                return Err(format!("{theme:?} cannot be the name of a theme"));
            };
            create(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            Ok(format!("Wrote a theme to {}.\nTo see it: mrrp theme preview {theme}\n", folder.display()))
        }
        Command::Preview { theme, arguments } => Err(preview(&theme, &arguments)),
    }
}

/// What is wrong with the theme that is in use. `file` is where it is named.
pub fn check(config: &Config, file: &Path) -> Vec<Problem> {
    let error = |message| vec![Problem { file: file.to_owned(), place: None, severity: Severity::Error, message }];
    let source = match Source::find(&config.greeter.theme) {
        Ok(source) => source,
        Err(e) => return error(format!("greeter.theme: {e}")),
    };
    let windows = match prepare() {
        Ok(windows) => windows,
        Err(e) => return error(format!("the theme cannot be checked: {e}")),
    };
    let mut limits = source.limits();
    if config.greeter.renderer == Renderer::Gpu {
        let message = "greeter.renderer: this Mrrp draws every theme with the CPU".to_owned();
        limits.push(Problem { file: file.to_owned(), place: None, severity: Severity::Warning, message });
    }
    let found = match try_out(source, &config.theme_options, &windows) {
        Ok((_, problems)) | Err(problems) => problems,
    };
    found.into_iter().chain(limits).collect()
}

/// What themes need before there can be one. To be called once.
fn prepare() -> Result<Windows, String> {
    Fonts::built_in().install().map_err(|e| e.to_string())?;
    Windows::install().map_err(|e| e.to_string())
}

/// Loads a theme as the login screen does, with nothing to see. Returns its
/// options and what is wrong with it, or only that if it cannot be used.
fn try_out(
    source: Source,
    options: &Options,
    windows: &Windows,
) -> Result<(Vec<Described>, Vec<Problem>), Vec<Problem>> {
    let file = source.entry();
    let theme = Theme::load(source, options, Images::new(Outside::open(options), None))?;
    let described = theme
        .options(windows)
        .map_err(|e| vec![Problem { file, place: None, severity: Severity::Error, message: e.to_string() }])?;
    Ok((described, theme.problems()))
}

fn lines(problems: &[Problem]) -> String {
    problems.iter().map(Problem::in_full).collect::<Vec<_>>().join("\n")
}

/// Those that are not only warnings, below something else.
fn errors(problems: &[Problem]) -> String {
    let errors: Vec<Problem> = problems.iter().filter(|p| p.severity == Severity::Error).cloned().collect();
    if errors.is_empty() { String::new() } else { format!("\n{}\n", lines(&errors)) }
}

fn list(themes: &[Source], used: &str) -> String {
    let width = themes.iter().map(|theme| theme.name().chars().count()).max().unwrap_or_default();
    let mut text = String::new();
    for theme in themes {
        let star = if theme.name() == used { '*' } else { ' ' };
        let place = theme.folder().map_or_else(|| "built in".to_owned(), |folder| folder.display().to_string());
        text += &format!("{star} {:width$}  {place}\n", theme.name());
    }
    if !themes.iter().any(|theme| theme.name() == used) {
        text += &format!("\nmrrp.toml asks for {used}, which is not there, so the login screen uses {DEFAULT}.\n");
    }
    text
}

fn table(options: &[Described]) -> String {
    if options.is_empty() {
        return "This theme has no options.\n".to_owned();
    }
    let longest = |text: fn(&Described) -> &str| options.iter().map(|o| text(o).chars().count()).max().unwrap_or(0);
    let (name, kind) = (longest(|option| &option.name), longest(|option| option.kind));
    options
        .iter()
        .map(|option| {
            let line = format!("{:name$}  {:kind$}  {}", option.name, option.kind, option.value);
            line.trim_end().to_owned() + "\n"
        })
        .collect()
}

fn apply(name: &str) -> Result<String, String> {
    let (config, _) = Config::load();
    let source = Source::find(name)?;
    let windows = prepare()?;
    let (_, problems) = try_out(source, &config.theme_options, &windows)
        .map_err(|problems| format!("the theme {name} is broken, so nothing has changed\n{}", lines(&problems)))?;
    let file = Path::new(FOLDER).join(MAIN_FILE);
    let is_new = change(&file, name)?;
    let used = Config::load().0.greeter.theme;
    if used != name {
        let fragments = Path::new(FOLDER).join("conf.d");
        return Err(format!("{} says {name} now, but a file in {} says {used}", file.display(), fragments.display()));
    }
    let what = if is_new { "The next login screen uses" } else { "The login screen already uses" };
    Ok(format!("{what} the theme {name}.\n{}", errors(&problems)))
}

/// Names the theme in `mrrp.toml`. Returns whether that was needed.
fn change(file: &Path, name: &str) -> Result<bool, String> {
    let failed = |e: io::Error| format!("{}: {e}", file.display());
    // Where a link goes, not the link itself.
    let target = match fs::canonicalize(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => file.to_owned(),
        target => target.map_err(failed)?,
    };
    let old = match fs::read_to_string(&target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        text => Some(text.map_err(failed)?),
    };
    let text = old.as_deref().unwrap_or("version = 1\n");
    let new = with_theme(text, name)
        .ok_or_else(|| format!("{} has a mistake, so nothing has changed. See `mrrp check`", file.display()))?;
    if old.as_ref() == Some(&new) {
        return Ok(false);
    }
    replace(&target, &new).map_err(failed)?;
    Ok(true)
}

/// Writes a file so that nobody ever sees half of it. It belongs to whom it
/// belonged before.
fn replace(file: &Path, text: &str) -> io::Result<()> {
    let mut beside = file.as_os_str().to_owned();
    beside.push(format!(".{}", process::id()));
    let beside = PathBuf::from(beside);
    let write = || {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut new = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&beside)?;
        if let Ok(old) = fs::metadata(file) {
            fchown(&new, Some(old.uid()), Some(old.gid()))?;
            new.set_permissions(fs::Permissions::from_mode(old.mode() & 0o7777))?;
        }
        new.write_all(text.as_bytes())?;
        new.sync_all()?;
        fs::rename(&beside, file)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&beside);
    }
    result
}

/// Writes the template to a folder that is not there yet.
fn create(folder: &Path) -> io::Result<()> {
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(folder)?;
    for (name, text) in TEMPLATE {
        File::create_new(folder.join(name))?.write_all(text.as_bytes())?;
    }
    Ok(())
}

/// Becomes the program that shows themes. Returns only if that fails.
fn preview(theme: &str, arguments: &[OsString]) -> String {
    let beside = std::env::current_exe().ok().map(|program| program.with_file_name(PREVIEW));
    let program = beside.filter(|program| program.is_file()).unwrap_or_else(|| PREVIEW.into());
    // Options may come first or last, but this is no option.
    let e = process::Command::new(&program).args(arguments).arg("--").arg(theme).exec();
    match e.kind() {
        io::ErrorKind::NotFound => format!("{PREVIEW}, which shows themes on the desktop, is not installed"),
        _ => format!("{}: {e}", program.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that is gone after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("mrrp-cli-{name}-{}", process::id()));
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_new_theme_works_until_there_is_a_mistake_in_it() {
        let folder = Folder::new("new");
        let theme = folder.0.join("themes/mine");
        create(&theme).unwrap();
        assert!(create(&theme).is_err(), "it must not replace what is there");

        let source = Source::at(&theme);
        assert_eq!(source.limits(), []);
        let windows = prepare().unwrap();
        let (options, problems) = try_out(source, &Options::new(), &windows).unwrap();
        assert_eq!(problems, []);
        let text = table(&options);
        assert_eq!(text, "accent     a colour              \"#89b4fa\"\nwallpaper  the path of an image  \"\"\n");

        let file = theme.join("theme.slint");
        let text = fs::read_to_string(&file).unwrap().replace("Style.base = ", "Style.bass = ");
        fs::write(&file, text).unwrap();
        let problems = try_out(Source::at(&theme), &Options::new(), &windows).unwrap_err();
        assert!(lines(&problems).contains("theme.slint:18:15: error: "), "{}", lines(&problems));
    }

    #[test]
    fn a_theme_that_is_not_there_is_an_error() {
        let mut config = Config::default();
        config.greeter.theme = "no-such-theme".to_owned();
        let text = lines(&check(&config, Path::new("/etc/mrrp/mrrp.toml")));
        assert!(text.starts_with("/etc/mrrp/mrrp.toml: error: greeter.theme: there is no theme called "), "{text}");
    }

    #[test]
    fn only_the_theme_changes() {
        let folder = Folder::new("change");
        let (file, link) = (folder.0.join("real.toml"), folder.0.join("mrrp.toml"));
        let text = "# mine\n[greeter]\ntheme = 'a' # the best\npower = []\n";
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink("real.toml", &link).unwrap();

        assert_eq!(change(&link, "b"), Ok(true));
        assert_eq!(change(&link, "b"), Ok(false));
        assert_eq!(fs::read_to_string(&file).unwrap(), text.replace("'a'", "\"b\""));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o640);
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2, "nothing is left behind");

        fs::write(&file, "[greeter\n").unwrap();
        assert!(change(&link, "c").unwrap_err().contains("has a mistake"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "[greeter\n");
    }

    #[test]
    fn a_configuration_that_is_not_there_is_written() {
        let folder = Folder::new("first");
        let file = folder.0.join("mrrp.toml");
        assert_eq!(change(&file, "x"), Ok(true));
        assert_eq!(fs::read_to_string(&file).unwrap(), "version = 1\n\n[greeter]\ntheme = \"x\"\n");
    }

    #[test]
    fn the_list_marks_what_is_in_use() {
        let themes = [Source::built_in(), Source::at(Path::new("/usr/share/mrrp/themes/side-panel"))];
        let text = list(&themes, "side-panel");
        assert_eq!(text, "  default     built in\n* side-panel  /usr/share/mrrp/themes/side-panel\n");
        assert!(list(&themes, "gone").ends_with("so the login screen uses default.\n"));
    }
}
