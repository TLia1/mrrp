//! What the login screen says in other languages (docs/themes.md,
//! "Translations").
//!
//! Translations are in `.po` files, as everywhere else, and are read as
//! text. Slint would want gettext's compiled ones, and one set of them for a
//! theme and Mrrp's own parts together. So this puts the translations into
//! the source instead, before Slint's compiler sees it: a login screen never
//! changes its language.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use mrrp_core::config::{Place, Problem, Severity};
use mrrp_core::session::Locale;

/// Mrrp's own translations, which every theme can use.
const OURS: [(&str, &str); 3] = [
    ("de", include_str!("../lang/de.po")),
    ("es", include_str!("../lang/es.po")),
    ("fr", include_str!("../lang/fr.po")),
];

/// The folder of a theme that has its translations, such as `fr.po`.
const FOLDER: &str = "lang";
const EXTENSION: &str = "po";

/// The translations into one language: the theme's, and Mrrp's for what the
/// theme says nothing about.
#[derive(Debug, Default)]
pub struct Words {
    catalogues: Vec<Catalogue>,
    problems: Vec<Problem>,
}

/// One file. Each translation has the text it is for, and maybe a context.
#[derive(Debug, Default, PartialEq)]
struct Catalogue {
    entries: HashMap<String, Vec<(Option<String>, String)>>,
}

impl Words {
    /// For a theme in `folder`, or for one that is built in.
    pub fn find(locale: &Locale, folder: Option<&Path>) -> Self {
        let mut words = Self::default();
        let theirs = folder.and_then(|folder| {
            let files = locale.tags().iter().map(|tag| folder.join(FOLDER).join(tag).with_extension(EXTENSION));
            files.into_iter().find_map(|file| Some((fs::read_to_string(&file).ok()?, file)))
        });
        if let Some((text, file)) = theirs {
            let (catalogue, problems) = Catalogue::read(&text, &file);
            words.catalogues.push(catalogue);
            words.problems = problems;
        }
        let ours = locale.tags().iter().find_map(|tag| OURS.iter().find(|(language, _)| language == tag));
        words.catalogues.extend(ours.map(|(_, text)| Catalogue::read(text, Path::new("mrrp")).0));
        words
    }

    /// What is wrong with the theme's file.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    fn look_up(&self, context: Option<&str>, text: &str) -> Option<&str> {
        self.catalogues.iter().find_map(|catalogue| catalogue.get(context, text))
    }

    /// The translation, or the text itself if there is none.
    pub fn text(&self, text: &str) -> String {
        self.look_up(None, text).unwrap_or(text).to_owned()
    }

    /// The same for a text with places for `values`, which are written `{}`.
    pub fn with(&self, text: &str, values: &[&str]) -> String {
        fill(self.look_up(None, text).unwrap_or(text), values)
    }

    /// For a text that somebody else has put together, such as the daemon.
    /// What it has in the place of a `{}` stays as it is, unless that is a
    /// text with a translation.
    pub fn message(&self, message: &str) -> String {
        if let Some(translation) = self.look_up(None, message) {
            return translation.to_owned();
        }
        // A reason inside of another text is one that may be known too.
        let known = |value: &str| self.text(value);
        let patterns = self.catalogues.iter().flat_map(|catalogue| catalogue.entries.iter());
        let found = patterns.filter_map(|(text, translations)| {
            let values: Vec<String> = values_in(message, text)?.into_iter().map(known).collect();
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            Some((text.len(), fill(&translations.first()?.1, &values)))
        });
        // The one that leaves least to chance, if there are several.
        let best = found.max_by_key(|(length, _)| *length);
        best.map_or_else(|| message.to_owned(), |(_, message)| message)
    }

    /// The text of a `.slint` file, with the translations in each `@tr()`.
    pub fn in_source(&self, source: &str) -> String {
        if self.catalogues.is_empty() {
            return source.to_owned();
        }
        let mut translated = String::with_capacity(source.len());
        let mut done = 0;
        for Tr { start, end, context, text } in find_tr(source) {
            if let Some(translation) = self.look_up(context.as_deref(), &text) {
                translated.push_str(&source[done..start]);
                translated.push_str(&literal(translation));
                done = end;
            }
        }
        translated.push_str(&source[done..]);
        translated
    }
}

