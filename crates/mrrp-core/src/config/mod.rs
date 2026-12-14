//! `mrrp.toml` (docs/configuration.md).
//!
//! Every setting has a default that is built in, and a file only changes
//! what it names. Whatever is wrong with a file is reported with its line
//! and column, costs no more than the setting it is about, and never keeps
//! anyone from logging in.

mod options;
mod reader;
mod theme;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::Spanned;
use toml::de::DeValue;

pub use options::{Loose, Options, Setting, from_argument, normalised};
use reader::{Mistake, Section, Value, Word};
pub use reader::{Place, Problem, Severity, nearest, summary};
pub use theme::{Fit, Recipe, THEME_FILE, THEMES, ThemeFile, is_theme_name, with_theme};

use crate::session::{Session, SessionId};

/// Where the administrator's files are.
pub const FOLDER: &str = "/etc/mrrp";

/// The file that people edit, and the folder with fragments that are read
/// after it.
pub const MAIN_FILE: &str = "mrrp.toml";
const FRAGMENTS: &str = "conf.d";

/// The format that this Mrrp reads.
const VERSION: u32 = 1;

/// Everything that can be set. `packaging/mrrp.toml` says what each does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub greeter: Greeter,
    pub theme_options: Options,
    pub display: Display,
    pub cursor: Cursor,
    pub input: Input,
    pub clock: Clock,
    pub users: Users,
    pub sessions: Sessions,
    pub autologin: Autologin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeter {
    pub theme: String,
    pub renderer: Renderer,
    pub power: Vec<PowerAction>,
    /// In seconds.
    pub idle_exit: u32,
    pub command: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    /// What the theme asks for.
    Auto,
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerAction {
    Suspend,
    Hibernate,
    Restart,
    PowerOff,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    pub scale: Scale,
    /// The one with the login form.
    pub primary: Monitor,
    /// In seconds. 0 for never.
    pub blank_after: u32,
    /// By the name of the connector, such as `HDMI-A-1`.
    pub outputs: BTreeMap<String, Output>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Monitor {
    Auto,
    /// By the name of its connector, such as `eDP-1`.
    This(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    Auto,
    Fixed(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub mode: Option<Mode>,
    /// None: as [`Display::scale`].
    pub scale: Option<Scale>,
    pub enabled: bool,
}

/// `2560x1440@144`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// In Hz. None: the highest there is.
    pub refresh: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub theme: String,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub layouts: Layouts,
    pub numlock: Numlock,
    pub repeat: Repeat,
    pub tap_to_click: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layouts {
    /// What `localectl` has set.
    System,
    /// Such as `us` or `fr:latin9`.
    These(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numlock {
    Keep,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    /// In milliseconds.
    pub delay: u32,
    /// Per second.
    pub rate: u32,
}

/// Formats as in `strftime(3)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clock {
    pub time: String,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Users {
    pub min_uid: u32,
    pub max_uid: u32,
    pub hide: Vec<String>,
    pub hide_shells: Vec<PathBuf>,
    pub list: UserList,
    pub remember: bool,
    pub allow_root: bool,
    /// What works at the same time as the password.
    pub beside_password: Vec<Method>,
}

/// A way to prove who one is, such as `fingerprint`. Each has a PAM service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Method(String);

impl Method {
    const LONGEST: usize = 32;

    /// These services of Mrrp's let anybody in. They are for root to start.
    const NO_METHODS: [&str; 2] = ["greeter", "autologin"];

    /// Its file in `/etc/pam.d`.
    pub fn service(&self) -> String {
        format!("mrrp-{}", self.0)
    }
}

impl TryFrom<String> for Method {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        match () {
            () if Self::NO_METHODS.contains(&name.as_str()) => Err("that would let in anybody, without any proof"),
            () if name.is_empty() || name.len() > Self::LONGEST || !name.chars().all(is_plain) => {
                Err("expected a name of a-z, 0-9 and \"-\"")
            }
            () => Ok(Self(name)),
        }
    }
}

impl From<Method> for String {
    fn from(method: Method) -> Self {
        method.0
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserList {
    /// If there are only a few.
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sessions {
    pub default: DefaultSession,
    pub hide: Vec<SessionId>,
    pub environment: Environment,
    pub reuse: bool,
    /// In seconds.
    pub start_timeout: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultSession {
    /// The one that the user had last.
    Last,
    This(SessionId),
}

/// What a session's variables come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Environment {
    /// The files that the user's shell reads at a login.
    LoginShell,
    /// `/etc/profile` and `~/.profile`, read by `sh`.
    Profile,
    /// Nothing but what Mrrp and PAM set.
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Autologin {
    /// None: nobody logs in without a password.
    pub user: Option<String>,
    /// None: the same as if the user had chosen nothing.
    pub session: Option<SessionId>,
    /// After a logout too.
    pub again: bool,
}

impl Default for Greeter {
    fn default() -> Self {
        Self {
            theme: "default".to_owned(),
            renderer: Renderer::Auto,
            power: vec![PowerAction::Suspend, PowerAction::Restart, PowerAction::PowerOff],
            idle_exit: 30,
            command: None,
        }
    }
}

impl Default for Display {
    fn default() -> Self {
        Self { scale: Scale::Auto, primary: Monitor::Auto, blank_after: 300, outputs: BTreeMap::new() }
    }
}

impl Default for Output {
    fn default() -> Self {
        Self { mode: None, scale: None, enabled: true }
    }
}

impl Default for Cursor {
    fn default() -> Self {
        Self { theme: "default".to_owned(), size: 24 }
    }
}

impl Default for Input {
    fn default() -> Self {
        Self {
            layouts: Layouts::System,
            numlock: Numlock::Keep,
            repeat: Repeat { delay: 400, rate: 30 },
            tap_to_click: true,
        }
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self { time: "%H:%M".to_owned(), date: "%A %-d %B".to_owned() }
    }
}

impl Default for Users {
    fn default() -> Self {
        Self {
            min_uid: 1000,
            // The last one that systemd-homed gives to a person.
            max_uid: 60513,
            hide: Vec::new(),
            hide_shells: vec!["/usr/bin/nologin".into(), "/usr/bin/false".into()],
            list: UserList::Auto,
            remember: true,
            allow_root: false,
            beside_password: Vec::new(),
        }
    }
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            default: DefaultSession::Last,
            hide: Vec::new(),
            environment: Environment::LoginShell,
            reuse: true,
            start_timeout: 30,
        }
    }
}

impl Config {
    /// Reads the files in [`FOLDER`]. Those that are not there change nothing.
    pub fn load() -> (Self, Vec<Problem>) {
        Self::load_from(Path::new(FOLDER))
    }

    fn load_from(folder: &Path) -> (Self, Vec<Problem>) {
        let mut config = Self::default();
        let mut problems = Vec::new();
        let (fragments, unreadable) = fragments(&folder.join(FRAGMENTS));
        problems.extend(unreadable);
        for file in std::iter::once(folder.join(MAIN_FILE)).chain(fragments) {
            match fs::read_to_string(&file) {
                Ok(text) => problems.extend(config.apply(&file, &text)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => problems.push(unusable(&file, &e)),
            }
        }
        (config, problems)
    }

    /// Reads one file on top of the defaults.
    pub fn load_file(file: &Path) -> (Self, Vec<Problem>) {
        let mut config = Self::default();
        let problems = match fs::read_to_string(file) {
            Ok(text) => config.apply(file, &text),
            Err(e) => vec![unusable(file, &e)],
        };
        (config, problems)
    }

    /// Changes what `text`, the contents of `file`, sets.
    pub fn apply(&mut self, file: &Path, text: &str) -> Vec<Problem> {
        reader::read_file(file, text, |root| self.read(root))
    }

    fn read(&mut self, root: &mut Section<'_>) {
        root.read("version", &mut Version);
        root.section("greeter", |s| {
            s.read("theme", &mut self.greeter.theme);
            s.read("renderer", &mut self.greeter.renderer);
            s.read("power", &mut self.greeter.power);
            s.read("idle_exit", &mut self.greeter.idle_exit);
            s.read("command", &mut self.greeter.command);
        });
        // The theme says which ones there are.
        root.options("theme_options", &mut self.theme_options);
        root.section("display", |s| {
            s.read("scale", &mut self.display.scale);
            s.read("primary", &mut self.display.primary);
            s.read("blank_after", &mut self.display.blank_after);
            s.sections("output", |name, s| {
                let output = self.display.outputs.entry(name.to_owned()).or_default();
                s.read("mode", &mut output.mode);
                s.read("scale", &mut output.scale);
                s.read("enabled", &mut output.enabled);
            });
        });
        root.section("cursor", |s| {
            s.read("theme", &mut self.cursor.theme);
            s.read("size", &mut self.cursor.size);
        });
        root.section("input", |s| {
            s.read("layouts", &mut self.input.layouts);
            s.read("numlock", &mut self.input.numlock);
            s.section("repeat", |s| {
                s.read("delay", &mut self.input.repeat.delay);
                s.read("rate", &mut self.input.repeat.rate);
            });
            s.read("tap_to_click", &mut self.input.tap_to_click);
        });
        root.section("clock", |s| {
            s.read("time", &mut self.clock.time);
            s.read("date", &mut self.clock.date);
        });
        root.section("users", |s| {
            s.read("min_uid", &mut self.users.min_uid);
            s.read("max_uid", &mut self.users.max_uid);
            s.read("hide", &mut self.users.hide);
            s.read("hide_shells", &mut self.users.hide_shells);
            s.read("list", &mut self.users.list);
            s.read("remember", &mut self.users.remember);
            s.read("allow_root", &mut self.users.allow_root);
            s.read("beside_password", &mut self.users.beside_password);
        });
        root.section("sessions", |s| {
            s.read("default", &mut self.sessions.default);
            s.read("hide", &mut self.sessions.hide);
            s.read("environment", &mut self.sessions.environment);
            s.read("reuse", &mut self.sessions.reuse);
            s.read("start_timeout", &mut self.sessions.start_timeout);
        });
        root.section("autologin", |s| {
            s.read("user", &mut self.autologin.user);
            s.read("session", &mut self.autologin.session);
            s.read("again", &mut self.autologin.again);
        });
    }
}

impl Sessions {
    /// Whether the login screen offers a session. The others can still be
    /// named in the configuration, if they can be started at all.
    pub fn includes(&self, session: &Session) -> bool {
        session.listed && !self.hide.contains(&session.id)
    }
}

/// A text as it is written in a TOML file.
pub fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The fragments in the order of their names. An editor's backups and other
/// files are none.
fn fragments(folder: &Path) -> (Vec<PathBuf>, Option<Problem>) {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(e) => return (Vec::new(), Some(unusable(folder, &e))),
    };
    let is_fragment = |file: &PathBuf| {
        let hidden = file.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
        !hidden && file.extension().is_some_and(|extension| extension == "toml")
    };
    let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(is_fragment).collect();
    files.sort();
    (files, None)
}

fn unusable(file: &Path, e: &io::Error) -> Problem {
    Problem {
        file: file.to_owned(),
        place: None,
        severity: Severity::Error,
        message: format!("the file cannot be read: {e}"),
    }
}

impl Word for Renderer {
    const ALL: &'static [(&'static str, Self)] = &[("auto", Self::Auto), ("cpu", Self::Cpu), ("gpu", Self::Gpu)];
}

impl Word for PowerAction {
    const ALL: &'static [(&'static str, Self)] = &[
        ("suspend", Self::Suspend),
        ("hibernate", Self::Hibernate),
        ("restart", Self::Restart),
        ("power-off", Self::PowerOff),
    ];
}

impl Word for Numlock {
    const ALL: &'static [(&'static str, Self)] = &[("keep", Self::Keep), ("on", Self::On), ("off", Self::Off)];
}

impl Word for UserList {
    const ALL: &'static [(&'static str, Self)] =
        &[("auto", Self::Auto), ("always", Self::Always), ("never", Self::Never)];
}

