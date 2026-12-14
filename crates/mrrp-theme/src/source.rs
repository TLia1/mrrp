//! A theme on the disk, and how Slint's compiler gets to it
//! (docs/design/rendering.md, "Loading a theme").

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use mrrp_core::config::{Place, Problem, Renderer, Severity, THEMES, ThemeFile, is_theme_name};
use mrrp_core::session::Locale;
use slint_interpreter::{Compiler, ComponentDefinition, Diagnostic, DiagnosticLevel};

use crate::words::{self, Words};

/// What `import ... from "@mrrp"` and `"@mrrp-widgets"` find.
const INTERFACE: &str = include_str!("../ui/mrrp.slint");
const WIDGETS: &str = include_str!("../ui/widgets.slint");

/// The theme that is always there.
const BUILT_IN: &str = include_str!("../../../themes/default/theme.slint");
const BUILT_IN_FILE: &str = include_str!("../../../themes/default/theme.toml");

/// Where these texts claim to be. No such folder exists.
const BUILT_IN_FOLDER: &str = "/mrrp-built-in";

/// What the default theme is called.
pub const DEFAULT: &str = "default";

/// What a theme's entry file has to export.
const COMPONENT: &str = "Greeter";

/// What the CPU renderer leaves out without a word, and what to do instead.
const NOT_DRAWN: [(&str, &str); 9] = [
    ("backdrop-blur", "a blurred copy of the wallpaper, made by [images] in theme.toml"),
    ("transform-rotation", TRANSFORM),
    ("transform-scale", TRANSFORM),
    ("transform-scale-x", TRANSFORM),
    ("transform-scale-y", TRANSFORM),
    ("transform-origin", TRANSFORM),
    ("rotation-angle", TRANSFORM),
    ("rotation-origin-x", TRANSFORM),
    ("rotation-origin-y", TRANSFORM),
];
const TRANSFORM: &str = "position, size, colour or opacity";

/// A theme before anything of it runs.
#[derive(Debug, Clone)]
pub struct Source {
    /// What it is called in `mrrp.toml`.
    name: String,
    folder: PathBuf,
    file: ThemeFile,
    /// What is wrong with `theme.toml`.
    problems: Vec<Problem>,
    /// The language of all that it says. Without one, nothing is translated.
    words: Rc<Words>,
}

impl Source {
    /// The theme that is part of the program.
    pub fn built_in() -> Self {
        let folder = PathBuf::from(BUILT_IN_FOLDER);
        let (file, problems) = ThemeFile::read(&folder.join("theme.toml"), BUILT_IN_FILE);
        Self { name: DEFAULT.to_owned(), folder, file, problems, words: Rc::default() }
    }

    /// The theme of this name. Without a folder, the default one is the one
    /// that is built in.
    pub fn find(name: &str) -> Result<Self, String> {
        if !is_theme_name(name) {
            return Err(format!("{name:?} cannot be the name of a theme"));
        }
        let folder = THEMES.iter().map(|themes| Path::new(themes).join(name)).find(|folder| folder.is_dir());
        match folder {
            Some(folder) => Ok(Self::at(&folder)),
            None if name == DEFAULT => Ok(Self::built_in()),
            None => Err(format!("there is no theme called {name} in {}", THEMES.join(" or "))),
        }
    }

    /// The theme that somebody names on a command line: a folder if it looks
    /// like one, as for a program in a shell.
    pub fn named(text: &str) -> Result<Self, String> {
        if !text.contains('/') && text != "." {
            return Self::find(text);
        }
        let folder = Path::new(text).canonicalize().map_err(|e| format!("{text}: {e}"))?;
        if folder.is_dir() { Ok(Self::at(&folder)) } else { Err(format!("{text} is no folder")) }
    }

    /// The theme in this folder.
    pub fn at(folder: &Path) -> Self {
        let (file, problems) = ThemeFile::load(folder);
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
        Self { name, folder: folder.to_owned(), file, problems, words: Rc::default() }
    }

    /// The same theme in another language, as far as there are translations.
    pub fn speaking(mut self, locale: &Locale) -> Self {
        self.words = Rc::new(Words::find(locale, self.folder()));
        self
    }

    /// The translations that it has, and Mrrp's own.
    pub fn words(&self) -> Rc<Words> {
        self.words.clone()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// None if it is the one that is built in.
    pub fn folder(&self) -> Option<&Path> {
        (!self.is_built_in()).then_some(&self.folder)
    }

    pub fn file(&self) -> &ThemeFile {
        &self.file
    }

    /// What is wrong with its `theme.toml`.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    fn is_built_in(&self) -> bool {
        self.folder == Path::new(BUILT_IN_FOLDER)
    }

