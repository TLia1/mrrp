//! PAM's rules for Mrrp: whether they are there, and whether all that they
//! name is. The rules of one distribution seldom fit another.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mrrp_core::config::Config;

use super::{Finding, list};

/// Where PAM looks for rules. The first file wins.
const FOLDERS: [&str; 2] = ["/etc/pam.d", "/usr/lib/pam.d"];

/// Where libraries are, and the folder there that has PAM's modules. Debian
/// has one more on the way, such as `x86_64-linux-gnu`.
const LIBRARIES: [&str; 2] = ["/usr/lib", "/usr/lib64"];
const MODULES: &str = "security";
const DEBIANS: &str = "-linux-gnu";

const LOGIN: &str = "mrrp";
const GREETER: &str = "mrrp-greeter";
const AUTOLOGIN: &str = "mrrp-autologin";

/// The four stacks that a service has.
const KINDS: [&str; 4] = ["auth", "account", "password", "session"];

/// Tells logind about the session. Without it there is no desktop, since
/// nobody gives that the graphics card.
const LOGIND: &str = "pam_systemd.so";

/// Refuses everybody whose shell is not in `/etc/shells`.
const SHELLS: &str = "pam_shells.so";

/// The class that packages ask for, and the first systemd that knows it.
const LIGHT_CLASS: &str = "class=user-light";
const LIGHT_CLASS_SINCE: u32 = 258;

/// Files may include each other. libpam gives up at this depth.
const DEEPEST: usize = 32;

/// A line of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    /// One of [`KINDS`]. None: all of them, for Debian's `@include`.
    kind: Option<String>,
    /// It begins with a `-`: nobody minds if the module is not there.
    may_be_missing: bool,
    control: String,
    /// Or the name of another file.
    module: String,
    arguments: Vec<String>,
    line: usize,
}

impl Rule {
    fn includes(&self) -> bool {
        matches!(self.control.as_str(), "include" | "substack" | "@include")
    }

    /// Whether it makes no difference if the module fails.
    fn is_optional(&self) -> bool {
        matches!(self.control.as_str(), "optional" | "sufficient") || self.control.contains("default=ignore")
    }
}

/// What has the rules and modules of a computer.
trait System {
    /// The file with the rules of a service.
    fn rules(&self, service: &str) -> Option<(PathBuf, String)>;
    fn has_module(&self, name: &str) -> bool;
}

struct ThisComputer {
    /// The folders with modules.
    modules: Vec<PathBuf>,
}

impl ThisComputer {
    fn new() -> Self {
        let is_debians = |folder: &PathBuf| folder.to_string_lossy().contains(DEBIANS);
        let mut modules = Vec::new();
        for library in LIBRARIES.map(Path::new) {
            let below = fs::read_dir(library).into_iter().flatten().flatten().map(|entry| entry.path());
            modules.extend(below.filter(is_debians).chain([library.to_owned()]).map(|folder| folder.join(MODULES)));
        }
        Self { modules }
    }
}

impl System for ThisComputer {
    fn rules(&self, service: &str) -> Option<(PathBuf, String)> {
        FOLDERS.iter().map(|folder| Path::new(folder).join(service)).find_map(|file| {
            let text = fs::read_to_string(&file).ok()?;
            Some((file, text))
        })
    }

    fn has_module(&self, name: &str) -> bool {
        // A full path replaces the folder.
        self.modules.iter().any(|folder| folder.join(name).exists())
    }
}

/// Also returns whether PAM wants to know everybody's shell.
pub fn check(config: &Config, systemd: Option<u32>) -> (Vec<Finding>, bool) {
    judge(&ThisComputer::new(), config.autologin.user.is_some(), systemd)
}

