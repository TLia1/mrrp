//! The sessions that are installed, from their `.desktop` files
//! (docs/design/sessions.md, "Session files").

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::etc;

/// Where programs are looked for before anything has set another `PATH`.
pub const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin";

/// Tells `mrrp-exec` which session to start. Gone before that begins.
pub const VARIABLE: &str = "MRRP_SESSION";

/// Tells it a command line instead.
pub const COMMAND_VARIABLE: &str = "MRRP_COMMAND";

/// The folders with `wayland-sessions` and `xsessions`. The first file with
/// a given name wins, so an administrator's own comes before a package's.
const DATA_FOLDERS: [&str; 2] = ["/usr/local/share", "/usr/share"];

/// The longest file that is read. Real ones have a few kilobytes.
const LONGEST_FILE: u64 = 256 * 1024;

/// The server that every X11 session needs. Some systems have the sessions
/// without it.
const X_SERVER: &str = "/usr/bin/Xorg";

/// What the ids of X11 sessions begin with.
const X11_PREFIX: &str = "x11:";

/// Names an installed session: never a command, and never a path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(String);

impl SessionId {
    const MAX_LEN: usize = 128;

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn kind(&self) -> Kind {
        if self.0.starts_with(X11_PREFIX) { Kind::X11 } else { Kind::Wayland }
    }

    /// The name of its file, without `.desktop`.
    pub fn name(&self) -> &str {
        self.0.strip_prefix(X11_PREFIX).unwrap_or(&self.0)
    }
}

impl TryFrom<String> for SessionId {
    type Error = NotAnId;

    fn try_from(id: String) -> Result<Self, NotAnId> {
        let allowed = |c: char| c != '/' && !c.is_control();
        let name = id.strip_prefix(X11_PREFIX).unwrap_or(&id);
        if name.is_empty() || name.starts_with('.') || id.len() > Self::MAX_LEN || !id.chars().all(allowed) {
            return Err(NotAnId);
        }
        Ok(Self(id))
    }
}

impl From<SessionId> for String {
    fn from(id: SessionId) -> Self {
        id.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The text could be something else than the name of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnId;

impl fmt::Display for NotAnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not the id of a session")
    }
}

impl std::error::Error for NotAnId {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wayland,
    X11,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Wayland, Self::X11];

    fn folder(self) -> &'static str {
        match self {
            Self::Wayland => "wayland-sessions",
            Self::X11 => "xsessions",
        }
    }

    fn id(self, name: &str) -> Option<SessionId> {
        let id = match self {
            // It would be taken for the X11 session `name`.
            Self::Wayland if name.starts_with(X11_PREFIX) => return None,
            Self::Wayland => name.to_owned(),
            Self::X11 => format!("{X11_PREFIX}{name}"),
        };
        SessionId::try_from(id).ok()
    }
}

/// A session that can be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: SessionId,
    /// For people, in the language that was asked for.
    pub label: String,
    /// Found through `PATH` if it is no path.
    pub program: String,
    pub args: Vec<String>,
    /// What `XDG_CURRENT_DESKTOP` is made of.
    pub desktop_names: Vec<String>,
    /// False for one that works but asks not to be offered.
    pub listed: bool,
}

/// Why a file is no session that can be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable {
    /// There is no such file.
    Missing,
    /// It stands for "not installed", for example to hide a file of the same
    /// name in a later folder.
    Hidden,
    /// The program in `TryExec` is not installed.
    NotInstalled(String),
    /// The file is wrong.
    Broken(String),
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("it is not installed"),
            Self::Hidden => f.write_str("its file says that it is hidden"),
            Self::NotInstalled(program) => write!(f, "it needs {program}, which is not installed"),
            Self::Broken(why) => write!(f, "its file is broken: {why}"),
        }
    }
}

impl std::error::Error for Unusable {}

/// Every session that can be started, in the order of their labels, and the
/// files that should have been one. X11 sessions come last, so the first one
/// is for X11 only if there is no other.
pub fn installed(locale: &Locale) -> (Vec<Session>, Vec<(PathBuf, Unusable)>) {
    let (mut sessions, broken) = installed_in(&DATA_FOLDERS.map(Path::new), locale);
    sessions.retain(|session| session.id.kind() == Kind::Wayland || is_installed(X_SERVER));
    (sessions, broken)
}