impl Word for Environment {
    const ALL: &'static [(&'static str, Self)] =
        &[("login-shell", Self::LoginShell), ("profile", Self::Profile), ("clean", Self::Clean)];
}

/// Holds nothing: there is only one that can be read.
struct Version;

impl Value for Version {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match u32::read(value)? {
            VERSION => Ok(Self),
            other => Err(Mistake::new(value, format!("this Mrrp reads version {VERSION}, not {other}"))),
        }
    }
}

impl Value for Scale {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        const WANTED: &str = "\"auto\" or a number from 0.5 to 4";
        let number = match value.get_ref() {
            DeValue::String(word) if word == "auto" => return Ok(Self::Auto),
            DeValue::Integer(number) if number.radix() == 10 => number.as_str().parse::<f32>().ok(),
            DeValue::Float(number) => number.as_str().parse().ok(),
            _ => return Err(Mistake::kind(value, WANTED)),
        };
        // Not a number is in no range.
        let number = number.filter(|number| (0.5..=4.0).contains(number));
        number.map(Self::Fixed).ok_or_else(|| Mistake::new(value, format!("expected {WANTED}")))
    }
}

impl Value for Monitor {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let name = String::read(value)?;
        Ok(if name == "auto" { Self::Auto } else { Self::This(name) })
    }
}

