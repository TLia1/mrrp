//! The service: whether systemd can run it, whether it starts with the
//! computer, and what there is if it does not.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use mrrp_core::config::Config;
use mrrp_core::control::Request;

use super::{Finding, ask, list};
use crate::control;

const SYSTEMCTL: &str = "/usr/bin/systemctl";
const BUSCTL: &str = "/usr/bin/busctl";
const LDD: &str = "/usr/bin/ldd";

const UNIT: &str = "mrrp.service";

/// What systemd starts for a graphical login, whatever it is.
const DISPLAY_MANAGER: &str = "display-manager.service";

/// Where `systemctl enable` leaves its links.
const UNITS: &str = "/etc/systemd/system";

/// What has a login screen.
const GRAPHICAL: &str = "graphical.target";

/// The first with `RestartMode=direct`, and with descriptors that outlive a
/// service that was stopped.
const OLDEST: u32 = 254;

/// Others of their kind. Most are [`DISPLAY_MANAGER`] if they are enabled, but
/// not all. For `ly@tty2.service`, what counts is before the `@`.
const OTHERS: [&str; 14] = [
    "cosmic-greeter",
    "emptty",
    "entranced",
    "gdm",
    "gdm3",
    "greetd",
    "lemurs",
    "lightdm",
    "lxdm",
    "ly",
    "plasmalogin",
    "sddm",
    "slim",
    "xdm",
];

/// What a service may have for its own good, but not this one: every session
/// comes from it, and would have the same.
const RESTRICTIONS: [&str; 7] = [
    "NoNewPrivileges",
    "PrivateDevices",
    "PrivateTmp",
    "PrivateUsers",
    "ProtectHome",
    "ProtectSystem",
    "RestrictSUIDSGID",
];

/// What else is asked about a unit.
const PROPERTIES: &str = "Id,LoadState,LoadError,NeedDaemonReload,ActiveState,ExecStart,ExecMainStartTimestamp";

/// Where `mrrpd` looks for the others.
const PROGRAMS: [&str; 3] = ["mrrpd", "mrrp-exec", "mrrp-greeter"];
/// Only for `greeter.command`.
const BRIDGE: &str = "mrrp-greetd";

/// A VT that nobody has, as a rule.
const SPARE_GETTY: &str = "autovt@tty3.service";

/// What `systemctl show` says about a unit.
#[derive(Debug, Default)]
struct Unit(BTreeMap<String, String>);

impl Unit {
    fn ask(name: &str) -> Result<Self, String> {
        let properties = format!("--property={PROPERTIES},{}", RESTRICTIONS.join(","));
        ask(SYSTEMCTL, &["show", "--timestamp=unix", &properties, name]).map(|text| Self::parse(&text))
    }

    fn parse(text: &str) -> Self {
        let pairs = text.lines().filter_map(|line| line.split_once('='));
        Self(pairs.map(|(key, value)| (key.to_owned(), value.to_owned())).collect())
    }

    /// Empty if there is no such property.
    fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    fn is_loaded(&self) -> bool {
        self.get("LoadState") == "loaded"
    }

    /// The program that it starts.
    fn program(&self) -> Option<PathBuf> {
        // `{ path=/usr/bin/x ; argv[]=/usr/bin/x ; ... }`
        let path = self.get("ExecStart").split("path=").nth(1)?.split(" ;").next()?;
        Some(PathBuf::from(path))
    }

    /// When that was, in seconds since 1970.
    fn started(&self) -> Option<i64> {
        self.get("ExecMainStartTimestamp").strip_prefix('@')?.parse().ok()
    }
}

/// The version of the systemd that runs.
pub fn version() -> Result<u32, String> {
    let text = ask(SYSTEMCTL, &["show", "--property=Version", "--value"])?;
    parse_version(&text).ok_or_else(|| format!("{SYSTEMCTL} gives {:?} as its version", text.trim()))
}

/// 262 for `262.2-1-arch` and for `262~rc1`.
fn parse_version(text: &str) -> Option<u32> {
    let text = text.trim_start();
    text[..text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len())].parse().ok()
}