fn judge(system: &impl System, has_autologin: bool, systemd: Option<u32>) -> (Vec<Finding>, bool) {
    // By place: the three services have most of their rules in common.
    let mut found: BTreeMap<(PathBuf, usize), Finding> = BTreeMap::new();
    let mut wants_known_shell = false;
    for service in [LOGIN, GREETER, AUTOLOGIN] {
        let Some((file, _)) = system.rules(service) else {
            let file = Path::new(FOLDERS[0]).join(service);
            let text = format!("{} is missing", file.display());
            let finding = if service == AUTOLOGIN && !has_autologin {
                Finding::warning(text, "Nothing needs it before [autologin] in mrrp.toml names a user")
            } else {
                Finding::error(text, "Nobody can log in without it. The package of Mrrp has one")
            };
            found.insert((file, 0), finding);
            continue;
        };
        let mut tells_logind = false;
        for kind in KINDS {
            follow(system, service, kind, 0, &mut |file, rule| {
                let here = || (file.to_owned(), rule.line);
                if rule.includes() {
                    let text = format!("{}:{}: there are no rules called {}", file.display(), rule.line, rule.module);
                    let advice = "The files in packaging/pam.d are for Arch. Other distributions need their own";
                    found.insert(here(), Finding::error(text, advice));
                    return;
                }
                let name = rule.module.rsplit('/').next().unwrap_or_default();
                if !system.has_module(&rule.module) {
                    if !rule.may_be_missing {
                        found.entry(here()).or_insert_with(|| judge_missing(file, rule));
                    }
                    return;
                }
                tells_logind |= kind == "session" && name == LOGIND;
                wants_known_shell |= service == LOGIN && name == SHELLS;
                if service == GREETER
                    && name == LOGIND
                    && rule.arguments.iter().any(|argument| argument == LIGHT_CLASS)
                    && let Some(version) = systemd.filter(|version| *version < LIGHT_CLASS_SINCE)
                {
                    let text = format!("{}:{}: systemd {version} knows no {LIGHT_CLASS}", file.display(), rule.line);
                    let advice = format!("Write class=greeter there. The other needs systemd {LIGHT_CLASS_SINCE}");
                    found.insert(here(), Finding::error(text, advice));
                }
            });
        }
        if !tells_logind {
            let text = format!("{}: no rule for sessions has {LOGIND}", file.display());
            let advice = "logind would not know about the session, and it could not draw anything";
            found.insert((file, 0), Finding::error(text, advice));
        }
    }
    let mut findings: Vec<Finding> = found.into_values().collect();
    if findings.is_empty() {
        findings.push(Finding::good(format!("the PAM rules {}", list(&[LOGIN, GREETER, AUTOLOGIN]))));
    }
    (findings, wants_known_shell)
}

fn judge_missing(file: &Path, rule: &Rule) -> Finding {
    let text = format!("{}:{}: {} is not installed", file.display(), rule.line, rule.module);
    if rule.is_optional() {
        Finding::warning(text, "PAM goes on without it, and complains in the journal")
    } else {
        Finding::error(text, "PAM refuses everybody because of that")
    }
}

/// Calls `on_rule` for each rule of one kind that counts for a service, in
/// order, with the file that has it. One that includes another file is
/// replaced by what that has, and only named if there is none.
fn follow(system: &impl System, service: &str, kind: &str, depth: usize, on_rule: &mut impl FnMut(&Path, &Rule)) {
    let Some((file, text)) = system.rules(service) else { return };
    for rule in read(&text) {
        if rule.kind.as_ref().is_some_and(|other| other != kind) {
            continue;
        }
        if rule.includes() && depth < DEEPEST && system.rules(&rule.module).is_some() {
            follow(system, &rule.module, kind, depth + 1, on_rule);
        } else {
            on_rule(&file, &rule);
        }
    }
}

/// The rules in a file, as pam.conf(5) describes them. What is none is left out.
fn read(text: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, first)) = lines.next() {
        let mut line = without_comment(first).to_owned();
        // It goes on in the next one.
        while line.ends_with('\\') {
            line.pop();
            line.push(' ');
            line.push_str(lines.next().map_or("", |(_, next)| without_comment(next)));
        }
        rules.extend(parse(line.trim(), index + 1));
    }
    rules
}

fn without_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or_default().trim_end()
}

fn parse(text: &str, line: usize) -> Option<Rule> {
    let (first, rest) = split_word(text)?;
    if first == "@include" {
        let (module, _) = split_word(rest)?;
        let (control, module) = (first.to_owned(), module.to_owned());
        return Some(Rule { kind: None, may_be_missing: false, control, module, arguments: Vec::new(), line });
    }
    let kind = first.trim_start_matches('-').to_ascii_lowercase();
    let (control, rest) = split_word(rest)?;
    let (module, rest) = split_word(rest)?;
    Some(Rule {
        kind: Some(kind),
        may_be_missing: first.starts_with('-'),
        control: control.to_ascii_lowercase(),
        module: module.to_owned(),
        arguments: std::iter::successors(split_word(rest), |(_, rest)| split_word(rest))
            .map(|(word, _)| word.to_owned())
            .collect(),
        line,
    })
}

/// The first word, and what comes after it. Brackets keep words together.
fn split_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let end = match text.strip_prefix('[') {
        Some(inside) => inside.find(']').map_or(text.len(), |end| end + 2),
        None => text.find(char::is_whitespace).unwrap_or(text.len()),
    };
    (end > 0).then(|| text.split_at(end))
}

#[cfg(test)]
mod tests {
    use mrrp_core::config::Severity::{Error, Warning};

    use super::super::tests::complaints;
    use super::*;

    const OURS: [(&str, &str); 3] = [
        (LOGIN, include_str!("../../../../packaging/pam.d/mrrp")),
        (GREETER, include_str!("../../../../packaging/pam.d/mrrp-greeter")),
        (AUTOLOGIN, include_str!("../../../../packaging/pam.d/mrrp-autologin")),
    ];

    /// Shortened. `pam_shells.so` is in no other file.
    const SYSTEM_LOGIN: &str = "auth required pam_shells.so
auth include system-auth
account include system-auth
password include system-auth
session optional pam_loginuid.so
session include system-auth
-session optional pam_systemd.so
";
    const SYSTEM_AUTH: &str = "auth [success=1 default=bad] pam_unix.so try_first_pass \\
    nullok # no password is one too
auth [default=die] pam_faillock.so authfail
account required pam_unix.so
password required pam_unix.so
session required pam_unix.so
session optional pam_extra.so
";

