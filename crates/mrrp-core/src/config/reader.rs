//! From TOML text to typed values. Whatever is wrong becomes a [`Problem`]
//! with its place in the file, and reading goes on.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// Something in a configuration file that will not do what was meant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: PathBuf,
    /// None if it concerns the file as a whole.
    pub place: Option<Place>,
    pub severity: Severity,
    pub message: String,
}

/// Where in a file, counted from 1. The column counts characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Nothing is lost, but something in the file has no effect.
    Warning,
    /// A value, or a whole file, is not used.
    Error,
}

/// Short enough for a line on the login screen: `mrrp.toml:12:9 expected a string`.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.file.file_name().unwrap_or(self.file.as_os_str());
        write!(f, "{}", name.display())?;
        match self.place {
            Some(Place { line, column }) => write!(f, ":{line}:{column} {}", self.message),
            None => write!(f, ": {}", self.message),
        }
    }
}

impl Problem {
    /// With the whole path, as compilers do it, so that editors can follow it.
    pub fn in_full(&self) -> String {
        let severity = match self.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        let place = self.place.map(|Place { line, column }| format!(":{line}:{column}")).unwrap_or_default();
        format!("{}{place}: {severity}: {}", self.file.display(), self.message)
    }
}

/// The worst of what is wrong, in one line. None if nothing is.
pub fn summary(problems: &[Problem]) -> Option<String> {
    let worst = problems.iter().find(|problem| problem.severity == Severity::Error).or(problems.first())?;
    Some(match problems.len() - 1 {
        0 => worst.to_string(),
        more => format!("{worst} (and {more} more, see \"mrrp check\")"),
    })
}

/// One file that is being read.
pub(super) struct Source<'a> {
    pub file: &'a Path,
    pub text: &'a str,
}

impl Source<'_> {
    pub fn problem(&self, severity: Severity, span: Option<Range<usize>>, message: String) -> Problem {
        let place = span.map(|span| place(self.text, span.start));
        Problem { file: self.file.to_owned(), place, severity, message }
    }
}

fn place(text: &str, offset: usize) -> Place {
    let before = &text[..text.floor_char_boundary(offset)];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    Place { line, column }
}

/// Reads a whole file. With an error in the TOML itself nothing of it is used.
pub(super) fn read_file(file: &Path, text: &str, read: impl FnOnce(&mut Section<'_>)) -> Vec<Problem> {
    let source = Source { file, text };
    let (table, errors) = DeTable::parse_recoverable(text);
    if !errors.is_empty() {
        let problem = |e: &toml::de::Error| {
            // Some of them span lines.
            let message = e.message().lines().collect::<Vec<_>>().join(", ");
            source.problem(Severity::Error, Some(e.span().unwrap_or_default()), message)
        };
        return errors.iter().map(problem).collect();
    }
    let mut problems = Vec::new();
    Section::read_all(&source, String::new(), table.get_ref(), &mut problems, read);
    problems
}

/// A table whose keys are read one by one. Each key that is asked for is one
/// that exists, so there is no second list of them to forget.
pub(super) struct Section<'a> {
    source: &'a Source<'a>,
    /// `users.`, for messages. Empty at the top.
    prefix: String,
    table: &'a DeTable<'a>,
    known: Vec<&'static str>,
    problems: &'a mut Vec<Problem>,
}

impl<'a> Section<'a> {
    fn read_all(
        source: &'a Source<'a>,
        prefix: String,
        table: &'a DeTable<'a>,
        problems: &'a mut Vec<Problem>,
        read: impl FnOnce(&mut Section<'a>),
    ) {
        let mut section = Section { source, prefix, table, known: Vec::new(), problems };
        read(&mut section);
        section.report_unknown();
    }

    /// Puts the value of `key` into `into`, if there is one and it is right.
    pub fn read<T: Value>(&mut self, key: &'static str, into: &mut T) {
        if let Some(value) = self.look_up(key) {
            match T::read(value) {
                Ok(value) => *into = value,
                Err(mistake) => self.report(key, mistake),
            }
        }
    }

    /// Reads the table `key`, if there is one.
    pub fn section(&mut self, key: &'static str, read: impl FnOnce(&mut Section<'_>)) {
        if let Some(value) = self.look_up(key) {
            match table(value) {
                Ok(table) => {
                    let prefix = format!("{}{key}.", self.prefix);
                    Section::read_all(self.source, prefix, table, self.problems, read);
                }
                Err(mistake) => self.report(key, mistake),
            }
        }
    }