fn installed_in(folders: &[&Path], locale: &Locale) -> (Vec<Session>, Vec<(PathBuf, Unusable)>) {
    let mut files: BTreeMap<SessionId, PathBuf> = BTreeMap::new();
    for (folder, kind) in folders.iter().flat_map(|folder| Kind::ALL.map(|kind| (folder, kind))) {
        // Most systems do not have all of them.
        let Ok(entries) = fs::read_dir(folder.join(kind.folder())) else { continue };
        for path in entries.flatten().map(|entry| entry.path()) {
            let name = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_suffix(".desktop"));
            if let Some(id) = name.and_then(|name| kind.id(name)) {
                files.entry(id).or_insert(path);
            }
        }
    }
    let (mut sessions, mut broken) = (Vec::new(), Vec::new());
    for (id, path) in files {
        match read(id, &path, locale) {
            Ok(session) => sessions.push(session),
            Err(Unusable::Hidden | Unusable::NotInstalled(_)) => {}
            Err(why) => broken.push((path, why)),
        }
    }
    tell_apart(&mut sessions);
    sessions.sort_by_cached_key(|session| {
        (session.id.kind() == Kind::X11, session.label.to_lowercase(), session.id.clone())
    });
    (sessions, broken)
}

/// Many desktops come in both kinds, and some of them with the same name.
fn tell_apart(sessions: &mut [Session]) {
    let (wayland, x11): (Vec<_>, Vec<_>) = sessions.iter_mut().partition(|session| session.id.kind() == Kind::Wayland);
    for session in x11 {
        if wayland.iter().any(|other| other.label == session.label) {
            session.label.push_str(" (X11)");
        }
    }
}

/// Looks one session up.
pub fn find(id: &SessionId) -> Result<Session, Unusable> {
    let session = find_in(&DATA_FOLDERS.map(Path::new), id)?;
    if id.kind() == Kind::X11 && !is_installed(X_SERVER) {
        return Err(Unusable::NotInstalled(X_SERVER.to_owned()));
    }
    Ok(session)
}

fn find_in(folders: &[&Path], id: &SessionId) -> Result<Session, Unusable> {
    let file = format!("{}/{}.desktop", id.kind().folder(), id.name());
    let path = folders.iter().map(|folder| folder.join(&file)).find(|path| path.exists());
    read(id.clone(), &path.ok_or(Unusable::Missing)?, &Locale::default())
}

fn read(id: SessionId, path: &Path, locale: &Locale) -> Result<Session, Unusable> {
    let read = || -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        File::open(path)?.take(LONGEST_FILE).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().map_err(|e| Unusable::Broken(e.to_string()))?;
    let entry = parse(&String::from_utf8_lossy(&bytes), locale)?;
    if let Some(program) = entry.try_exec.filter(|program| !is_installed(program)) {
        return Err(Unusable::NotInstalled(program));
    }
    let mut words = entry.exec.into_iter();
    let program = words.next().ok_or_else(|| Unusable::Broken("Exec is empty".to_owned()))?;
    let label = entry.name.unwrap_or_else(|| id.name().to_owned());
    let (desktop_names, listed) = (entry.desktop_names, !entry.no_display);
    Ok(Session { id, label, program, args: words.collect(), desktop_names, listed })
}

fn is_installed(program: &str) -> bool {
    let runs = |path: &Path| path.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        return runs(Path::new(program));
    }
    DEFAULT_PATH.split(':').any(|folder| runs(&Path::new(folder).join(program)))
}

/// What Mrrp uses of a `.desktop` file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: Option<String>,
    /// The program and its arguments.
    pub exec: Vec<String>,
    pub try_exec: Option<String>,
    pub desktop_names: Vec<String>,
    pub no_display: bool,
}

