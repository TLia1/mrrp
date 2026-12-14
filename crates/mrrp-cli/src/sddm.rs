//! `mrrp import-sddm` (docs/configuration.md, "Coming from SDDM").
//!
//! The result has only what differs from Mrrp's defaults, and says what it
//! has left out. It is printed and never written: whoever runs it decides.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use mrrp_core::config::{Config, quoted};
use mrrp_core::session::{self, SessionId, Unusable};

/// Where packages put theirs. What only these say is no one's choice.
const PACKAGED: &str = "/usr/lib/sddm/sddm.conf.d";
const FRAGMENTS: &str = "/etc/sddm.conf.d";
/// Read last, so it wins.
const MAIN_FILE: &str = "/etc/sddm.conf";

const SDDM_THEMES: &str = "/usr/share/sddm/themes";
const THEMES: [&str; 2] = ["/etc/mrrp/themes", "/usr/share/mrrp/themes"];

const DRAWS_ITSELF: &str = "the login screen needs no display server";
const SYSTEMD: &str = "systemd does it";
const NO_X: &str = "there is no X server behind the login screen";
const FOLDERS: &str = "sessions come from /usr/local/share and /usr/share";
const JOURNAL: &str = "the session's output goes to the journal: journalctl -t mrrp-session";

/// Settings that nobody misses, and why.
const NOT_NEEDED: &[(&str, &str, &str)] = &[
    ("General", "DisplayServer", DRAWS_ITSELF),
    ("General", "GreeterEnvironment", "the login screen does not use Qt"),
    ("General", "InputMethod", "the login screen does not use Qt"),
    ("General", "HaltCommand", SYSTEMD),
    ("General", "RebootCommand", SYSTEMD),
    ("Theme", "ThemeDir", "themes are in /etc/mrrp/themes and /usr/share/mrrp/themes"),
    ("Wayland", "CompositorCommand", DRAWS_ITSELF),
    ("Wayland", "EnableHiDPI", "see display.scale"),
    ("Wayland", "SessionDir", FOLDERS),
    ("Wayland", "SessionLogFile", JOURNAL),
    ("X11", "DisplayCommand", NO_X),
    ("X11", "DisplayStopCommand", NO_X),
    ("X11", "EnableHiDPI", "see display.scale"),
    ("X11", "ServerArguments", NO_X),
    ("X11", "ServerPath", NO_X),
    ("X11", "SessionDir", FOLDERS),
    ("X11", "SessionLogFile", JOURNAL),
    ("X11", "XephyrPath", NO_X),
];

/// Reads this computer's SDDM configuration.
pub fn import() -> String {
    let mut sddm = Sddm::default();
    for (folder, chosen) in [(PACKAGED, false), (FRAGMENTS, true)] {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut files: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
        files.sort();
        files.iter().for_each(|file| sddm.read_file(file, chosen));
    }
    sddm.read_file(Path::new(MAIN_FILE), true);
    sddm.translate(&System {
        has_theme: |name| THEMES.iter().any(|folder| Path::new(folder).join(name).is_dir()),
        has_file: Path::exists,
        has_session: |id| !matches!(session::find(id), Err(Unusable::Missing)),
    })
}

/// What the translation asks about this computer.
struct System {
    has_theme: fn(&str) -> bool,
    has_file: fn(&Path) -> bool,
    has_session: fn(&SessionId) -> bool,
}

#[derive(Debug)]
struct Setting {
    value: String,
    /// An administrator's, not a package's.
    chosen: bool,
}

#[derive(Debug, Default)]
struct Sddm {
    /// The administrator's files that were there.
    files: Vec<PathBuf>,
    /// By section and key.
    settings: BTreeMap<(String, String), Setting>,
}

impl Sddm {
    fn read_file(&mut self, file: &Path, chosen: bool) {
        match fs::read(file) {
            Ok(bytes) => {
                self.read(&String::from_utf8_lossy(&bytes), chosen);
                if chosen {
                    self.files.push(file.to_owned());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("mrrp: {}: {e}", file.display()),
        }
    }

    /// As SDDM does it: a `#` anywhere begins a comment.
    fn read(&mut self, text: &str, chosen: bool) {
        let mut section = String::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if let Some((key, value)) = line.split_once('=') {
                let setting = Setting { value: value.trim().to_owned(), chosen };
                self.settings.insert((section.clone(), key.trim().to_owned()), setting);
            } else if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                // Two that had other names before version 0.14.
                section = match name {
                    "XDisplay" => "X11".to_owned(),
                    "WaylandDisplay" => "Wayland".to_owned(),
                    name => name.to_owned(),
                };
            }
        }
    }