    /// The file that it begins with.
    pub fn entry(&self) -> PathBuf {
        self.path(&self.file.entry)
    }

    /// A file that the theme names.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Compiles it. Returns what the compiler has to say: without an error,
    /// those are warnings.
    pub(crate) fn compile(&self) -> Result<(ComponentDefinition, Vec<Problem>), Vec<Problem>> {
        let entry = &self.file.entry;
        let broken =
            |message: String| vec![Problem { file: self.path(entry), place: None, severity: Severity::Error, message }];
        if entry.contains(['"', '\\', '\n']) {
            return Err(broken("no theme can be in a file with such a name".to_owned()));
        }
        let mut compiler = Compiler::new();
        compiler.set_edition(self.file.edition);
        let ours = |name: &str| Path::new(BUILT_IN_FOLDER).join(name);
        let libraries = [("mrrp", "mrrp.slint"), ("mrrp-widgets", "widgets.slint")];
        compiler.set_library_paths(HashMap::from(libraries.map(|(name, file)| (name.to_owned(), ours(file)))));
        let words = self.words();
        compiler.set_file_loader(move |path| {
            let text = match built_in_file(path) {
                Some(text) if path.starts_with(BUILT_IN_FOLDER) => Some(Ok(text.to_owned())),
                _ if path.extension().is_some_and(|extension| extension == "slint") => match fs::read_to_string(path) {
                    Ok(text) => Some(Ok(text)),
                    // Slint looks in other places too, and has its own words
                    // for a file that is nowhere.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => Some(Err(e)),
                },
                _ => None,
            };
            Box::pin(std::future::ready(text.map(|text| text.map(|text| words.in_source(&text)))))
        });
        // To inherit from the theme's component would hide its options.
        let root = format!("export {{ {COMPONENT} }} from \"{entry}\";\nexport {{ Mrrp }} from \"@mrrp\";\n");
        let root_file = self.path("mrrp-root.slint");
        let result = at_once(compiler.build_from_source(root, root_file.clone()))
            .ok_or_else(|| broken("the compiler waits for something".to_owned()))?;
        let mut problems: Vec<Problem> = result.diagnostics().filter_map(|d| self.problem(&d, &root_file)).collect();
        problems.extend_from_slice(self.words.problems());
        // The first one is why there are others.
        if problems.iter().any(|problem| problem.severity == Severity::Error) {
            problems.sort_by_key(|problem| problem.severity != Severity::Error);
            return Err(problems);
        }
        let definition = result.component(COMPONENT);
        let definition = definition.ok_or_else(|| broken(format!("there is no {COMPONENT} in it")))?;
        Ok((definition, problems))
    }

    fn problem(&self, diagnostic: &Diagnostic, root_file: &Path) -> Option<Problem> {
        let severity = match diagnostic.level() {
            DiagnosticLevel::Error => Severity::Error,
            DiagnosticLevel::Warning => Severity::Warning,
            _ => return None,
        };
        let message = diagnostic.message().lines().collect::<Vec<_>>().join(", ");
        match diagnostic.source_file() {
            Some(file) if file != root_file => {
                let (line, column) = diagnostic.line_column();
                Some(Problem { file: file.to_owned(), place: Some(Place { line, column }), severity, message })
            }
            // It only says that the theme has no such file or component.
            _ => Some(Problem { file: self.path(&self.file.entry), place: None, severity, message }),
        }
    }

    /// Every `.slint` file in its folder.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders: Vec<PathBuf> = self.folder().map(Path::to_owned).into_iter().collect();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                // Links are not followed, so this ends.
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                    Ok(_) if entry.path().extension().is_some_and(|extension| extension == "slint") => {
                        found.push(entry.path());
                    }
                    _ => {}
                }
            }
        }
        found.sort();
        found
    }

    /// What will not look as it should: Slint says nothing about it.
    pub fn limits(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        if self.file.renderer == Renderer::Gpu {
            let message = "this Mrrp draws every theme with the CPU".to_owned();
            let file = self.path("theme.toml");
            problems.push(Problem { file, place: None, severity: Severity::Warning, message });
        }
        problems.extend(self.folder().map(words::problems_in).unwrap_or_default());
        for file in self.files() {
            let text = fs::read_to_string(&file).unwrap_or_default();
            problems.extend(not_drawn(&text).map(|(place, name, instead)| Problem {
                file: file.clone(),
                place: Some(place),
                severity: Severity::Warning,
                message: format!("the CPU renderer does not draw {name}, use {instead} instead"),
            }));
        }
        problems
    }
}

