//! `mrrp doctor`: whether this computer has all that Mrrp needs, before
//! somebody stands in front of a login screen that does not work.
//!
//! It only looks, and needs no rights for that. Each part asks the system and
//! leaves the judgement to functions that know of no system, so that the
//! tests can have any computer they like.

mod keyboard;
mod pam;
mod people;
mod screen;
mod service;

use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use mrrp_core::config::{Config, FOLDER, MAIN_FILE, Problem, Severity};

use crate::theme;

/// One thing that was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    /// None: there is nothing wrong with it.
    severity: Option<Severity>,
    text: String,
    /// What to do about it. Empty if there is nothing to do.
    advice: String,
}

impl Finding {
    fn good(text: impl Into<String>) -> Self {
        Self { severity: None, text: text.into(), advice: String::new() }
    }

    /// Something is missing or different, but people can log in.
    fn warning(text: impl Into<String>, advice: impl Into<String>) -> Self {
        Self { severity: Some(Severity::Warning), text: text.into(), advice: advice.into() }
    }

    /// It keeps somebody out, or takes the login screen away.
    fn error(text: impl Into<String>, advice: impl Into<String>) -> Self {
        Self { severity: Some(Severity::Error), text: text.into(), advice: advice.into() }
    }
}

/// Looks at everything. Fails if something is an error, as `mrrp check` does.
pub fn run() -> (String, ExitCode) {
    let (config, mut problems) = Config::load();
    problems.extend(theme::check(&config, &Path::new(FOLDER).join(MAIN_FILE)));
    let version = service::version();

    let mut findings = service::check(&config, version.as_ref());
    let (rules, wants_known_shell) = pam::check(&config, version.ok());
    findings.extend(rules);
    findings.extend(people::check(&config, wants_known_shell));
    findings.extend(screen::check(&config));
    findings.extend(keyboard::check(&config));
    findings.push(configuration(&config.greeter.theme, &problems));
    report(&findings)
}

fn configuration(theme: &str, problems: &[Problem]) -> Finding {
    let advice = "`mrrp check` shows where";
    let errors = problems.iter().filter(|problem| problem.severity == Severity::Error).count();
    match (errors, problems.len()) {
        (0, 0) => Finding::good(format!("the configuration, with the theme {theme}")),
        (0, _) => Finding::warning("something in the configuration has no effect", advice),
        _ => Finding::error("there are mistakes in the configuration", advice),
    }
}

fn report(findings: &[Finding]) -> (String, ExitCode) {
    let mut text = String::new();
    for Finding { severity, text: what, advice } in findings {
        let mark = match severity {
            None => "ok",
            Some(Severity::Warning) => "warning",
            Some(Severity::Error) => "error",
        };
        text += &format!("{mark:<9}{what}\n");
        text.extend(advice.lines().map(|line| format!("{:<9}{line}\n", "")));
    }
    text.push('\n');
    let count = |severity| findings.iter().filter(|finding| finding.severity == Some(severity)).count();
    let (total, code) = crate::total(count(Severity::Error), count(Severity::Warning));
    (text + &total, code)
}

/// What a program prints, in English. Its complaint if it fails.
fn ask(program: &str, arguments: &[&str]) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(arguments).env("LC_ALL", "C.UTF-8").stdin(Stdio::null());
    let output = command.output().map_err(|e| format!("{program}: {e}"))?;
    if !output.status.success() {
        let complaint = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program}: {}", complaint.lines().next().unwrap_or("it has failed")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `a`, `a and b`, `a, b and c`.
fn list<T: AsRef<str>>(words: &[T]) -> String {
    match words {
        [] => String::new(),
        [only] => only.as_ref().to_owned(),
        [first @ .., last] => {
            let first: Vec<&str> = first.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", first.join(", "), last.as_ref())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The texts of those that are not good.
    pub fn complaints(findings: &[Finding]) -> Vec<(Severity, &str)> {
        findings.iter().filter_map(|finding| Some((finding.severity?, finding.text.as_str()))).collect()
    }

    #[test]
    fn a_report_can_be_read() {
        let good = Finding::good("systemd 262");
        let warning = Finding::warning("nothing is perfect", "leave it");
        assert_eq!(
            report(std::slice::from_ref(&good)),
            ("ok       systemd 262\n\nNo problems.\n".to_owned(), ExitCode::SUCCESS)
        );
        let (text, code) = report(&[good.clone(), warning.clone()]);
        assert_eq!(text, "ok       systemd 262\nwarning  nothing is perfect\n         leave it\n\n1 warning.\n");
        assert_eq!(code, ExitCode::SUCCESS);
        let (text, code) = report(&[Finding::error("it burns", "run:\nfast"), warning, good]);
        assert!(text.starts_with("error    it burns\n         run:\n         fast\n"), "{text}");
        assert!(text.ends_with("\n1 error, 1 warning.\n"), "{text}");
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn mistakes_in_the_configuration_count_by_the_worst() {
        let problem = |severity| Problem { file: "mrrp.toml".into(), place: None, severity, message: String::new() };
        let (warning, error) = (problem(Severity::Warning), problem(Severity::Error));
        assert_eq!(configuration("x", &[]).severity, None);
        assert_eq!(configuration("x", std::slice::from_ref(&warning)).severity, Some(Severity::Warning));
        assert_eq!(configuration("x", &[warning, error]).severity, Some(Severity::Error));
    }

    #[test]
    fn programs_are_asked() {
        assert_eq!(ask("/bin/sh", &["-c", "echo hello"]), Ok("hello\n".to_owned()));
        assert_eq!(ask("/bin/sh", &["-c", "echo no >&2; exit 1"]), Err("/bin/sh: no".to_owned()));
        assert!(ask("/no/such/program", &[]).is_err());
    }

    #[test]
    fn lists_are_sentences() {
        assert_eq!(list::<&str>(&[]), "");
        assert_eq!(list(&["a"]), "a");
        assert_eq!(list(&["a", "b", "c"]), "a, b and c");
    }
}