impl Value for Mode {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let text = String::read(value)?;
        let parse = || {
            let (size, refresh) = match text.split_once('@') {
                Some((size, refresh)) => {
                    let refresh = refresh.trim_end_matches("Hz").parse::<f32>().ok()?;
                    (size, Some(refresh).filter(|hz| (1.0..=1000.0).contains(hz)).map(Some)?)
                }
                None => (text.as_str(), None),
            };
            let (width, height) = size.split_once('x')?;
            let pixels = |text: &str| text.parse().ok().filter(|pixels| (1..=32768).contains(pixels));
            Some(Self { width: pixels(width)?, height: pixels(height)?, refresh })
        };
        parse().ok_or_else(|| Mistake::new(value, format!("expected a mode such as \"1920x1080@60\", not {text:?}")))
    }
}

impl Value for Layouts {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match value.get_ref() {
            DeValue::String(word) if word == "system" => Ok(Self::System),
            DeValue::Array(list) if !list.is_empty() => Value::read(value).map(Self::These),
            _ => Err(Mistake::new(value, "expected \"system\" or a list of layouts such as [\"us\", \"fr:latin9\"]")),
        }
    }
}

impl Value for PathBuf {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        String::read(value).map(Self::from)
    }
}

impl Value for SessionId {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let id = String::read(value)?;
        Self::try_from(id.clone()).map_err(|_| Mistake::new(value, format!("{id:?} cannot be the id of a session")))
    }
}