pub fn check(config: &Config, version: Result<&u32, &String>) -> Vec<Finding> {
    let mut findings = vec![match version {
        Ok(&version) => judge_version(version),
        // There is nobody to answer the other questions either.
        Err(e) => return vec![Finding::error(format!("systemd does not answer: {e}"), "")],
    }];
    let is_there = match Unit::ask(UNIT) {
        Ok(unit) => {
            findings.extend(judge_unit(&unit));
            if let Some(program) = unit.program().filter(|_| unit.is_loaded()) {
                findings.extend(programs(&program, config.greeter.command.is_some()));
                findings.extend(running(&unit, &program));
            }
            unit.is_loaded()
        }
        Err(e) => {
            findings.push(Finding::error(e, ""));
            false
        }
    };
    if is_there {
        findings.extend(start());
    }
    findings.push(judge_text_logins(text_logins(), &Unit::ask(SPARE_GETTY).unwrap_or_default()));
    findings
}

/// Asks who starts with the computer. Not without a unit of ours: whoever
/// follows the advice would end up with no login screen at all.
fn start() -> Vec<Finding> {
    let target = ask(SYSTEMCTL, &["get-default"]).unwrap_or_default();
    match Unit::ask(DISPLAY_MANAGER) {
        Ok(manager) => judge_boot(&manager, target.trim(), &enabled(Path::new(UNITS))),
        Err(e) => vec![Finding::error(e, "")],
    }
}

/// The names of the units that another one starts because `systemctl enable`
/// was asked to: that puts a link into `multi-user.target.wants` and the like.
fn enabled(units: &Path) -> Vec<String> {
    let names = |folder: &Path| -> Vec<String> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.filter_map(|entry| entry.file_name().into_string().ok()).collect()
    };
    let wants = names(units).into_iter().filter(|name| name.ends_with(".wants"));
    let mut enabled: Vec<String> = wants.flat_map(|folder| names(&units.join(folder))).collect();
    enabled.sort();
    enabled.dedup();
    enabled
}

fn judge_version(version: u32) -> Finding {
    if version < OLDEST {
        let text = format!("systemd {version} is too old: a crash of Mrrp would end in a text login");
        return Finding::error(text, format!("Mrrp needs systemd {OLDEST} or later"));
    }
    Finding::good(format!("systemd {version}"))
}

fn judge_unit(unit: &Unit) -> Vec<Finding> {
    match unit.get("LoadState") {
        "loaded" => {}
        "not-found" => {
            let advice = "Mrrp is not installed: packaging/PKGBUILD makes the package";
            return vec![Finding::error(format!("there is no {UNIT}"), advice)];
        }
        "masked" => {
            return vec![Finding::error(format!("{UNIT} is masked"), format!("sudo systemctl unmask {UNIT}"))];
        }
        _ => {
            let text = format!("systemd cannot use {UNIT}: {}", unit.get("LoadError"));
            return vec![Finding::error(text, format!("systemd-analyze verify {UNIT}"))];
        }
    }
    let mut findings = Vec::new();
    if unit.get("NeedDaemonReload") == "yes" {
        let text = format!("{UNIT} has changed, and systemd does not know yet");
        findings.push(Finding::warning(text, "sudo systemctl daemon-reload"));
    }
    let values = RESTRICTIONS.iter().map(|name| (name, unit.get(name)));
    let restrictions: Vec<String> = values
        .filter(|(_, value)| !matches!(*value, "" | "no"))
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    if !restrictions.is_empty() {
        let text = format!("{UNIT} has {}, and so would every session", list(&restrictions));
        let advice = format!("`sudo` and other programs may fail there. `systemctl cat {UNIT}` shows who has set it");
        findings.push(Finding::error(text, advice));
    }
    if findings.is_empty() {
        findings.push(Finding::good(UNIT));
    }
    findings
}