/// What is wrong with any of the translations in a theme's folder.
pub(crate) fn problems_in(folder: &Path) -> Vec<Problem> {
    let mut files: Vec<_> =
        fs::read_dir(folder.join(FOLDER)).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.retain(|file| file.extension().is_some_and(|extension| extension == EXTENSION));
    files.sort();
    let read = |file: &std::path::PathBuf| match fs::read_to_string(file) {
        Ok(text) => Catalogue::read(&text, file).1,
        Err(e) => vec![problem(file, None, e.to_string())],
    };
    files.iter().flat_map(read).collect()
}

fn problem(file: &Path, line: Option<usize>, message: String) -> Problem {
    let place = line.map(|line| Place { line, column: 1 });
    Problem { file: file.to_owned(), place, severity: Severity::Warning, message }
}

/// An entry of a `.po` file while it is being read.
#[derive(Debug, Default)]
struct Entry {
    line: usize,
    context: Option<String>,
    text: Option<String>,
    /// It has several forms, which Mrrp does not choose from.
    is_plural: bool,
    translation: Option<String>,
    /// A program has guessed it, and nobody has looked at it yet.
    is_fuzzy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Context,
    Text,
    Translation,
    /// One that does not matter here.
    Other,
}

impl Catalogue {
    /// Whatever is wrong costs no more than the entry it is in.
    fn read(text: &str, file: &Path) -> (Self, Vec<Problem>) {
        let (mut catalogue, mut problems) = (Self::default(), Vec::new());
        let mut entry = Entry::default();
        let mut field = Field::Other;
        for (number, line) in text.lines().enumerate().map(|(index, line)| (index + 1, line.trim())) {
            let is_new = line.starts_with('#') || line.starts_with("msgctxt") || line.starts_with("msgid ");
            if is_new && (entry.translation.is_some() || entry.is_plural) {
                catalogue.add(std::mem::take(&mut entry), file, &mut problems);
            }
            if let Some(flags) = line.strip_prefix("#,") {
                entry.is_fuzzy |= flags.split(',').any(|flag| flag.trim() == "fuzzy");
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (word, rest) = line.split_at(line.find('"').unwrap_or(line.len()));
            field = match word.trim() {
                // It goes on.
                "" => field,
                "msgctxt" => Field::Context,
                "msgid" => Field::Text,
                "msgstr" => Field::Translation,
                word => {
                    entry.is_plural |= word == "msgid_plural" || word.starts_with("msgstr[");
                    Field::Other
                }
            };
            let Some(part) = unquoted(rest) else {
                problems.push(problem(file, Some(number), "expected a text in quotation marks".to_owned()));
                continue;
            };
            let target = match field {
                Field::Context => &mut entry.context,
                Field::Text => &mut entry.text,
                Field::Translation => &mut entry.translation,
                Field::Other => continue,
            };
            if target.is_none() && field == Field::Text {
                entry.line = number;
            }
            target.get_or_insert_default().push_str(&part);
        }
        catalogue.add(entry, file, &mut problems);
        (catalogue, problems)
    }

    fn add(&mut self, entry: Entry, file: &Path, problems: &mut Vec<Problem>) {
        let Entry { line, context, text: Some(text), is_plural: false, translation: Some(translation), is_fuzzy } =
            entry
        else {
            return;
        };
        // The first entry of a file is about the file.
        if is_fuzzy || translation.is_empty() || text.is_empty() {
            return;
        }
        if places(&text) != places(&translation) {
            let what = format!("the translation of {text:?} has other places for values");
            return problems.push(problem(file, Some(line), what));
        }
        self.entries.entry(text).or_default().push((context, translation));
    }

    /// Slint's tools give every text the name of its component as context,
    /// so without one in the source any will do.
    fn get(&self, context: Option<&str>, text: &str) -> Option<&str> {
        let entries = self.entries.get(text)?;
        let same = entries.iter().find(|(other, _)| other.as_deref() == context);
        let found = same.or_else(|| entries.first().filter(|_| context.is_none()));
        found.map(|(_, translation)| translation.as_str())
    }
}

/// A text between quotation marks, as C has it.
fn unquoted(text: &str) -> Option<String> {
    let inside = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut result = String::new();
    let mut chars = inside.chars();
    while let Some(c) = chars.next() {
        result.push(match c {
            '\\' => match chars.next()? {
                'n' => '\n',
                't' => '\t',
                c @ ('"' | '\\') => c,
                _ => return None,
            },
            '"' => return None,
            c => c,
        });
    }
    Some(result)
}

/// Which values a text has places for. `{}` is the next one, `{0}` the first,
/// and `{{` a brace. None if it cannot be filled in.
fn places(text: &str) -> Option<Vec<usize>> {
    let mut found = Vec::new();
    for piece in pieces(text) {
        if let Piece::Place(place) = piece {
            found.push(place?);
        }
    }
    found.sort_unstable();
    found.dedup();
    Some(found)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Piece<'a> {
    Text(&'a str),
    /// None if it makes no sense.
    Place(Option<usize>),
}

fn pieces(text: &str) -> impl Iterator<Item = Piece<'_>> {
    let (mut rest, mut next) = (text, 0);
    std::iter::from_fn(move || {
        let end = rest.find(['{', '}']).unwrap_or(rest.len());
        if end > 0 {
            let (piece, others) = rest.split_at(end);
            rest = others;
            return Some(Piece::Text(piece));
        }
        if rest.starts_with("{{") || rest.starts_with("}}") {
            let brace = &rest[..1];
            rest = &rest[2..];
            return Some(Piece::Text(brace));
        }
        let inside = rest.strip_prefix('{').and_then(|rest| rest.split_once('}'));
        let Some((inside, others)) = inside else {
            let is_over = rest.is_empty();
            rest = "";
            return (!is_over).then_some(Piece::Place(None));
        };
        rest = others;
        Some(Piece::Place(match inside {
            "" => {
                next += 1;
                Some(next - 1)
            }
            number => number.parse().ok(),
        }))
    })
}

fn fill(text: &str, values: &[&str]) -> String {
    let get = |piece| match piece {
        Piece::Text(text) => text,
        Piece::Place(place) => place.and_then(|place| values.get(place).copied()).unwrap_or_default(),
    };
    pieces(text).map(get).collect()
}

/// What `message` has in the places of `text`, if it is one that came out of
/// that. Texts without any place are none of this business.
fn values_in<'a>(message: &'a str, text: &str) -> Option<Vec<&'a str>> {
    let mut values = Vec::new();
    let mut rest = message;
    let mut pieces = pieces(text).peekable();
    while let Some(piece) = pieces.next() {
        match piece {
            Piece::Text(text) => rest = rest.strip_prefix(text)?,
            Piece::Place(_) => {
                let end = match pieces.peek() {
                    Some(Piece::Text(next)) => rest.find(next)?,
                    Some(Piece::Place(_)) => return None,
                    None => rest.len(),
                };
                let (value, others) = rest.split_at(end);
                values.push(value);
                rest = others;
            }
        }
    }
    (rest.is_empty() && !values.is_empty()).then_some(values)
}