    /// Takes a setting out. One that is empty is not set.
    fn take(&mut self, section: &str, key: &str) -> Option<Setting> {
        let setting = self.settings.remove(&(section.to_owned(), key.to_owned()))?;
        Some(setting).filter(|setting| !setting.value.is_empty())
    }

    fn take_value(&mut self, section: &str, key: &str) -> Option<String> {
        self.take(section, key).map(|setting| setting.value)
    }

    fn take_bool(&mut self, section: &str, key: &str) -> Option<bool> {
        self.take_value(section, key).map(|value| value.eq_ignore_ascii_case("true"))
    }

    fn take_list(&mut self, section: &str, key: &str) -> Vec<String> {
        let value = self.take_value(section, key).unwrap_or_default();
        value.split(',').map(str::trim).filter(|word| !word.is_empty()).map(str::to_owned).collect()
    }

    fn translate(mut self, system: &System) -> String {
        let defaults = Config::default();
        let mut out = Output::default();

        out.section("greeter");
        let current = self.take_value("Theme", "Current");
        if let Some(theme) = &current {
            if (system.has_theme)(theme) {
                out.set("theme", &quoted(theme));
            } else {
                out.comment(&format!("There is no Mrrp theme called {}.", printable(theme)));
                out.comment(&format!("theme = {}", quoted(theme)));
            }
        }

        out.section("theme_options");
        // Qt's description of a font: the family comes first.
        if let Some(font) = self.take_value("Theme", "Font") {
            let family = font.split(',').next().unwrap_or_default().trim();
            out.comment("If the theme has an option for it.");
            out.comment(&format!("font = {}", quoted(family)));
        }
        // What an administrator has changed about the theme.
        let themes = self.settings.get(&("Theme".to_owned(), "ThemeDir".to_owned()));
        let themes = themes.map(|setting| setting.value.as_str()).filter(|folder| !folder.is_empty());
        let options =
            Path::new(themes.unwrap_or(SDDM_THEMES)).join(current.unwrap_or_default()).join("theme.conf.user");
        if (system.has_file)(&options) {
            out.comment(&format!("SDDM's theme has settings of its own in {}.", printable(&options.to_string_lossy())));
        }

        out.section("cursor");
        if let Some(theme) = self.take_value("Theme", "CursorTheme") {
            out.set("theme", &quoted(&theme));
        }
        out.number("size", self.take_value("Theme", "CursorSize"), defaults.cursor.size);

        out.section("input");
        match self.take_value("General", "Numlock").as_deref() {
            Some("on") => out.set("numlock", "\"on\""),
            Some("off") => out.set("numlock", "\"off\""),
            _ => {}
        }

        out.section("users");
        out.number("min_uid", self.take_value("Users", "MinimumUid"), defaults.users.min_uid);
        out.number("max_uid", self.take_value("Users", "MaximumUid"), defaults.users.max_uid);
        let hidden = self.take_list("Users", "HideUsers");
        if !hidden.is_empty() {
            out.set("hide", &list(&hidden));
        }
        // SDDM has no such list by default, and Mrrp's replaces the default.
        let usual: Vec<String> = defaults.users.hide_shells.iter().map(|shell| shell.display().to_string()).collect();
        let more: Vec<String> =
            self.take_list("Users", "HideShells").into_iter().filter(|shell| !usual.contains(shell)).collect();
        if !more.is_empty() {
            out.set("hide_shells", &list(&[usual, more].concat()));
        }
        let remember =
            ["RememberLastUser", "RememberLastSession"].map(|key| self.take_bool("Users", key) != Some(false));
        if remember != [true, true] {
            if remember != [false, false] {
                out.comment("SDDM forgets only one of the two. Mrrp remembers the user and the session, or neither.");
            }
            out.set("remember", "false");
        }

        out.section("sessions");
        if self.take_bool("Users", "ReuseSession") == Some(false) {
            out.set("reuse", "false");
        }
        for section in ["Wayland", "X11"] {
            if let Some(Setting { value, chosen: true }) = self.take(section, "SessionCommand") {
                out.comment(&format!("SDDM starts {section} sessions through {}.", printable(&value)));
                out.comment("Mrrp runs no script: \"login-shell\" reads the files of the user's shell.");
                out.comment("environment = \"login-shell\"");
            }
        }

        out.section("autologin");
        if let Some(user) = self.take_value("Autologin", "User") {
            out.set("user", &quoted(&user));
            if let Some(session) = self.take_value("Autologin", "Session") {
                match session_id(&session, system.has_session) {
                    Some(id) => out.set("session", &quoted(id.as_str())),
                    None => out.comment(&format!("{} is no session.", printable(&session))),
                }
            }
            if self.take_bool("Autologin", "Relogin") == Some(true) {
                out.set("again", "true");
            }
        }

        let mut text = String::from("# The equivalent of SDDM's configuration, printed by `mrrp import-sddm`.\n");
        for file in &self.files {
            let _ = writeln!(text, "#   {}", printable(&file.display().to_string()));
        }
        if self.files.is_empty() {
            text += "# SDDM has none on this computer, so this changes nothing.\n";
        }
        text += "\nversion = 1\n";
        text += &out.text;
        text += &self.left_out();
        text
    }