/// The programs beside `mrrpd`: whether they are there and can be started by
/// those who have to.
fn programs(mrrpd: &Path, has_command: bool) -> Vec<Finding> {
    let folder = mrrpd.parent().unwrap_or(Path::new("/"));
    let mut findings = Vec::new();
    for name in PROGRAMS.into_iter().chain(has_command.then_some(BRIDGE)) {
        let program = folder.join(name);
        let shown = program.display();
        match fs::metadata(&program) {
            Err(e) => findings.push(Finding::error(format!("{shown}: {e}"), "Install Mrrp again")),
            Ok(file) if !file.is_file() || file.permissions().mode() & 0o111 == 0 => {
                findings.push(Finding::error(format!("{shown} is no program"), "Install Mrrp again"));
            }
            Ok(_) => {
                let missing = ask(LDD, &[&program.to_string_lossy()]).map(|text| missing_libraries(&text));
                let missing = missing.unwrap_or_default();
                if !missing.is_empty() {
                    let text = format!("{shown} needs {}, which is not there", list(&missing));
                    // As after an update of the library.
                    findings.push(Finding::error(text, "Build Mrrp again, for the libraries that are installed now"));
                }
            }
        }
    }
    if let Some(closed) = closed_folder(folder) {
        let text = format!("{} is closed to other users", closed.display());
        findings.push(Finding::error(text, "The login screen and each session start a program from there"));
    }
    if findings.is_empty() {
        findings.push(Finding::good(format!("the programs in {}", folder.display())));
    }
    findings
}

/// From what `ldd` prints: `libx.so.1 => not found`.
fn missing_libraries(text: &str) -> Vec<String> {
    let names = text.lines().filter_map(|line| line.split_once("=> not found"));
    names.map(|(name, _)| name.trim().to_owned()).collect()
}

/// The first folder on the way that not everybody may pass.
fn closed_folder(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|folder| fs::metadata(folder).is_ok_and(|folder| folder.mode() & 0o001 == 0))
}

/// If it runs: whether it answers, and whether it is the one that is installed.
fn running(unit: &Unit, program: &Path) -> Option<Finding> {
    let replaced = fs::metadata(program).ok().map(|file| file.ctime());
    match unit.get("ActiveState") {
        "active" | "reloading" => Some(judge_running(unit, replaced, control::tell(&Request::Status).map(drop))),
        "failed" => Some(Finding::error("Mrrp has given up", format!("journalctl --boot --unit={UNIT} says why"))),
        _ => None,
    }
}

/// `replaced` is when the program was installed, in seconds since 1970.
fn judge_running(unit: &Unit, replaced: Option<i64>, answer: Result<(), String>) -> Finding {
    let restart = format!("sudo systemctl restart {UNIT}\nSessions go on. A login screen starts anew");
    if let Err(e) = answer {
        return Finding::error(e, restart);
    }
    if let (Some(started), Some(replaced)) = (unit.started(), replaced)
        && replaced > started
    {
        return Finding::warning("the Mrrp that runs is older than the one that is installed", restart);
    }
    Finding::good("Mrrp runs, and answers")
}

/// Who shows a login screen when the computer has started. `target` is where
/// that ends, and `enabled` is what is started on the way.
fn judge_boot(manager: &Unit, target: &str, enabled: &[String]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let first = manager.get("Id");
    let is_ours = manager.is_loaded() && first == UNIT;
    if is_ours {
        if target == GRAPHICAL {
            findings.push(Finding::good("Mrrp starts with the computer"));
        } else {
            let text = format!("the computer starts to {target}, which has no login screen");
            findings.push(Finding::warning(text, format!("sudo systemctl set-default {GRAPHICAL}")));
        }
    } else if manager.is_loaded() {
        let text = format!("{first} starts with the computer, and not Mrrp");
        let advice = format!("To change that:\nsudo systemctl disable {first}\nsudo systemctl enable {UNIT}");
        findings.push(Finding::warning(text, advice));
    } else {
        let advice = format!("sudo systemctl enable {UNIT}");
        findings.push(Finding::warning("no login screen starts with the computer", advice));
    }
    for name in enabled.iter().filter(|name| *name != first) {
        let program = name.trim_end_matches(".service").split('@').next().unwrap_or_default();
        if OTHERS.contains(&program) {
            let text = format!("{name} starts with the computer too, and two login screens get in each other's way");
            findings.push(Finding::warning(text, format!("sudo systemctl disable {name}")));
        }
    }
    findings
}