/// An `@tr("text")` in the source, or an `@tr("context" => "text")`.
#[derive(Debug, PartialEq)]
struct Tr {
    /// Where the text is, with its quotation marks.
    start: usize,
    end: usize,
    context: Option<String>,
    text: String,
}

/// Finds them outside of comments and strings. A `\{}` in a string has code
/// in it, which may have strings in it. Those with a plural are left out.
fn find_tr(source: &str) -> Vec<Tr> {
    let mut found = Vec::new();
    // For each string that the code at hand is inside of, how many braces
    // are open there.
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        let end_of = |end: &str| rest.find(end).map_or(source.len(), |found| at + found + end.len());
        at = match c {
            '/' if rest.starts_with("//") => end_of("\n"),
            '/' if rest.starts_with("/*") => end_of("*/"),
            '"' => skip_string(source, at + 1, &mut open),
            '{' => {
                open.iter_mut().last().into_iter().for_each(|braces| *braces += 1);
                at + 1
            }
            '}' => match open.last_mut() {
                // The string goes on.
                Some(0) => {
                    open.pop();
                    skip_string(source, at + 1, &mut open)
                }
                Some(braces) => {
                    *braces -= 1;
                    at + 1
                }
                None => at + 1,
            },
            '@' => match parse_tr(source, at) {
                Some(tr) => {
                    let end = tr.end;
                    found.push(tr);
                    end
                }
                None => at + 1,
            },
            c => at + c.len_utf8(),
        };
    }
    found
}

/// Where the string ends that `at` is in, or the code in it begins.
fn skip_string(source: &str, mut at: usize, open: &mut Vec<usize>) -> usize {
    while let Some(c) = source[at..].chars().next() {
        at += c.len_utf8();
        match c {
            '"' => break,
            '\\' => {
                let next = source[at..].chars().next();
                at += next.map_or(0, char::len_utf8);
                if next == Some('{') {
                    open.push(0);
                    break;
                }
            }
            _ => {}
        }
    }
    at
}