    /// What the administrator has set and Mrrp has no setting for.
    fn left_out(self) -> String {
        let mut text = String::new();
        let left = self.settings.into_iter().filter(|(_, setting)| setting.chosen && !setting.value.is_empty());
        // These say something only if there is an autologin.
        let left = left.filter(|((section, _), _)| section != "Autologin");
        for ((section, key), _) in left {
            if text.is_empty() {
                text += "\n# Left out:\n";
            }
            let why = NOT_NEEDED.iter().find(|(of, name, _)| *of == section && *name == key).map(|(_, _, why)| *why);
            let why = why.unwrap_or("Mrrp has nothing like it");
            let _ = writeln!(text, "#   [{}] {}: {why}", printable(&section), printable(&key));
        }
        text
    }
}

/// The part of the file that sets something. A section without content does
/// not appear.
#[derive(Debug, Default)]
struct Output {
    text: String,
    /// The section that has begun, until something is in it.
    pending: Option<&'static str>,
}

impl Output {
    fn section(&mut self, name: &'static str) {
        self.pending = Some(name);
    }

    fn line(&mut self, line: &str) {
        if let Some(name) = self.pending.take() {
            let _ = write!(self.text, "\n[{name}]\n");
        }
        self.text.push_str(line);
        self.text.push('\n');
    }

    fn set(&mut self, key: &str, value: &str) {
        self.line(&format!("{key} = {value}"));
    }

    fn comment(&mut self, text: &str) {
        self.line(&format!("# {text}"));
    }

    fn number(&mut self, key: &str, value: Option<String>, default: u32) {
        let Some(value) = value else { return };
        match value.parse::<u32>() {
            Ok(number) if number == default => {}
            Ok(number) => self.set(key, &number.to_string()),
            Err(_) => self.comment(&format!("{key}: {} is no number.", printable(&value))),
        }
    }
}

fn list(words: &[String]) -> String {
    let words: Vec<String> = words.iter().map(|word| quoted(word)).collect();
    format!("[{}]", words.join(", "))
}

/// SDDM names a session by its file, with or without `.desktop`, and looks
/// in both folders.
fn session_id(name: &str, exists: fn(&SessionId) -> bool) -> Option<SessionId> {
    let name = name.strip_suffix(".desktop").unwrap_or(name);
    let wayland = SessionId::try_from(name.to_owned()).ok()?;
    let x11 = SessionId::try_from(format!("x11:{name}")).ok().filter(|x11| !exists(&wayland) && exists(x11));
    Some(x11.unwrap_or(wayland))
}