/// Every theme that is installed, by name.
pub fn installed() -> Vec<Source> {
    let mut names = vec![DEFAULT.to_owned()];
    for themes in THEMES {
        let folders = fs::read_dir(themes).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir());
        names.extend(folders.filter_map(|entry| entry.file_name().into_string().ok()));
    }
    names.sort();
    names.dedup();
    names.iter().filter_map(|name| Source::find(name).ok()).collect()
}

/// Finds properties that the CPU renderer ignores. This knows no Slint, only
/// words outside of comments and strings.
fn not_drawn(text: &str) -> impl Iterator<Item = (Place, &'static str, &'static str)> {
    let code = without_comments(text);
    let found: Vec<_> = code
        .lines()
        .enumerate()
        .flat_map(|(line, code)| {
            words(code).filter_map(move |(column, word)| {
                let (name, instead) = NOT_DRAWN.iter().find(|(name, _)| *name == word)?;
                Some((Place { line: line + 1, column: code[..column].chars().count() + 1 }, *name, *instead))
            })
        })
        .collect();
    found.into_iter()
}

/// The same text, with spaces in place of comments and strings.
fn without_comments(text: &str) -> String {
    let mut code = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                code.push(' ');
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    code.push(blank(c));
                }
            }
            ('/', Some('*')) => {
                code.push(' ');
                let mut before = ' ';
                for c in chars.by_ref() {
                    code.push(blank(c));
                    if (before, c) == ('*', '/') {
                        break;
                    }
                    before = c;
                }
            }
            ('"', _) => {
                code.push(' ');
                let mut is_escaped = false;
                for c in chars.by_ref() {
                    code.push(blank(c));
                    if c == '"' && !is_escaped {
                        break;
                    }
                    is_escaped = c == '\\' && !is_escaped;
                }
            }
            _ => code.push(c),
        }
    }
    code
}

/// Slint's words, which may have a `-` in them, with their places.
fn words(code: &str) -> impl Iterator<Item = (usize, &str)> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let parts = code.split(move |c| !is_part(c)).filter(|word| !word.is_empty());
    parts.map(move |word| (word.as_ptr() as usize - code.as_ptr() as usize, word))
}

fn built_in_file(path: &Path) -> Option<&'static str> {
    match path.file_name()?.to_str()? {
        "mrrp.slint" => Some(INTERFACE),
        "widgets.slint" => Some(WIDGETS),
        "theme.slint" => Some(BUILT_IN),
        _ => None,
    }
}

/// The result of something that never waits: every file it asks for is there.
fn at_once<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_cpu_does_not_draw_is_found() {
        let text = concat!(
            "Rectangle { backdrop-blur: 3px; }\n// backdrop-blur\n/* transform-rotation\n */ Text {\n",
            "  text: \"rotation-angle \\\" rotation-angle\"; transform-rotation: 3deg; my-transform-scale: 1;\n}\n",
        );
        let found: Vec<_> = not_drawn(text).map(|(place, name, _)| (place.line, place.column, name)).collect();
        assert_eq!(found, [(1, 13, "backdrop-blur"), (5, 45, "transform-rotation")]);
    }

    #[test]
    fn the_bundled_themes_are_drawn_completely() {
        let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let mut count = 0;
        for entry in fs::read_dir(themes).unwrap() {
            let source = Source::at(&entry.unwrap().path());
            assert_eq!(source.problems(), [], "{}", source.name());
            assert_eq!(source.limits(), [], "{}", source.name());
            let (_, warnings) = source.compile().unwrap();
            assert_eq!(warnings, [], "{}", source.name());
            count += 1;
        }
        assert!(count >= 2);
        assert_eq!(Source::built_in().problems(), []);
        assert_eq!(Source::built_in().compile().unwrap().1, []);
    }

    #[test]
    fn a_name_is_no_way_out() {
        assert!(Source::find("../../etc").is_err());
        assert!(Source::find("no-such-theme").unwrap_err().contains("/etc/mrrp/themes"));
        assert_eq!(Source::find(DEFAULT).unwrap().name(), DEFAULT);
    }
}