/// Up to which VT logind starts a text login for whoever goes there.
fn text_logins() -> Option<u32> {
    let logind = "org.freedesktop.login1";
    let arguments = ["get-property", logind, "/org/freedesktop/login1", "org.freedesktop.login1.Manager", "NAutoVTs"];
    // `u 6`
    ask(BUSCTL, &arguments).ok()?.split_whitespace().nth(1)?.parse().ok()
}

fn judge_text_logins(last: Option<u32>, getty: &Unit) -> Finding {
    let text = "no other VT has a text login, for the day when the login screen does not work";
    match last {
        None => Finding::warning("logind does not say whether other VTs have a text login", ""),
        // VT 1 is the login screen's.
        Some(0 | 1) => Finding::warning(text, "Set NAutoVTs=6 in /etc/systemd/logind.conf"),
        Some(_) if getty.get("LoadState") == "masked" => {
            Finding::warning(text, "sudo systemctl unmask autovt@.service getty@.service")
        }
        Some(_) if !getty.is_loaded() => Finding::warning(text, "sudo systemctl enable getty@.service"),
        Some(last) => Finding::good(format!("a text login on the VTs up to {last}, with Ctrl+Alt+F{last}")),
    }
}

#[cfg(test)]
mod tests {
    use mrrp_core::config::Severity::{Error, Warning};

    use super::super::tests::complaints;
    use super::*;

    const OURS: &str = "Id=mrrp.service\nLoadState=loaded\nNeedDaemonReload=no\nActiveState=active\n\
        ExecStart={ path=/usr/lib/mrrp/mrrpd ; argv[]=/usr/lib/mrrp/mrrpd ; ignore_errors=no ; pid=7 }\n\
        ExecMainStartTimestamp=@1000\nNoNewPrivileges=no\nPrivateTmp=no\nProtectSystem=no\n";

    #[test]
    fn versions_have_all_kinds_of_ends() {
        for text in ["262.2-1-arch\n", "262", "262~rc1-1"] {
            assert_eq!(parse_version(text), Some(262), "{text}");
        }
        assert_eq!(parse_version("systemd"), None);
        assert_eq!(judge_version(253).severity, Some(Error));
        assert_eq!(judge_version(254).severity, None);
    }

    #[test]
    fn a_unit_is_understood() {
        let unit = Unit::parse(OURS);
        assert_eq!(unit.program().as_deref(), Some(Path::new("/usr/lib/mrrp/mrrpd")));
        assert_eq!(unit.started(), Some(1000));
        assert_eq!(complaints(&judge_unit(&unit)), []);
        assert_eq!(Unit::parse("LoadState=not-found\nExecStart=\n").program(), None);
    }

    #[test]
    fn what_a_session_would_inherit_is_an_error() {
        let unit =
            Unit::parse(&OURS.replace("NoNewPrivileges=no", "NoNewPrivileges=yes").replace("System=no", "System=full"));
        let findings = judge_unit(&unit);
        let text = "mrrp.service has NoNewPrivileges=yes and ProtectSystem=full, and so would every session";
        assert_eq!(complaints(&findings), [(Error, text)]);
    }

    #[test]
    fn a_unit_that_is_not_there_is_an_error() {
        for (state, text) in [
            ("not-found", "there is no mrrp.service"),
            ("masked", "mrrp.service is masked"),
            ("bad-setting", "systemd cannot use mrrp.service: why"),
        ] {
            let unit = Unit::parse(&format!("LoadState={state}\nLoadError=why\n"));
            assert_eq!(complaints(&judge_unit(&unit)), [(Error, text)]);
        }
    }