impl Value for Method {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let name = String::read(value)?;
        Self::try_from(name.clone()).map_err(|why| Mistake::new(value, format!("{name:?}: {why}")))
    }
}

impl Value for DefaultSession {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match value.get_ref().as_str() {
            Some("@last") => Ok(Self::Last),
            Some(word) if word.starts_with('@') => {
                Err(Mistake::new(value, format!("expected \"@last\" or the id of a session, not {word:?}")))
            }
            _ => SessionId::read(value).map(Self::This),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Config, Vec<String>) {
        let mut config = Config::default();
        let problems = config.apply(Path::new("/etc/mrrp/mrrp.toml"), text);
        (config, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn the_worst_problem_is_shown() {
        let mut config = Config::default();
        assert_eq!(summary(&[]), None);
        let problems = config.apply(Path::new("/etc/mrrp/mrrp.toml"), "[users]\nhidden = []\nmin_uid = \"x\"\n");
        let line = summary(&problems).unwrap();
        assert!(line.starts_with("mrrp.toml:3:11 ") && line.contains("and 1 more"), "{line}");
        assert!(!summary(&problems[..1]).unwrap().contains("more"));
    }

    fn session(id: &str) -> SessionId {
        SessionId::try_from(id.to_owned()).unwrap()
    }

    /// Nothing in it is as it is by default. Without `..`, so that whoever
    /// adds a setting has to add it here and, for the test below to pass, to
    /// the documentation.
    fn another_config() -> Config {
        Config {
            greeter: Greeter { theme: "x".into(), renderer: Renderer::Gpu, power: vec![], idle_exit: 1, command: None },
            // The theme has the defaults of these.
            theme_options: Options::new(),
            display: Display {
                scale: Scale::Fixed(2.0),
                primary: Monitor::This("x".into()),
                blank_after: 1,
                outputs: BTreeMap::new(),
            },
            cursor: Cursor { theme: "x".into(), size: 1 },
            input: Input {
                layouts: Layouts::These(vec!["x".into()]),
                numlock: Numlock::On,
                repeat: Repeat { delay: 1, rate: 1 },
                tap_to_click: false,
            },
            clock: Clock { time: "x".into(), date: "x".into() },
            users: Users {
                min_uid: 1,
                max_uid: 1,
                hide: vec!["x".into()],
                hide_shells: vec![],
                list: UserList::Never,
                remember: false,
                allow_root: true,
                beside_password: vec![Method("x".into())],
            },
            sessions: Sessions {
                default: DefaultSession::This(session("x")),
                hide: vec![session("x")],
                environment: Environment::Clean,
                reuse: false,
                start_timeout: 1,
            },
            autologin: Autologin { user: None, session: None, again: true },
        }
    }

    #[test]
    fn the_documented_defaults_are_the_real_ones() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/mrrp.toml");
        let text = fs::read_to_string(file).unwrap();
        let mut config = another_config();
        assert_eq!(config.apply(Path::new(file), &text), []);
        assert_eq!(config, Config::default());

        // What is commented out because it has no default is right too.
        let text: String = text.lines().map(|line| format!("{}\n", line.strip_prefix("# ").unwrap_or(line))).collect();
        let examples = text.lines().filter(|line| line.starts_with('[') || line.contains(" = "));
        let (config, problems) = read(&examples.collect::<Vec<_>>().join("\n"));
        assert_eq!(problems, [""; 0]);
        assert_eq!(config.autologin.user.as_deref(), Some("alice"));
        assert_eq!(config.autologin.session, Some(session("mango")));
        assert!(config.greeter.command.is_some());
        assert_eq!(config.theme_options.len(), 2);
        assert_eq!(config.display.outputs.len(), 1);
    }

    #[test]
    fn a_method_is_never_one_that_lets_in_anybody() {
        let methods = |name: &str| {
            let (config, problems) = read(&format!("[users]\nbeside_password = [\"{name}\"]\n"));
            assert_eq!(config.users.beside_password.is_empty(), !problems.is_empty(), "{problems:?}");
            config.users.beside_password.iter().map(Method::service).collect::<Vec<_>>()
        };
        assert_eq!(methods("fingerprint"), ["mrrp-fingerprint"]);
        for wrong in ["autologin", "greeter", "", "../x", "Smart card"] {
            assert_eq!(methods(wrong), [""; 0], "{wrong:?}");
        }
    }

    #[test]
    fn a_wrong_value_costs_only_itself() {
        let (config, problems) = read(concat!(
            "[users]\nmin_uid = \"1000\"\nmax_uid = 2000\nlist = \"sometimes\"\n",
            "hide = [\"alice\", 7]\nremember = false\n",
            "[sessions]\ndefault = \"@first\"\nstart_timeout = -1\nhide = [\"../x\"]\nreuse = false\n",
        ));
        assert_eq!(
            problems,
            [
                "mrrp.toml:2:11 users.min_uid: expected a whole number, not a string",
                "mrrp.toml:5:18 users.hide: expected a string, not a number",
                "mrrp.toml:4:8 users.list: expected \"auto\", \"always\" or \"never\", not \"sometimes\"",
                "mrrp.toml:8:11 sessions.default: expected \"@last\" or the id of a session, not \"@first\"",
                "mrrp.toml:10:9 sessions.hide: \"../x\" cannot be the id of a session",
                "mrrp.toml:9:17 sessions.start_timeout: expected a whole number from 0 to 4294967295, not -1",
            ]
        );
        let users = Users { max_uid: 2000, remember: false, ..Users::default() };
        let sessions = Sessions { reuse: false, ..Sessions::default() };
        assert_eq!(config, Config { users, sessions, ..Config::default() });
    }

    #[test]
    fn unknown_settings_are_pointed_out() {
        let (config, problems) = read("[greeter]\nthemes = \"x\"\n[sesions]\n[users]\nshoe_size = 43\n");
        assert_eq!(
            problems,
            [
                "mrrp.toml:2:1 there is no setting called greeter.themes, did you mean theme?",
                "mrrp.toml:5:1 there is no setting called users.shoe_size",
                "mrrp.toml:3:2 there is no setting called sesions, did you mean sessions?",
            ]
        );
        assert_eq!(config, Config::default());
    }

    #[test]
    fn broken_toml_changes_nothing() {
        let (config, problems) = read("[users]\nremember = false\nlist = \n");
        assert_eq!(config, Config::default());
        assert!(problems[0].starts_with("mrrp.toml:3:"), "{problems:?}");
        let (_, problems) = read("[users]\nremember = false\nremember = true\n");
        assert!(problems[0].starts_with("mrrp.toml:3:1 "), "{problems:?}");
    }

    #[test]
    fn tables_where_there_should_be_none_and_the_other_way_round() {
        let (_, problems) = read("users = 1\ntheme_options = 2\n[greeter.theme]\n[display]\noutput.DP-1 = true\n");
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems.contains(&"mrrp.toml:5:15 display.output.DP-1: expected a table, not true or false".into()));
        assert!(problems.contains(&"mrrp.toml:1:9 users: expected a table, not a number".into()));
    }