    struct Computer {
        files: BTreeMap<&'static str, String>,
        missing: Vec<&'static str>,
    }

    impl Computer {
        fn arch() -> Self {
            let files = OURS.into_iter().chain([("system-login", SYSTEM_LOGIN), ("system-auth", SYSTEM_AUTH)]);
            // As on most computers, without one of the two keyrings.
            let files = files.map(|(name, text)| (name, text.to_owned())).collect();
            Self { files, missing: vec!["pam_kwallet5.so"] }
        }

        fn judge(&self) -> (Vec<Finding>, bool) {
            judge(self, false, Some(262))
        }
    }

    impl System for Computer {
        fn rules(&self, service: &str) -> Option<(PathBuf, String)> {
            Some((Path::new("/etc/pam.d").join(service), self.files.get(service)?.clone()))
        }

        fn has_module(&self, name: &str) -> bool {
            !self.missing.contains(&name)
        }
    }

    #[test]
    fn rules_are_read() {
        let rules = read(SYSTEM_AUTH);
        assert_eq!(rules.len(), 6);
        assert_eq!(rules[0].control, "[success=1 default=bad]");
        assert_eq!((rules[0].module.as_str(), rules[0].line), ("pam_unix.so", 1));
        assert_eq!(rules[0].arguments, ["try_first_pass", "nullok"]);
        assert_eq!(rules[1].line, 3);
        assert!(rules[1..].iter().all(|rule| !rule.may_be_missing));
        assert!(read("#%PAM-1.0\n\nauth\nauth required\n").is_empty());
        let include = &read("@include common-auth\n")[0];
        assert!(include.includes() && include.kind.is_none() && include.module == "common-auth");
    }

    #[test]
    fn our_own_rules_fit_arch() {
        let (findings, wants_known_shell) = Computer::arch().judge();
        assert_eq!(complaints(&findings), []);
        assert!(wants_known_shell);
    }

    #[test]
    fn a_missing_file_is_an_error_if_somebody_needs_it() {
        let mut computer = Computer::arch();
        computer.files.remove(AUTOLOGIN);
        assert_eq!(complaints(&computer.judge().0), [(Warning, "/etc/pam.d/mrrp-autologin is missing")]);
        assert_eq!(judge(&computer, true, None).0[0].severity, Some(Error));
        computer.files.remove(LOGIN);
        assert_eq!(complaints(&computer.judge().0)[0], (Error, "/etc/pam.d/mrrp is missing"));
    }

    #[test]
    fn rules_for_another_distribution_are_noticed() {
        let mut computer = Computer::arch();
        computer.files.remove("system-login");
        let (findings, _) = computer.judge();
        let found = complaints(&findings);
        assert!(found.contains(&(Error, "/etc/pam.d/mrrp:2: there are no rules called system-login")), "{found:?}");
        assert!(found.contains(&(Error, "/etc/pam.d/mrrp: no rule for sessions has pam_systemd.so")), "{found:?}");
    }

    #[test]
    fn a_missing_module_matters_if_its_rule_does() {
        let mut computer = Computer::arch();
        computer.missing.extend(["pam_unix.so", "pam_extra.so"]);
        let (findings, _) = computer.judge();
        // Once, although two services have the same rules.
        let unix = |line| format!("/etc/pam.d/system-auth:{line}: pam_unix.so is not installed");
        let extra = "/etc/pam.d/system-auth:7: pam_extra.so is not installed";
        let unix = [1, 4, 5, 6].map(unix);
        let mut expected: Vec<(_, &str)> = unix.iter().map(|text| (Error, text.as_str())).collect();
        expected.push((Warning, extra));
        assert_eq!(complaints(&findings), expected);
    }

    #[test]
    fn logind_has_to_hear_of_sessions() {
        let mut computer = Computer::arch();
        // Its line begins with a `-`, so PAM says nothing.
        computer.missing.push(LOGIND);
        let (findings, _) = computer.judge();
        let found = complaints(&findings);
        for file in ["mrrp", "mrrp-autologin", "mrrp-greeter"] {
            let text = format!("/etc/pam.d/{file}: no rule for sessions has pam_systemd.so");
            assert!(found.contains(&(Error, text.as_str())), "{found:?}");
        }
    }

    #[test]
    fn an_older_systemd_needs_another_class() {
        let judge = |version| judge(&Computer::arch(), false, version).0;
        assert_eq!(
            complaints(&judge(Some(257))),
            [(Error, "/etc/pam.d/mrrp-greeter:9: systemd 257 knows no class=user-light")]
        );
        assert_eq!(complaints(&judge(Some(258))), []);
        assert_eq!(complaints(&judge(None)), []);
    }

    #[test]
    fn files_that_include_each_other_end() {
        let mut computer = Computer::arch();
        computer.files.insert("system-auth", "auth include system-login\n".to_owned());
        computer.judge();
    }
}