    #[test]
    fn one_login_screen_starts_with_the_computer() {
        let enabled = "getty@tty1.service bluetooth.service";
        let judge = |manager: &str, target: &str, enabled: &str| {
            let enabled: Vec<String> = enabled.split_whitespace().map(str::to_owned).collect();
            judge_boot(&Unit::parse(manager), target, &enabled)
        };
        assert_eq!(complaints(&judge(OURS, GRAPHICAL, enabled)), []);
        let findings = judge(OURS, "multi-user.target", enabled);
        let text = "the computer starts to multi-user.target, which has no login screen";
        assert_eq!(complaints(&findings), [(Warning, text)]);

        // It is the same one, so there is nothing more to say about it.
        let findings = judge("Id=sddm.service\nLoadState=loaded\n", GRAPHICAL, "sddm.service");
        assert_eq!(complaints(&findings), [(Warning, "sddm.service starts with the computer, and not Mrrp")]);
        assert!(findings[0].advice.contains("disable sddm.service\n"), "{findings:?}");
        let findings = judge("Id=display-manager.service\nLoadState=not-found\n", GRAPHICAL, "");
        assert_eq!(complaints(&findings), [(Warning, "no login screen starts with the computer")]);

        let findings = judge(OURS, GRAPHICAL, "ly@tty2.service lylyly.service");
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[1].advice, "sudo systemctl disable ly@tty2.service");
    }

    #[test]
    fn links_say_what_is_enabled() {
        let folder = std::env::temp_dir().join(format!("mrrp-cli-units-{}", std::process::id()));
        for (wants, name) in [("a.target.wants", "x.service"), ("b.target.wants", "x.service"), ("c.d", "no.conf")] {
            fs::create_dir_all(folder.join(wants)).unwrap();
            fs::write(folder.join(wants).join(name), "").unwrap();
        }
        assert_eq!(enabled(&folder), ["x.service"]);
        assert_eq!(enabled(&folder.join("none")), [""; 0]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_update_is_noticed() {
        let unit = Unit::parse(OURS);
        assert_eq!(judge_running(&unit, Some(1000), Ok(())).severity, None);
        assert_eq!(judge_running(&unit, Some(1001), Ok(())).severity, Some(Warning));
        assert_eq!(judge_running(&unit, None, Ok(())).severity, None);
        assert_eq!(judge_running(&unit, Some(999), Err("it has hung up".to_owned())).severity, Some(Error));
    }

    #[test]
    fn there_is_another_way_in() {
        let getty = Unit::parse("LoadState=loaded\n");
        assert_eq!(judge_text_logins(Some(6), &getty).severity, None);
        for last in [None, Some(0), Some(1)] {
            assert_eq!(judge_text_logins(last, &getty).severity, Some(Warning), "{last:?}");
        }
        let masked = judge_text_logins(Some(6), &Unit::parse("LoadState=masked\n"));
        assert!(masked.advice.contains("unmask"), "{masked:?}");
        assert_eq!(judge_text_logins(Some(6), &Unit::default()).severity, Some(Warning));
    }

    #[test]
    fn libraries_that_are_gone_are_named() {
        let text =
            "\tlinux-vdso.so.1 (0x0000)\n\tlibinput.so.10 => not found\n\tlibc.so.6 => /usr/lib/libc.so.6 (0x0)\n";
        assert_eq!(missing_libraries(text), ["libinput.so.10"]);
        assert_eq!(missing_libraries("\tnot a dynamic executable\n"), [""; 0]);
    }

    #[test]
    fn programs_are_looked_for_beside_the_first() {
        let folder = std::env::temp_dir().join(format!("mrrp-cli-programs-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for name in ["mrrpd", "mrrp-exec"] {
            fs::copy("/bin/sh", folder.join(name)).unwrap();
        }
        fs::write(folder.join("mrrp-greeter"), "").unwrap();
        let text = |has_command| {
            let findings = programs(&folder.join("mrrpd"), has_command);
            complaints(&findings).iter().map(|(_, text)| (*text).to_owned()).collect::<Vec<_>>().join("\n")
        };
        assert!(text(false).ends_with("mrrp-greeter is no program"), "{}", text(false));
        assert!(text(true).contains("mrrp-greetd: No such file"), "{}", text(true));
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(closed_folder(&folder.join("x")), Some(folder.as_path()));
        fs::remove_dir_all(folder).unwrap();
    }
}