    /// Reads every table in the table `key`, whose names are the user's.
    pub fn sections(&mut self, key: &'static str, mut read: impl FnMut(&str, &mut Section<'_>)) {
        let Some(value) = self.look_up(key) else { return };
        let tables = match table(value) {
            Ok(tables) => tables,
            Err(mistake) => return self.report(key, mistake),
        };
        for (name, value) in tables {
            let name = name.get_ref();
            let prefix = format!("{}{key}.{name}.", self.prefix);
            match table(value) {
                Ok(table) => Section::read_all(self.source, prefix, table, self.problems, |section| {
                    read(name, section);
                }),
                Err(mistake) => self.report(&format!("{key}.{name}"), mistake),
            }
        }
    }

    /// Goes through the table `key`, whose names and values somebody else
    /// knows.
    pub fn entries(
        &mut self,
        key: &'static str,
        mut read: impl FnMut(&Self, &Spanned<Cow<'_, str>>, &Spanned<DeValue<'_>>) -> Result<(), Mistake>,
    ) {
        let Some(value) = self.look_up(key) else { return };
        let entries = match table(value) {
            Ok(entries) => entries,
            Err(mistake) => return self.report(key, mistake),
        };
        for (name, value) in entries {
            if let Err(mistake) = read(self, name, value) {
                self.report(&format!("{key}.{}", name.get_ref()), mistake);
            }
        }
    }

    /// The file that is being read.
    pub fn file(&self) -> &Path {
        self.source.file
    }

    pub fn place(&self, span: Range<usize>) -> Place {
        place(self.source.text, span.start)
    }

    fn look_up(&mut self, key: &'static str) -> Option<&'a Spanned<DeValue<'a>>> {
        self.known.push(key);
        self.table.iter().find(|(name, _)| name.get_ref() == key).map(|(_, value)| value)
    }

    fn report(&mut self, key: &str, mistake: Mistake) {
        let message = format!("{}{key}: {}", self.prefix, mistake.text);
        self.problems.push(self.source.problem(Severity::Error, Some(mistake.span), message));
    }

    fn report_unknown(self) {
        for name in self.table.keys() {
            let key = name.get_ref();
            if self.known.iter().any(|known| known == key) {
                continue;
            }
            let mut message = format!("there is no setting called {}{key}", self.prefix);
            if let Some(nearest) = nearest(key, &self.known) {
                message.push_str(&format!(", did you mean {nearest}?"));
            }
            self.problems.push(self.source.problem(Severity::Warning, Some(name.span()), message));
        }
    }
}

/// Why a value cannot be used, and the part of it that is to blame.
pub(super) struct Mistake {
    span: Range<usize>,
    text: String,
}

impl Mistake {
    pub fn new(value: &Spanned<DeValue<'_>>, text: impl Into<String>) -> Self {
        Self { span: value.span(), text: text.into() }
    }

    /// A value of another type than `wanted`, such as "a string".
    pub fn kind(value: &Spanned<DeValue<'_>>, wanted: &str) -> Self {
        let found = match value.get_ref() {
            DeValue::String(_) => "a string",
            DeValue::Integer(_) | DeValue::Float(_) => "a number",
            DeValue::Boolean(_) => "true or false",
            DeValue::Datetime(_) => "a date",
            DeValue::Array(_) => "a list",
            DeValue::Table(_) => "a table",
        };
        Self::new(value, format!("expected {wanted}, not {found}"))
    }
}

/// What a setting can be.
pub(super) trait Value: Sized {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake>;
}

/// A value that is one of a few words.
pub(super) trait Word: Copy + 'static {
    const ALL: &'static [(&'static str, Self)];
}

impl<T: Word> Value for T {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let words: Vec<String> = T::ALL.iter().map(|(word, _)| format!("{word:?}")).collect();
        let found = value.get_ref().as_str().ok_or_else(|| Mistake::kind(value, &one_of(&words)))?;
        let word = T::ALL.iter().find(|(word, _)| *word == found);
        word.map(|&(_, meaning)| meaning)
            .ok_or_else(|| Mistake::new(value, format!("expected {}, not {found:?}", one_of(&words))))
    }
}

impl Value for String {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        value.get_ref().as_str().map(str::to_owned).ok_or_else(|| Mistake::kind(value, "a string"))
    }
}

impl Value for bool {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        value.get_ref().as_bool().ok_or_else(|| Mistake::kind(value, "true or false"))
    }
}

impl Value for u32 {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let number = value.get_ref().as_integer().ok_or_else(|| Mistake::kind(value, "a whole number"))?;
        Self::from_str_radix(number.as_str(), number.radix())
            .map_err(|_| Mistake::new(value, format!("expected a whole number from 0 to {}, not {number}", Self::MAX)))
    }
}

impl<T: Value> Value for Vec<T> {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let list = value.get_ref().as_array().ok_or_else(|| Mistake::kind(value, "a list"))?;
        list.iter().map(T::read).collect()
    }
}

impl<T: Value> Value for Option<T> {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        T::read(value).map(Some)
    }
}

fn table<'a, 'i>(value: &'a Spanned<DeValue<'i>>) -> Result<&'a DeTable<'i>, Mistake> {
    value.get_ref().as_table().ok_or_else(|| Mistake::kind(value, "a table"))
}

/// `a, b or c`.
fn one_of(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [word] => word.clone(),
        [words @ .., last] => format!("{} or {last}", words.join(", ")),
    }
}

/// The word that `typed` was probably meant to be.
pub fn nearest<'a>(typed: &str, words: &[&'a str]) -> Option<&'a str> {
    // One mistake in three letters: further off it is another word.
    let limit = (typed.chars().count() / 3).clamp(1, 3);
    words.iter().map(|word| (distance(typed, word), *word)).filter(|(d, _)| *d <= limit).min().map(|(_, word)| word)
}

/// How many letters to insert, remove, replace or swap with the next one.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = replaced.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_count_characters_from_1() {
        assert_eq!(place("ab\ncd", 0), Place { line: 1, column: 1 });
        assert_eq!(place("ab\ncd", 4), Place { line: 2, column: 2 });
        assert_eq!(place("é = é", 5), Place { line: 1, column: 5 });
        // Between the bytes of a character, and behind the end.
        assert_eq!(place("é", 1), Place { line: 1, column: 1 });
        assert_eq!(place("a\n", 99), Place { line: 2, column: 1 });
    }

    #[test]
    fn finds_what_was_meant() {
        let words = ["theme", "renderer", "power", "idle_exit", "command"];
        assert_eq!(nearest("themes", &words), Some("theme"));
        assert_eq!(nearest("tehme", &words), Some("theme"));
        assert_eq!(nearest("idle-exit", &words), Some("idle_exit"));
        assert_eq!(nearest("wallpaper", &words), None);
        assert_eq!(nearest("", &words), None);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("kitten", "sitting"), 3);
    }
}
