//! Who can log in, and to what.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use mrrp_core::config::{Config, DefaultSession, UserList};
use mrrp_core::session::{self, Kind, Locale, Session};
use mrrp_sys::user::User;

use super::{Finding, list};

/// Who the login screen runs as, and where it keeps its pictures.
const GREETER: &str = "mrrp";
const CACHE: &str = "/var/cache/mrrp";

/// The shells that PAM accepts.
const SHELLS: &str = "/etc/shells";

/// `wants_known_shell`: PAM refuses those whose shell is not in [`SHELLS`].
pub fn check(config: &Config, wants_known_shell: bool) -> Vec<Finding> {
    let mut findings = vec![match User::by_name(GREETER) {
        Ok(user) => judge_greeter(user.as_ref(), fs::metadata(CACHE).ok().map(|cache| cache.uid())),
        Err(e) => Finding::error(format!("looking up the user {GREETER}: {e}"), ""),
    }];
    match User::all() {
        Ok(users) => {
            // Nobody is refused because of a file that cannot be read here.
            let shells = fs::read_to_string(SHELLS).ok().filter(|_| wants_known_shell);
            findings.extend(judge_users(config, &users, shells.as_deref()));
        }
        Err(e) => findings.push(Finding::error(format!("listing the users: {e}"), "")),
    }
    let (sessions, broken) = session::installed(&Locale::system());
    findings.extend(judge_sessions(config, &sessions));
    for (file, why) in broken {
        findings.push(Finding::warning(format!("{}: {why}", file.display()), "The login screen leaves it out"));
    }
    findings
}

/// `cache` is the owner of [`CACHE`].
fn judge_greeter(user: Option<&User>, cache: Option<u32>) -> Finding {
    let Some(user) = user else {
        return Finding::error(format!("there is no user {GREETER}"), "sudo systemd-sysusers mrrp.conf");
    };
    if user.uid == 0 || user.gid == 0 {
        return Finding::error(format!("the user {GREETER} is root"), "The login screen does not start as root");
    }
    let create = "The login screen starts more slowly without it\nsudo systemd-tmpfiles --create mrrp.conf";
    match cache {
        None => Finding::warning(format!("{CACHE} is missing"), create),
        Some(owner) if owner != user.uid => Finding::warning(format!("{CACHE} does not belong to {GREETER}"), create),
        Some(_) => Finding::good(format!("the user {GREETER}, and {CACHE}")),
    }
}

fn judge_users(config: &Config, all: &[User], shells: Option<&str>) -> Vec<Finding> {
    let people: Vec<&User> =
        all.iter().filter(|user| config.users.includes(&user.name, user.uid, &user.shell)).collect();
    let mut findings = Vec::new();
    if let Some(name) = &config.autologin.user
        && !all.iter().any(|user| user.name == *name)
        // One that comes from a server need not be in the list.
        && User::by_name(name).is_ok_and(|user| user.is_none())
    {
        findings.push(Finding::error(format!("autologin.user: there is no user {name}"), ""));
    }
    let is_known = |shell: &Path| {
        shells.is_none_or(|shells| shells.lines().any(|line| !line.starts_with('#') && Path::new(line.trim()) == shell))
    };
    for User { name, shell, .. } in people.iter().filter(|user| !is_known(&user.shell)) {
        let shell = shell.display();
        let text = format!("{name} cannot log in: {shell} is not in {SHELLS}");
        findings.push(Finding::error(text, format!("echo {shell} | sudo tee --append {SHELLS}")));
    }
    if people.is_empty() && config.users.list != UserList::Never {
        let advice = "A name can be typed all the same. [users] in mrrp.toml says who is listed";
        findings.push(Finding::warning("the login screen has no user to offer", advice));
    }
    if findings.is_empty() {
        let names: Vec<&str> = people.iter().map(|user| user.name.as_str()).collect();
        findings.push(Finding::good(match names.len() {
            0 => "the login screen names nobody, as mrrp.toml says".to_owned(),
            1..=5 => format!("can log in: {}", list(&names)),
            count => format!("{count} users can log in"),
        }));
    }
    findings
}