/// Reads the text of a `.desktop` file.
pub fn parse(text: &str, locale: &Locale) -> Result<Entry, Unusable> {
    let mut entry = Entry::default();
    let mut exec = None;
    // How well the name's language fits: the lower, the better.
    let mut best = usize::MAX;
    let mut in_entry = false;
    let mut found = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            found |= in_entry;
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry && !line.starts_with('#')) else { continue };
        let (key, value) = (key.trim_end(), value.trim_start());
        match key {
            "Exec" => exec = Some(unescape(value)),
            "TryExec" => entry.try_exec = Some(unescape(value)).filter(|program| !program.is_empty()),
            "DesktopNames" => entry.desktop_names = list(value),
            "NoDisplay" => entry.no_display = value == "true",
            "Hidden" if value == "true" => return Err(Unusable::Hidden),
            _ => {
                let language = key.strip_prefix("Name").and_then(|rest| match rest {
                    "" => Some(None),
                    _ => rest.strip_prefix('[')?.strip_suffix(']').map(Some),
                });
                if let Some(rank) = language.and_then(|language| locale.rank(language))
                    && rank <= best
                {
                    best = rank;
                    entry.name = Some(unescape(value)).filter(|name| !name.is_empty());
                }
            }
        }
    }
    if !found {
        return Err(Unusable::Broken("there is no [Desktop Entry] in it".to_owned()));
    }
    let exec = exec.ok_or_else(|| Unusable::Broken("there is no Exec in it".to_owned()))?;
    entry.exec = split_exec(&exec).map_err(|why| Unusable::Broken(format!("Exec: {why}")))?;
    if entry.exec.first().is_none_or(String::is_empty) {
        return Err(Unusable::Broken("Exec is empty".to_owned()));
    }
    Ok(entry)
}

/// The escapes that any text in such a file may have.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') => text.push('\\'),
            // Not one of them, so it means nothing special.
            Some(other) => text.extend(['\\', other]),
            None => text.push('\\'),
        }
    }
    text
}

/// A list: `;` between the elements and, usually, behind the last one.
fn list(value: &str) -> Vec<String> {
    let mut elements = vec![String::new()];
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let last = elements.last_mut().expect("there is always one");
        match c {
            ';' => elements.push(String::new()),
            '\\' => match chars.next() {
                Some(';') => last.push(';'),
                next => last.extend(std::iter::once('\\').chain(next)),
            },
            _ => last.push(c),
        }
    }
    elements.iter().map(|element| unescape(element).trim().to_owned()).filter(|element| !element.is_empty()).collect()
}

/// Splits `Exec` into the program and its arguments, and drops the field
/// codes: there is no file to open.
///
/// The specification wants double quotes around anything special. Some files
/// do without, or use single quotes, and mean what a shell would make of it.
fn split_exec(exec: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    // None between two words: `""` is a word, and `%U` is none.
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, ' ' | '\t' | '\n' | '\r') => words.extend(word.take()),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (Some(open), _) if c == open => quote = None,
            (Some('"'), '\\') if !chars.peek().is_some_and(|next| "\"`$\\".contains(*next)) => {
                word.get_or_insert_default().push('\\');
            }
            (None | Some('"'), '\\') => {
                word.get_or_insert_default().push(chars.next().ok_or("it ends in a backslash")?);
            }
            (_, '%') => match chars.next() {
                Some('%') => word.get_or_insert_default().push('%'),
                Some(code) if "fFuUdDnNickvm".contains(code) => {}
                _ => return Err("there is a % that means nothing"),
            },
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote has no end");
    }
    words.extend(word);
    Ok(words)
}

/// A language, for texts that a file has in several.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locale {
    /// What a translation may be marked with, the best first.
    tags: Vec<String>,
}

impl Locale {
    /// The system's, as `localectl` has set it.
    pub fn system() -> Self {
        Self::name_for("LC_MESSAGES").map(|name| Self::from_name(&name)).unwrap_or_default()
    }

    /// What the system's is called for one purpose, such as `LC_TIME`:
    /// `fr_FR.UTF-8`. None if nobody has set any.
    pub fn name_for(category: &str) -> Option<String> {
        Self::name_in(&etc::read(&etc::LOCALE, &[category, "LANG"]), category).map(str::to_owned)
    }