    #[test]
    fn displays() {
        let (config, problems) = read(concat!(
            "[display]\nscale = 1.5\nprimary = \"eDP-1\"\n[display.output.HDMI-A-1]\nmode = \"2560x1440@144\"\n",
            "scale = 1\n[display.output.DP-2]\nenabled = false\n",
        ));
        assert_eq!(problems, [""; 0]);
        assert_eq!(config.display.scale, Scale::Fixed(1.5));
        assert_eq!(config.display.primary, Monitor::This("eDP-1".into()));
        let mode = Mode { width: 2560, height: 1440, refresh: Some(144.0) };
        let hdmi = Output { mode: Some(mode), scale: Some(Scale::Fixed(1.0)), enabled: true };
        assert_eq!(config.display.outputs["HDMI-A-1"], hdmi);
        assert!(!config.display.outputs["DP-2"].enabled);
        for wrong in ["scale = 0", "scale = nan", "scale = true", "output.X.mode = \"big\"", "output.X.mode = \"0x1\""]
        {
            assert_eq!(read(&format!("[display]\n{wrong}")).1.len(), 1, "{wrong}");
        }
    }

    #[test]
    fn later_files_win_key_by_key() {
        let folder = std::env::temp_dir().join(format!("mrrp-config-{}", std::process::id()));
        let fragments = folder.join(FRAGMENTS);
        fs::create_dir_all(&fragments).unwrap();
        fs::write(folder.join(MAIN_FILE), "[users]\nhide = [\"a\", \"b\"]\nmin_uid = 500\n").unwrap();
        fs::write(fragments.join("20-b.toml"), "[users]\nhide = [\"c\"]\n").unwrap();
        fs::write(fragments.join("10-a.toml"), "[users]\nhide = [\"d\"]\nmax_uid = 600\n").unwrap();
        fs::write(fragments.join("30-c.toml"), "[users\nmin_uid = 1").unwrap();
        fs::write(fragments.join("40-d.toml~"), "[users]\nmin_uid = 2").unwrap();
        fs::write(fragments.join(".50-e.toml"), "[users]\nmin_uid = 3").unwrap();
        let (config, problems) = Config::load_from(&folder);
        fs::remove_dir_all(&folder).unwrap();
        let users = Users { min_uid: 500, max_uid: 600, hide: vec!["c".into()], ..Users::default() };
        assert_eq!(config.users, users);
        assert!(problems.iter().all(|problem| problem.file.ends_with("30-c.toml")), "{problems:?}");
        assert!(!problems.is_empty());
        assert_eq!(Config::load_from(&folder), (Config::default(), vec![]));
    }

    proptest::proptest! {
        #[test]
        fn nothing_makes_it_panic(text in "[\\[\\]a-c\\.= \"'#\\n0-9é]{0,60}") {
            read(&text);
        }
    }
}
