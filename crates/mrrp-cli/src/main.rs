//! The `mrrp` command. More of it comes with the milestones that need it
//! (docs/commands.md).

#![forbid(unsafe_code)]

mod control;
mod doctor;
mod log;
mod sddm;
mod theme;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use mrrp_core::config::{Config, FOLDER, MAIN_FILE, Problem, Severity};
use mrrp_core::control::Request;

#[derive(Debug, Parser)]
#[command(name = "mrrp", version, about = "Manages the Mrrp display manager")]
enum Cli {
    /// Look for mistakes in the configuration and the theme.
    ///
    /// Reads them as the login screen does. Fails if a setting has no effect
    /// because of a mistake, not if there are only warnings.
    Check {
        /// Check only this file, for example before it goes to /etc/mrrp
        /// [default: /etc/mrrp/mrrp.toml and /etc/mrrp/conf.d/*.toml].
        file: Option<PathBuf>,
    },
    /// Look for anything on this computer that Mrrp needs and does not find.
    ///
    /// Changes nothing, and says what to do. Fails if something keeps somebody
    /// from logging in, or the login screen from working.
    Doctor,
    /// Show who is logged in on which VT, and the memory that Mrrp uses.
    ///
    /// A star marks the VT in front. Root sees every session, others their own.
    Status,
    /// Bring the login screen to the front, for somebody else to log in.
    ///
    /// The session that is in front goes on. Only its user and root may do this.
    Switch {
        /// Go to this session instead, by the name that logind has for it: see `mrrp status`
        session: Option<String>,
    },
    /// Show the last login as a timeline, and what the session has written.
    Log,
    /// Read the configuration again, as `systemctl reload mrrp` does.
    Reload,
    /// Begin anew with the login screen, for example if a theme does not work.
    RestartGreeter,
    /// Choose, change and write themes.
    #[command(subcommand)]
    Theme(theme::Command),
    /// Print the mrrp.toml that does the same as this computer's SDDM configuration.
    ImportSddm,
}

fn main() -> ExitCode {
    let result = match Cli::parse() {
        Cli::Check { file } => {
            let (config, mut problems) = file.as_deref().map_or_else(Config::load, Config::load_file);
            let file = file.unwrap_or_else(|| Path::new(FOLDER).join(MAIN_FILE));
            problems.extend(theme::check(&config, &file));
            Ok(report(&problems))
        }
        Cli::Doctor => Ok(doctor::run()),
        Cli::Status => succeed(control::tell(&Request::Status)),
        Cli::Switch { session } => succeed(control::tell(&Request::Switch(session))),
        Cli::Log => succeed(log::show()),
        Cli::Reload => succeed(control::tell(&Request::Reload)),
        Cli::RestartGreeter => succeed(control::tell(&Request::RestartGreeter)),
        Cli::Theme(command) => succeed(theme::run(command)),
        Cli::ImportSddm => succeed(Ok(sddm::import())),
    };
    let (text, code) = match result {
        Ok(result) => result,
        Err(e) => {
            eprintln!("mrrp: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Whoever has closed the pipe has seen enough.
    let _ = io::stdout().write_all(text.as_bytes());
    code
}

fn succeed(result: Result<String, String>) -> Result<(String, ExitCode), String> {
    result.map(|text| (text, ExitCode::SUCCESS))
}

fn report(problems: &[Problem]) -> (String, ExitCode) {
    let text: String = problems.iter().map(|problem| problem.in_full() + "\n").collect();
    let errors = problems.iter().filter(|problem| problem.severity == Severity::Error).count();
    let (total, code) = total(errors, problems.len() - errors);
    (text + &total, code)
}

/// The last line about what was found, and what the program ends with.
fn total(errors: usize, warnings: usize) -> (String, ExitCode) {
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let text = match (errors, warnings) {
        (0, 0) => "No problems.\n".to_owned(),
        (0, warnings) => format!("{}.\n", count(warnings, "warning")),
        (errors, 0) => format!("{}.\n", count(errors, "error")),
        (errors, warnings) => format!("{}, {}.\n", count(errors, "error"), count(warnings, "warning")),
    };
    (text, if errors == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_manual_has_every_command() {
        let page = include_str!("../../../packaging/man/mrrp.1").replace('\\', "");
        let cli = Cli::command();
        let has = |name: &str| page.lines().any(|line| line.starts_with(&format!(".B mrrp {name}")));
        for command in cli.get_subcommands() {
            let name = command.get_name();
            assert!(has(name), "the manual does not have {name}");
            for inner in command.get_subcommands() {
                assert!(has(&format!("{name} {}", inner.get_name())), "nor {name} {}", inner.get_name());
            }
        }
    }

    #[test]
    fn only_errors_make_it_fail() {
        let check = |text: &str| report(&Config::default().apply(Path::new("/etc/mrrp/mrrp.toml"), text));
        assert_eq!(check("version = 1\n"), ("No problems.\n".to_owned(), ExitCode::SUCCESS));
        let (text, code) = check("[users]\nhidden = []\n");
        assert!(text.starts_with("/etc/mrrp/mrrp.toml:2:1: warning: ") && text.ends_with("\n1 warning.\n"), "{text}");
        assert_eq!(code, ExitCode::SUCCESS);
        let (text, code) = check("[users]\nhidden = []\nmin_uid = \"x\"\nmax_uid = []\n");
        assert!(text.contains("/etc/mrrp/mrrp.toml:3:11: error: "), "{text}");
        assert!(text.ends_with("\n2 errors, 1 warning.\n"), "{text}");
        assert_eq!(code, ExitCode::FAILURE);
    }
}