    fn name_in<'a>(text: &'a str, category: &str) -> Option<&'a str> {
        etc::value(text, category).or_else(|| etc::value(text, "LANG"))
    }

    /// From `fr_FR.UTF-8` or `sr_RS@latin`.
    pub fn from_name(name: &str) -> Self {
        let (rest, modifier) = name.split_once('@').map_or((name, None), |(rest, modifier)| (rest, Some(modifier)));
        let rest = rest.split('.').next().unwrap_or_default();
        let language = rest.split('_').next().unwrap_or_default();
        if matches!(language, "" | "C" | "POSIX") {
            return Self::default();
        }
        let mut tags = Vec::new();
        for base in [rest, language] {
            tags.extend(modifier.map(|modifier| format!("{base}@{modifier}")));
            tags.push(base.to_owned());
        }
        Self { tags }
    }

    /// The names that a translation may have, such as `fr_FR` and then `fr`.
    /// None if the texts are to stay as they are.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// None if it is the wrong language. A text without one fits least.
    fn rank(&self, language: Option<&str>) -> Option<usize> {
        match language {
            Some(language) => self.tags.iter().position(|tag| tag == language),
            None => Some(self.tags.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(id: &str) -> SessionId {
        SessionId::try_from(id.to_owned()).unwrap()
    }

    fn entry(lines: &str) -> Result<Entry, Unusable> {
        parse(&format!("[Desktop Entry]\n{lines}"), &Locale::default())
    }

    fn exec(exec: &str) -> Vec<String> {
        entry(&format!("Exec={exec}")).unwrap().exec
    }

    /// The lines that matter of the files that these desktops install.
    #[test]
    fn real_files() {
        let mango = "[Desktop Entry]\nEncoding=UTF-8\nName=Mango\nDesktopNames=mango;wlroots\nComment=mango WM\n\
                     Exec=mango\nIcon=mango\nType=Application\n";
        let sway = "[Desktop Entry]\nName=Sway\nComment=An i3-compatible Wayland compositor\nExec=sway\n\
                    Type=Application\nDesktopNames=sway;wlroots\n";
        let hyprland = "[Desktop Entry]\nName=Hyprland\nComment=An intelligent dynamic tiling Wayland compositor\n\
                        Exec=/usr/bin/start-hyprland\nType=Application\nDesktopNames=Hyprland\n\
                        Keywords=tiling;wayland;compositor;\n";
        let plasma = "[Desktop Entry]\nExec=/usr/lib/plasma-dbus-run-session-if-needed /usr/bin/startplasma-wayland\n\
                      TryExec=/usr/bin/startplasma-wayland\nDesktopNames=KDE\nName=Plasma (Wayland)\n\
                      Name[ca]=Plasma (Wayland)\nName[fr]=Plasma (Wayland) en français\n";
        let gnome = "[Desktop Entry]\nName=GNOME\nComment=This session logs you into GNOME\n\
                     Exec=/usr/bin/gnome-session\nTryExec=/usr/bin/gnome-session\nType=Application\n\
                     DesktopNames=GNOME\nX-GDM-SessionRegisters=true\n";
        let classic = "[Desktop Entry]\nName=GNOME Classic\nExec=gnome-session --session gnome-classic\n\
                       TryExec=gnome-session\nType=Application\nDesktopNames=GNOME-Classic;GNOME;\n";
        let uwsm = "[Desktop Entry]\nName=My compositor (with UWSM)\nComment=My cool compositor, UWSM session\n\
                    # a comment\nExec=uwsm start -- my-compositor.desktop\n\
                    #Exec=uwsm start -N \"My compositor\" -D mycompositor:mylib -- mywm\nTryExec=uwsm\n\
                    DesktopNames=mycompositor;mylib\nType=Application\n";
        for (text, name, exec, try_exec, desktop_names) in [
            (mango, "Mango", "mango", None, "mango:wlroots"),
            (sway, "Sway", "sway", None, "sway:wlroots"),
            (hyprland, "Hyprland", "/usr/bin/start-hyprland", None, "Hyprland"),
            (
                plasma,
                "Plasma (Wayland) en français",
                "/usr/lib/plasma-dbus-run-session-if-needed|/usr/bin/startplasma-wayland",
                Some("/usr/bin/startplasma-wayland"),
                "KDE",
            ),
            (gnome, "GNOME", "/usr/bin/gnome-session", Some("/usr/bin/gnome-session"), "GNOME"),
            (
                classic,
                "GNOME Classic",
                "gnome-session|--session|gnome-classic",
                Some("gnome-session"),
                "GNOME-Classic:GNOME",
            ),
            (
                uwsm,
                "My compositor (with UWSM)",
                "uwsm|start|--|my-compositor.desktop",
                Some("uwsm"),
                "mycompositor:mylib",
            ),
        ] {
            let entry = parse(text, &Locale::from_name("fr_FR.UTF-8")).unwrap();
            assert_eq!(entry.name.as_deref(), Some(name));
            assert_eq!(entry.exec.join("|"), exec, "{name}");
            assert_eq!(entry.try_exec.as_deref(), try_exec, "{name}");
            assert_eq!(entry.desktop_names.join(":"), desktop_names, "{name}");
            assert!(!entry.no_display);
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(exec("a  b\tc "), ["a", "b", "c"]);
        assert_eq!(exec(r#""/opt/my desktop/run" "" --x="a b"c"#), ["/opt/my desktop/run", "", "--x=a bc"]);
        // Two levels: the file's escapes first, then those of the quotes.
        assert_eq!(exec(r#"a "\\"b\\\\ \\$ \\` \\x""#), ["a", r#""b\ $ ` \x"#]);
        assert_eq!(exec(r"sh -c 'exec \\a $HOME'"), ["sh", "-c", r"exec \a $HOME"]);
        assert_eq!(exec(r"a\\ b"), ["a b"]);
        assert_eq!(exec("env A=1 b; rm -rf $HOME"), ["env", "A=1", "b;", "rm", "-rf", "$HOME"]);
        for wrong in ["", "  ", "%U", "\"\"", "a \"b", "a 'b", "a %y", "a %", r"a \\"] {
            assert!(matches!(entry(&format!("Exec={wrong}")), Err(Unusable::Broken(_))), "{wrong:?}");
        }
    }

    #[test]
    fn field_codes_are_dropped() {
        assert_eq!(exec("a %U b %i"), ["a", "b"]);
        assert_eq!(exec("a --open=%f 100%% \"%%\" \"%u\""), ["a", "--open=", "100%", "%", ""]);
    }

    #[test]
    fn only_the_entry_itself_counts() {
        let text =
            "# [Desktop Entry]\nExec=z\n[Desktop Entry]\n Exec = a \nName=A\n[Desktop Action x]\nExec=b\nName=B\n";
        let entry = parse(text, &Locale::default()).unwrap();
        assert_eq!((entry.exec, entry.name), (vec!["a".to_owned()], Some("A".to_owned())));
        assert!(matches!(parse("Exec=a", &Locale::default()), Err(Unusable::Broken(_))));
        assert!(matches!(self::entry("Name=A"), Err(Unusable::Broken(_))));
        assert_eq!(self::entry("Exec=a\nHidden=true"), Err(Unusable::Hidden));
        assert!(self::entry("Exec=a\nHidden=false\nNoDisplay=true").unwrap().no_display);
    }

    #[test]
    fn lists() {
        assert_eq!(list("a;b"), ["a", "b"]);
        assert_eq!(list("a;b;"), ["a", "b"]);
        assert_eq!(list(r"a\;b; c\\;;d"), ["a;b", r"c\", "d"]);
        assert_eq!(list(""), [""; 0]);
    }

    #[test]
    fn the_best_translation_wins() {
        let text = "[Desktop Entry]\nExec=a\nName[de]=Haus\nName=house\nName[de_AT]=Haeusl\nName[sr@latin]=kuca\n";
        let name = |locale: &str| parse(text, &Locale::from_name(locale)).unwrap().name.unwrap();
        assert_eq!(name("de_AT.UTF-8"), "Haeusl");
        assert_eq!(name("de_DE.UTF-8"), "Haus");
        assert_eq!(name("sr_RS.UTF-8@latin"), "kuca");
        assert_eq!(name("sr_RS.UTF-8"), "house");
        assert_eq!(name("C.UTF-8"), "house");
    }

    #[test]
    fn the_system_has_a_language_for_each_purpose() {
        let text = "LANG=\"de_DE.UTF-8\"\nLC_TIME=fr_FR.UTF-8\n";
        assert_eq!(Locale::name_in(text, "LC_MESSAGES"), Some("de_DE.UTF-8"));
        assert_eq!(Locale::name_in(text, "LC_TIME"), Some("fr_FR.UTF-8"));
        assert_eq!(Locale::name_in("# nothing\n", "LC_TIME"), None);
    }

    #[test]
    fn an_id_is_never_a_path() {
        for wrong in ["", "x11:", "../mango", "a/b", ".hidden", "x11:.hidden", "new\nline", &"a".repeat(200)] {
            assert!(SessionId::try_from(wrong.to_owned()).is_err(), "{wrong:?}");
        }
        assert_eq!((id("mango").kind(), id("mango").name()), (Kind::Wayland, "mango"));
        assert_eq!((id("x11:plasma").kind(), id("x11:plasma").name()), (Kind::X11, "plasma"));
    }

    #[test]
    fn the_first_folder_wins() {
        let root = std::env::temp_dir().join(format!("mrrp-sessions-{}", std::process::id()));
        let (local, system) = (root.join("local"), root.join("system"));
        let write = |folder: &Path, file: &str, lines: &str| {
            let path = folder.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("[Desktop Entry]\n{lines}\n")).unwrap();
        };
        write(&system, "wayland-sessions/b.desktop", "Name=System\nExec=b");
        write(&local, "wayland-sessions/b.desktop", "Name=Local\nExec=b\nNoDisplay=true");
        write(&system, "wayland-sessions/masked.desktop", "Name=Masked\nExec=m");
        write(&local, "wayland-sessions/masked.desktop", "Hidden=true");
        write(&system, "wayland-sessions/absent.desktop", "Name=Absent\nExec=a\nTryExec=mrrp-no-such-program");
        write(&system, "wayland-sessions/broken.desktop", "Name=Broken");
        write(&system, "wayland-sessions/notes.txt", "Exec=no");
        write(&system, "wayland-sessions/x11:b.desktop", "Exec=no");
        write(&system, "xsessions/b.desktop", "name=ignored\nExec=/bin/sh -l\nTryExec=sh");
        let folders = [local.as_path(), system.as_path()];
        let (sessions, broken) = installed_in(&folders, &Locale::default());
        let found: Vec<_> = sessions.iter().map(|s| (s.id.as_str(), s.label.as_str(), s.listed)).collect();
        assert_eq!(found, [("b", "Local", false), ("x11:b", "b", true)]);
        assert_eq!(broken.len(), 1);
        assert!(broken[0].0.ends_with("broken.desktop"));

        let b = find_in(&folders, &id("x11:b")).unwrap();
        assert_eq!((b.program.as_str(), &b.args[..]), ("/bin/sh", &["-l".to_owned()][..]));
        assert_eq!(find_in(&folders, &id("b")).unwrap().label, "Local");
        assert_eq!(find_in(&folders, &id("masked")), Err(Unusable::Hidden));
        assert_eq!(find_in(&folders, &id("absent")), Err(Unusable::NotInstalled("mrrp-no-such-program".into())));
        assert_eq!(find_in(&folders, &id("nowhere")), Err(Unusable::Missing));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_same_name_twice_is_told_apart() {
        let session = |id_: &str, label: &str| Session {
            id: id(id_),
            label: label.to_owned(),
            program: "a".to_owned(),
            args: Vec::new(),
            desktop_names: Vec::new(),
            listed: true,
        };
        let mut sessions =
            [session("xfce", "Xfce"), session("x11:xfce", "Xfce"), session("x11:i3", "i3"), session("sway", "Sway")];
        tell_apart(&mut sessions);
        assert_eq!(sessions.map(|session| session.label), ["Xfce", "Xfce (X11)", "i3", "Sway"]);
    }

    proptest::proptest! {
        #[test]
        fn nothing_makes_it_panic(text in r#"(Exec|Name|DesktopNames|TryExec)=[a%"'\\; é$]{0,20}"#) {
            let _ = entry(&text);
        }

        /// What is quoted as the specification says arrives as it was.
        #[test]
        fn quoted_words_arrive_whole(words in proptest::collection::vec("[^\n\r]{1,8}", 1..4)) {
            let quote = |word: &String| {
                let escaped: String = word.replace('%', "%%").chars().flat_map(|c| {
                    let special = "\\\"`$".contains(c);
                    special.then_some('\\').into_iter().chain([c])
                }).collect::<String>().replace('\\', "\\\\");
                format!("\"{escaped}\"")
            };
            let line = words.iter().map(quote).collect::<Vec<_>>().join(" ");
            proptest::prop_assert_eq!(exec(&line), words);
        }
    }
}