fn parse_tr(source: &str, at: usize) -> Option<Tr> {
    let after = |at: usize, token: &str| {
        let rest = source.get(at..)?;
        let trimmed = rest.trim_start();
        trimmed.strip_prefix(token).map(|_| at + rest.len() - trimmed.len() + token.len())
    };
    let literal = |at: usize| {
        let start = after(at, "\"")? - 1;
        let end = skip_string(source, start + 1, &mut Vec::new());
        Some((start, end, unescaped(source.get(start + 1..end.checked_sub(1)?)?)?))
    };
    let at = after(after(at, "@tr")?, "(")?;
    let (start, end, text) = literal(at)?;
    let (start, end, context, text) = match after(end, "=>") {
        Some(at) => {
            let (start, end, real) = literal(at)?;
            (start, end, Some(text), real)
        }
        None => (start, end, None, text),
    };
    after(end, "|").is_none().then_some(Tr { start, end, context, text })
}

/// What a string in Slint's language means.
fn unescaped(text: &str) -> Option<String> {
    let mut result = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('\\') {
        result.push_str(before);
        let c = after.chars().next()?;
        rest = &after[c.len_utf8()..];
        match c {
            'n' => result.push('\n'),
            '"' | '\\' => result.push(c),
            'u' => {
                let (number, others) = rest.strip_prefix('{')?.split_once('}')?;
                result.push(char::from_u32(u32::from_str_radix(number, 16).ok()?)?);
                rest = others;
            }
            _ => return None,
        }
    }
    Some(result + rest)
}