fn judge_sessions(config: &Config, installed: &[Session]) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let DefaultSession::This(id) = &config.sessions.default
        && !installed.iter().any(|session| session.id == *id)
    {
        let text = format!("sessions.default: {id} is not installed");
        findings.push(Finding::warning(text, "The login screen offers the others"));
    }
    let offered: Vec<&str> = installed
        .iter()
        .filter(|session| config.sessions.includes(session))
        .map(|session| session.label.as_str())
        .collect();
    if !offered.is_empty() {
        findings.push(Finding::good(format!("sessions: {}", list(&offered))));
    } else if installed.iter().any(|session| session.id.kind() == Kind::X11) {
        let text = "there are only X11 sessions, which Mrrp cannot start yet";
        findings.push(Finding::error(text, "Install a Wayland session"));
    } else {
        findings.push(Finding::error("there is no session to log in to", "Install a desktop with a Wayland session"));
    }
    findings
}

#[cfg(test)]
mod tests {
    use mrrp_core::config::Severity::{Error, Warning};
    use mrrp_core::session::SessionId;

    use super::super::tests::complaints;
    use super::*;

    fn user(name: &str, uid: u32, shell: &str) -> User {
        User { name: name.to_owned(), full_name: None, uid, gid: uid, home: "/".into(), shell: shell.into() }
    }

    fn session(id: &str) -> Session {
        Session {
            id: SessionId::try_from(id.to_owned()).unwrap(),
            label: id.to_uppercase(),
            program: id.to_owned(),
            args: Vec::new(),
            desktop_names: Vec::new(),
            listed: true,
        }
    }

    #[test]
    fn the_login_screen_needs_a_user_of_its_own() {
        let mrrp = user(GREETER, 953, "/usr/bin/nologin");
        assert_eq!(judge_greeter(Some(&mrrp), Some(953)).severity, None);
        assert_eq!(judge_greeter(Some(&mrrp), Some(0)).severity, Some(Warning));
        assert_eq!(judge_greeter(Some(&mrrp), None).severity, Some(Warning));
        assert_eq!(judge_greeter(None, None).severity, Some(Error));
        assert_eq!(judge_greeter(Some(&user(GREETER, 0, "/bin/sh")), Some(0)).severity, Some(Error));
    }

    #[test]
    fn a_shell_that_pam_does_not_know_keeps_somebody_out() {
        let users = [user("root", 0, "/bin/sh"), user("alice", 1000, "/usr/bin/fish"), user("bob", 1001, "/bin/bash")];
        let judge = |shells| judge_users(&Config::default(), &users, shells);
        let text = "alice cannot log in: /usr/bin/fish is not in /etc/shells";
        let findings = judge(Some("# /usr/bin/fish\n/bin/bash\n"));
        assert_eq!(complaints(&findings), [(Error, text)]);
        assert_eq!(judge(Some("/bin/bash\n/usr/bin/fish\n")), [Finding::good("can log in: alice and bob")]);
        assert_eq!(complaints(&judge(None)), [], "PAM does not ask");
    }

    #[test]
    fn nobody_to_offer_is_worth_a_word() {
        let mut config = Config::default();
        let root = [user("root", 0, "/bin/sh")];
        assert_eq!(judge_users(&config, &root, None)[0].severity, Some(Warning));
        config.users.list = UserList::Never;
        assert_eq!(judge_users(&config, &root, None)[0].severity, None);
        config.autologin.user = Some("mrrp-no-such-user".to_owned());
        let findings = judge_users(&config, &root, None);
        assert_eq!(complaints(&findings), [(Error, "autologin.user: there is no user mrrp-no-such-user")]);
    }

    #[test]
    fn there_has_to_be_a_session() {
        let mut config = Config::default();
        let both = [session("mango"), session("x11:plasma")];
        assert_eq!(judge_sessions(&config, &both), [Finding::good("sessions: MANGO")]);
        assert_eq!(judge_sessions(&config, &both[1..])[0].severity, Some(Error));
        assert_eq!(judge_sessions(&config, &[])[0].severity, Some(Error));
        config.sessions.default = DefaultSession::This(session("sway").id);
        let findings = judge_sessions(&config, &both);
        assert_eq!(complaints(&findings), [(Warning, "sessions.default: sway is not installed")]);
    }
}