/// For a comment, which ends where the line does.
fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use mrrp_core::config::Numlock;

    use super::*;

    const SYSTEM: System = System {
        has_theme: |name| name == "maya",
        has_file: |file| file == Path::new("/usr/share/sddm/themes/penumbra/theme.conf.user"),
        has_session: |id| matches!(id.as_str(), "mango" | "x11:i3"),
    };

    /// The translation, and what Mrrp makes of it. It must be flawless.
    fn translated(packaged: &str, chosen: &str) -> (String, Config) {
        let mut sddm = Sddm::default();
        sddm.read(packaged, false);
        sddm.read(chosen, true);
        sddm.files.push("/etc/sddm.conf".into());
        let text = sddm.translate(&SYSTEM);
        let mut config = Config::default();
        assert_eq!(config.apply(Path::new("mrrp.toml"), &text), [], "{text}");
        (text, config)
    }

    /// From SDDM 0.21's own `default.conf`, shortened.
    const PACKAGED: &str = "\
[Autologin]\nRelogin=false\nSession=\nUser=\n
[General]\nDisplayServer=x11\nHaltCommand=/usr/bin/systemctl poweroff\nNumlock=none\n
[Theme]\nCurrent=\nCursorSize=\nThemeDir=/usr/share/sddm/themes\n
[Users]\nHideShells=\nHideUsers=\nMaximumUid=60513\nMinimumUid=1000\nRememberLastUser=true\nReuseSession=true\n
[Wayland]\nSessionCommand=/usr/share/sddm/scripts/wayland-session\n
[X11]\nSessionCommand=/usr/share/sddm/scripts/Xsession\nServerArguments=-nolisten tcp\n";

    #[test]
    fn defaults_stay_unsaid() {
        let (text, config) = translated(PACKAGED, "");
        assert_eq!(config, Config::default());
        assert!(text.ends_with("\nversion = 1\n"), "{text}");
    }

    #[test]
    fn everything_with_an_equivalent_arrives() {
        let chosen = "\
[Theme]\nCurrent=maya\nCursorTheme=Breeze \"Light\"\nCursorSize=28\nFont=Inter,10,-1,5,50,0,0,0,0,0\n
[General]\nNumlock=on # for the PIN\n
[Users]\nMinimumUid=500\nMaximumUid=2000\nHideUsers=guest, backup\nHideShells=/usr/bin/git-shell,/usr/bin/false\n\
RememberLastUser=false\nReuseSession=false\n
[Autologin]\nUser=alice\nSession=mango.desktop\nRelogin=true\n";
        let (text, config) = translated(PACKAGED, chosen);
        let mut expected = Config::default();
        expected.greeter.theme = "maya".into();
        expected.cursor.theme = "Breeze \"Light\"".into();
        expected.cursor.size = 28;
        expected.input.numlock = Numlock::On;
        (expected.users.min_uid, expected.users.max_uid) = (500, 2000);
        expected.users.hide = vec!["guest".into(), "backup".into()];
        expected.users.hide_shells =
            ["/usr/bin/nologin", "/usr/bin/false", "/usr/bin/git-shell"].map(Into::into).to_vec();
        expected.users.remember = false;
        expected.sessions.reuse = false;
        expected.autologin.user = Some("alice".into());
        expected.autologin.session = SessionId::try_from("mango".to_owned()).ok();
        expected.autologin.again = true;
        assert_eq!(config, expected, "{text}");
        assert!(text.contains("# font = \"Inter\"\n"), "{text}");
        assert!(!text.contains("Left out"), "{text}");
    }

    #[test]
    fn what_has_no_equivalent_is_named() {
        let chosen = "[General]\nDisplayServer=x11\nGreeterEnvironment=A=B\nNamespaces=/run/netns/a\n
[Theme]\nCurrent=penumbra\n[Wayland]\nSessionCommand=/etc/sddm/session\n[XDisplay]\nServerPath=/usr/bin/X\n";
        let (text, config) = translated(PACKAGED, chosen);
        assert_eq!(config, Config::default());
        for line in [
            "# There is no Mrrp theme called penumbra.\n# theme = \"penumbra\"\n",
            "# SDDM's theme has settings of its own in /usr/share/sddm/themes/penumbra/theme.conf.user.\n",
            "# SDDM starts Wayland sessions through /etc/sddm/session.\n",
            "#   [General] DisplayServer: the login screen needs no display server\n",
            "#   [General] Namespaces: Mrrp has nothing like it\n",
            "#   [X11] ServerPath: there is no X server behind the login screen\n",
        ] {
            assert!(text.contains(line), "{line}in\n{text}");
        }
        // Only a package says so.
        assert!(!text.contains("HaltCommand"), "{text}");
    }

    #[test]
    fn nonsense_stays_a_comment() {
        let chosen = "[Users]\nMinimumUid=many\n[Autologin]\nUser=al\nSession=../x\n[Theme]\nCursorSize=-1\n";
        let (text, _) = translated("", chosen);
        assert!(text.contains("# min_uid: many is no number.\n"), "{text}");
        assert!(text.contains("# ../x is no session.\n"), "{text}");
    }

    #[test]
    fn x11_sessions_get_their_prefix() {
        let id = |name| session_id(name, SYSTEM.has_session).map(String::from);
        assert_eq!(id("i3").as_deref(), Some("x11:i3"));
        assert_eq!(id("i3.desktop").as_deref(), Some("x11:i3"));
        assert_eq!(id("mango").as_deref(), Some("mango"));
        assert_eq!(id("unknown").as_deref(), Some("unknown"));
        assert_eq!(id(".desktop"), None);
    }
}
