//! `[theme_options]`, and `[defaults]` in a theme's own file: values whose
//! meaning only the theme knows (docs/themes.md, "Options").

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use toml::Spanned;
use toml::de::DeValue;

use super::reader::{Mistake, Place, Problem, Section, Severity};

/// What has been set, by the name of the option. The last file wins, option
/// by option.
pub type Options = BTreeMap<String, Setting>;

/// One option, and where it has been set: whether it fits can only be said
/// when the theme is there.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub value: Loose,
    pub file: PathBuf,
    pub name_at: Place,
    pub value_at: Place,
}

/// A value of any type that TOML and themes have in common.
#[derive(Debug, Clone, PartialEq)]
pub enum Loose {
    Text(String),
    Number(f64),
    Truth(bool),
    List(Vec<Self>),
    Table(BTreeMap<String, Self>),
}

impl Setting {
    /// There is no such option, or nothing to be done with it.
    pub fn unknown(&self, message: String) -> Problem {
        self.problem(Severity::Warning, self.name_at, message)
    }

    /// The value cannot be used.
    pub fn wrong(&self, message: String) -> Problem {
        self.problem(Severity::Error, self.value_at, message)
    }

    fn problem(&self, severity: Severity, place: Place, message: String) -> Problem {
        Problem { file: self.file.clone(), place: Some(place), severity, message }
    }
}

impl Loose {
    /// For messages: "a string".
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "a string",
            Self::Number(_) => "a number",
            Self::Truth(_) => "true or false",
            Self::List(_) => "a list",
            Self::Table(_) => "a table",
        }
    }

    /// Every text in it, however deep. One of them may be the name of a file.
    pub fn texts(&self) -> Vec<&str> {
        match self {
            Self::Text(text) => vec![text],
            Self::Number(_) | Self::Truth(_) => Vec::new(),
            Self::List(items) => items.iter().flat_map(Self::texts).collect(),
            Self::Table(fields) => fields.values().flat_map(Self::texts).collect(),
        }
    }

    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let too_big = |_| Mistake::new(value, "this number is too big");
        Ok(match value.get_ref() {
            DeValue::String(text) => Self::Text(text.to_string()),
            DeValue::Integer(number) => {
                let number = i64::from_str_radix(number.as_str(), number.radix()).map_err(too_big)?;
                Self::Number(number as f64)
            }
            DeValue::Float(number) => {
                let number: Option<f64> = number.as_str().parse().ok().filter(|number: &f64| number.is_finite());
                Self::Number(number.ok_or_else(|| Mistake::new(value, "this is no number that a theme could use"))?)
            }
            DeValue::Boolean(truth) => Self::Truth(*truth),
            DeValue::Datetime(_) => return Err(Mistake::new(value, "themes know no dates, write it as a string")),
            DeValue::Array(items) => Self::List(items.iter().map(Self::read).collect::<Result<_, Mistake>>()?),
            DeValue::Table(fields) => {
                let fields = fields.iter().map(|(name, value)| Ok((normalised(name.get_ref()), Self::read(value)?)));
                Self::Table(fields.collect::<Result<_, Mistake>>()?)
            }
        })
    }
}

/// Slint takes `show_clock` and `show-clock` for the same name.
pub fn normalised(name: &str) -> String {
    name.replace('_', "-")
}

impl Section<'_> {
    /// Reads a table whose keys somebody else knows.
    pub(super) fn options(&mut self, key: &'static str, into: &mut Options) {
        self.entries(key, |section, name, value| {
            let setting = Setting {
                value: Loose::read(value)?,
                file: section.file().to_owned(),
                name_at: section.place(name.span()),
                value_at: section.place(value.span()),
            };
            into.insert(normalised(name.get_ref()), setting);
            Ok(())
        });
    }
}

/// Options that were typed somewhere else than in a file: `name=value`, with
/// the value as in TOML. A word without quotes is a string as well.
pub fn from_argument(argument: &str) -> Result<(String, Setting), String> {
    let (name, value) = argument.split_once('=').ok_or_else(|| format!("expected name=value, not {argument:?}"))?;
    let read = |value: &str| {
        let mut options = Options::new();
        let text = format!("option = {value}\n");
        let file = Path::new("command line");
        let wrapped = format!("[options]\n{text}");
        let problems = super::reader::read_file(file, &wrapped, |root| root.options("options", &mut options));
        options.remove("option").filter(|_| problems.is_empty())
    };
    let setting = read(value).or_else(|| read(&super::quoted(value)));
    setting.map(|setting| (normalised(name.trim()), setting)).ok_or_else(|| format!("{value:?} is no value"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn read(text: &str) -> (Options, Vec<String>) {
        let mut config = Config::default();
        let problems = config.apply(Path::new("mrrp.toml"), text);
        (config.theme_options, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn every_type_keeps_its_place() {
        let (options, problems) = read(concat!(
            "[theme_options]\naccent = \"#cba6f7\"\nshow_clock = true\npanel = 0x10\nspeed = 1.5\n",
            "links = [{ label = \"x\", at_end = false }]\n",
        ));
        assert_eq!(problems, [""; 0]);
        assert_eq!(options["accent"].value, Loose::Text("#cba6f7".into()));
        assert_eq!(options["accent"].wrong("no".into()).to_string(), "mrrp.toml:2:10 no");
        assert_eq!(options["show-clock"].value, Loose::Truth(true));
        assert_eq!(options["show-clock"].unknown("no".into()).to_string(), "mrrp.toml:3:1 no");
        assert_eq!(options["panel"].value, Loose::Number(16.0));
        assert_eq!(options["speed"].value, Loose::Number(1.5));
        let link = [("label".to_owned(), Loose::Text("x".into())), ("at-end".to_owned(), Loose::Truth(false))];
        assert_eq!(options["links"].value, Loose::List(vec![Loose::Table(link.into())]));
        assert_eq!(options["links"].value.texts(), ["x"]);
    }

    #[test]
    fn what_no_theme_could_use_costs_only_itself() {
        let (options, problems) = read("[theme_options]\na = 2026-12-14\nb = nan\nc = 1\n");
        assert_eq!(options.keys().collect::<Vec<_>>(), ["c"]);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].starts_with("mrrp.toml:2:5 theme_options.a: themes know no dates"), "{problems:?}");
    }

    #[test]
    fn later_files_win_whichever_way_the_name_is_written() {
        let mut config = Config::default();
        config.apply(Path::new("a.toml"), "[theme_options]\nshow-clock = true\naccent = \"red\"\n");
        config.apply(Path::new("b.toml"), "[theme_options]\nshow_clock = false\n");
        assert_eq!(config.theme_options.len(), 2);
        assert_eq!(config.theme_options["show-clock"].value, Loose::Truth(false));
        assert_eq!(config.theme_options["show-clock"].file, Path::new("b.toml"));
    }

    #[test]
    fn arguments_need_no_quotes() {
        let value = |argument: &str| from_argument(argument).map(|(name, setting)| (name, setting.value));
        assert_eq!(value("accent=#ff0000"), Ok(("accent".into(), Loose::Text("#ff0000".into()))));
        assert_eq!(value("show_clock=false"), Ok(("show-clock".into(), Loose::Truth(false))));
        assert_eq!(value("panel=12"), Ok(("panel".into(), Loose::Number(12.0))));
        assert_eq!(value("name=\"12\""), Ok(("name".into(), Loose::Text("12".into()))));
        assert_eq!(value("name=two words"), Ok(("name".into(), Loose::Text("two words".into()))));
        assert!(value("name").is_err());
    }
}