/// A string in Slint's language. It stays on its line, so that the numbers
/// of the others stay right.
fn literal(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!("\"{text}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Words, Vec<String>) {
        let (catalogue, problems) = Catalogue::read(text, Path::new("x/fr.po"));
        let problems = problems.iter().map(ToString::to_string).collect();
        (Words { catalogues: vec![catalogue], problems: Vec::new() }, problems)
    }

    #[test]
    fn a_po_file_is_read() {
        let (words, problems) = read(concat!(
            "# Somebody\nmsgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\n",
            "#: theme.slint:3\nmsgctxt \"Footer\"\nmsgid \"Restart\"\nmsgstr \"Redémarrer\"\n\n",
            "msgid \"Two \"\n\"parts\"\nmsgstr \"\"\n\"Deux \\\"parties\\\"\\n\"\n\"ici\"\n",
            "#, fuzzy\nmsgid \"Guess\"\nmsgstr \"Deviné\"\nmsgid \"Not yet\"\nmsgstr \"\"\n",
            "msgid \"{n} day\"\nmsgid_plural \"{n} days\"\nmsgstr[0] \"{n} jour\"\nmsgstr[1] \"{n} jours\"\n",
            "#~ msgid \"Old\"\n#~ msgstr \"Vieux\"\nmsgid \"Last\"\nmsgstr \"Dernier\"",
        ));
        assert_eq!(problems, [""; 0]);
        for (text, translation) in [
            ("Restart", "Redémarrer"),
            ("Two parts", "Deux \"parties\"\nici"),
            ("Guess", "Guess"),
            ("Not yet", "Not yet"),
            ("{n} day", "{n} day"),
            ("Old", "Old"),
            ("Last", "Dernier"),
            ("", ""),
        ] {
            assert_eq!(words.text(text), translation);
        }
        assert_eq!(words.look_up(Some("Footer"), "Restart"), Some("Redémarrer"));
        assert_eq!(words.look_up(Some("Menu"), "Restart"), None);
    }

    #[test]
    fn a_mistake_costs_one_entry() {
        let (words, problems) = read(concat!(
            "msgid \"a {}\"\nmsgstr \"b\"\nmsgid \"c {} {}\"\nmsgstr \"{1} d {0}\"\n",
            "msgid \"e\nmsgstr \"f\"\nmsgid \"g\"\nmsgstr \"h {\"\nmsgid \"i\"\nmsgstr \"j\"\n",
        ));
        assert_eq!(words.with("c {} {}", &["1", "2"]), "2 d 1");
        assert_eq!(
            (words.with("a {}", &["1"]), words.text("g"), words.text("i")),
            ("a 1".into(), "g".into(), "j".into())
        );
        assert_eq!(
            problems,
            [
                "fr.po:1:1 the translation of \"a {}\" has other places for values",
                "fr.po:5:1 expected a text in quotation marks",
                "fr.po:7:1 the translation of \"g\" has other places for values",
            ]
        );
    }

    #[test]
    fn what_somebody_else_has_put_together_is_found_again() {
        let (words, _) = read(concat!(
            "msgid \"It ended: {}\"\nmsgstr \"C'est fini : {}\"\nmsgid \"It ended: {} of {} s.\"\nmsgstr \"{1} s de {0}.\"\n",
            "msgid \"Wrong.\"\nmsgstr \"Faux.\"\n",
        ));
        assert_eq!(words.message("Wrong."), "Faux.");
        assert_eq!(words.message("It ended: signal 9"), "C'est fini : signal 9");
        assert_eq!(words.message("It ended: 3 of 7 s."), "7 s de 3.");
        assert_eq!(words.message("It ended: Wrong."), "C'est fini : Faux.");
        assert_eq!(words.message("Your account has expired"), "Your account has expired");
        assert_eq!(Words::default().message("It ended: {}"), "It ended: {}");
    }

    #[test]
    fn translations_take_the_place_of_the_text() {
        let (words, _) = read(concat!(
            "msgid \"Stop\"\nmsgstr \"\\\"Halte\\\"\\n!\"\nmsgid \"{} left\"\nmsgstr \"reste {}\"\n",
            "msgctxt \"verb\"\nmsgid \"Close\"\nmsgstr \"Fermer\"\n",
        ));
        let source = concat!(
            "// @tr(\"Stop\")\n/* @tr(\"Stop\") */ a: \"@tr(\\\"Stop\\\")\";\n",
            "b: @tr(\"Stop\") + @tr( \"{} left\", n);\nc: @tr(\"verb\" => \"Close\") + @tr(\"noun\" => \"Close\");\n",
            "d: \"\\{ f({ x: @tr(\"Stop\") }) } @tr(\\\"Stop\\\")\"; e: @tr(\"Stop\" | \"Stops\" % n); é: @tr(\"New\");\n",
        );
        let expected = concat!(
            "// @tr(\"Stop\")\n/* @tr(\"Stop\") */ a: \"@tr(\\\"Stop\\\")\";\n",
            "b: @tr(\"\\\"Halte\\\"\\n!\") + @tr( \"reste {}\", n);\n",
            "c: @tr(\"verb\" => \"Fermer\") + @tr(\"noun\" => \"Close\");\n",
            "d: \"\\{ f({ x: @tr(\"\\\"Halte\\\"\\n!\") }) } @tr(\\\"Stop\\\")\"; ",
            "e: @tr(\"Stop\" | \"Stops\" % n); é: @tr(\"New\");\n",
        );
        assert_eq!(words.in_source(source), expected);
        assert_eq!(Words::default().in_source(source), source);
        // Nothing that is not a file of Slint's ends the program.
        for end in 0..source.len() {
            if let Some(part) = source.get(..end) {
                words.in_source(part);
            }
        }
    }

    /// What Mrrp's Rust code translates, and what comes from the daemon, the
    /// worker and PAM.
    const SAID: [&str; 22] = [
        "Password",
        "Name",
        "Other…",
        "Wrong name or password.",
        "That is too long.",
        "No session is installed. Ctrl+Alt+F3 may have a text login.",
        "Starting {}…",
        "Logging {} in. Esc stops it.",
        "root cannot log in here",
        "{} was not logged in automatically: {}",
        "PAM refuses it",
        "the password has expired",
        "There is no room for another session: {}",
        "The login process ended unexpectedly: {}",
        "The session was not started: {}",
        "The session has just ended.",
        "The session has shown nothing for {} s. It is still running.",
        "The session has shown nothing for {} s. It is still running. Log in again to return to it.",
        "The screen did not change to the new session.",
        "The screen did not change to the running session.",
        "This is the default theme: {}.",
        "The theme {} cannot be used. {}",
    ];

    /// Every text that is there to be translated is, and nothing else.
    #[test]
    fn our_translations_are_complete() {
        let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let mut sources = vec![include_str!("../ui/widgets.slint").to_owned()];
        for theme in fs::read_dir(themes).unwrap() {
            let folder = theme.unwrap().path();
            sources.extend(fs::read_dir(folder).unwrap().filter_map(|file| {
                let file = file.unwrap().path();
                (file.extension()? == "slint").then(|| fs::read_to_string(file).unwrap())
            }));
        }
        let in_themes = sources.iter().flat_map(|source| find_tr(source)).map(|tr| tr.text);
        let mut wanted: Vec<String> = in_themes.chain(SAID.map(str::to_owned)).collect();
        wanted.sort();
        wanted.dedup();
        for (language, text) in OURS {
            let (catalogue, problems) = Catalogue::read(text, Path::new(language));
            assert_eq!(problems, [], "{language}");
            let mut there: Vec<String> = catalogue.entries.keys().cloned().collect();
            there.sort();
            assert_eq!(there, wanted, "{language}");
        }
    }
}
