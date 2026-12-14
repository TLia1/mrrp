//! Builds the user's login environment, then becomes the session
//! (docs/design/sessions.md, "The session's environment").
//!
//! It runs as the user, up to three times in the same process:
//!
//! 1. `mrrp-exec` goes through `/bin/sh`, which reads `/etc/profile`, if the
//!    user's own shell does not.
//! 2. `mrrp-exec shell SHELL` goes through that shell, as a login shell.
//! 3. `mrrp-exec session` becomes the desktop.
//!
//! `mrrp-exec profile` leaves out the second step, and a worker that wants a
//! clean environment begins with the third.
//!
//! For an X11 session it is `mrrp-exec x11` before any of these. That one
//! starts an X server and then the others inside of it (`x11.rs`).

#![forbid(unsafe_code)]

mod x11;

use std::ffi::OsString;
use std::fmt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use mrrp_core::session::{self, Kind, SessionId};

/// Reads the files that every user's variables come from, then goes on with
/// its arguments. Nothing is put into this text, so nothing needs quoting.
const READ_PROFILE: &str = r#"[ -r /etc/profile ] && . /etc/profile
[ -r "$HOME/.profile" ] && . "$HOME/.profile"
exec "$0" "$@""#;

/// What people expect to have been read before an X11 desktop starts: the
/// files that `startx` and other login screens read. Some of the first tell
/// systemd and D-Bus which display it is. Debian has a script for all of
/// this, which takes the whole command as one argument.
const READ_X_FILES: &str = r#"[ -x /etc/X11/Xsession ] && exec /etc/X11/Xsession "$0 $*"
for file in /etc/X11/xinit/xinitrc.d/?*; do
    [ -f "$file" ] && [ -x "$file" ] && . "$file"
done
for file in /etc/xprofile "$HOME/.xprofile"; do
    [ -r "$file" ] && . "$file"
done
if command -v xrdb >/dev/null; then
    for file in /etc/X11/Xresources "$HOME/.Xresources"; do
        [ -f "$file" ] && xrdb -merge "$file"
    done
fi
unset file
exec "$0" "$@""#;

/// These read `/etc/profile` by themselves when they are login shells.
const POSIX_SHELLS: [&str; 8] = ["sh", "bash", "dash", "ash", "ksh", "ksh93", "mksh", "yash"];

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let [step, rest @ ..] = &args[..]
        && step == "x11"
    {
        return x11::run(rest).unwrap_or_else(fail);
    }
    fail(match next(&args) {
        Ok(mut command) => {
            // Only returns if it fails.
            let error = command.exec();
            format!("{}: {error}", Path::new(command.get_program()).display())
        }
        Err(why) => why,
    })
}

fn fail(why: String) -> ExitCode {
    eprintln!("mrrp-exec: {why}");
    ExitCode::FAILURE
}

/// The program that this one becomes.
fn next(args: &[OsString]) -> Result<Command, String> {
    let step = match args {
        [] => Step::Begin,
        [step] if step == "profile" => Step::Profile,
        [step, shell] if step == "shell" => Step::Shell(shell.into()),
        [step] if step == "session" => Step::Session,
        _ => return Err("only mrrpd starts this program".to_owned()),
    };
    if let Step::Session = step {
        return session_command();
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    Ok(match step {
        Step::Begin if !is_posix(Path::new(&shell)) => through_sh(&me, &["shell".into(), shell]),
        Step::Begin => through_shell(&me, Path::new(&shell))?,
        Step::Shell(shell) => through_shell(&me, &shell)?,
        Step::Profile | Step::Session => through_sh(&me, &["session".into()]),
    })
}

enum Step {
    Begin,
    Profile,
    Shell(PathBuf),
    Session,
}

/// Whether the shell reads `/etc/profile` and `~/.profile`, or files of its
/// own in their place, when it is a login shell.
///
/// Fish, zsh and tcsh do not, except where a distribution makes them. Reading
/// the files twice is better than not at all.
fn is_posix(shell: &Path) -> bool {
    shell.file_name().is_some_and(|name| POSIX_SHELLS.iter().any(|posix| name == *posix))
}

fn through_sh(me: &Path, args: &[OsString]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", READ_PROFILE]).arg(me).args(args);
    command
}

/// A "-" in front of the name makes any shell a login shell. An option would
/// not: tcsh takes `-l` only on its own.
fn through_shell(me: &Path, shell: &Path) -> Result<Command, String> {
    let name = shell.file_name().ok_or_else(|| format!("{} is no shell", shell.display()))?;
    let mut as_login_shell = OsString::from("-");
    as_login_shell.push(name);
    let mut command = Command::new(shell);
    command.arg0(as_login_shell).arg("-c").arg(format!("exec {} session", Plain::new(me)?));
    Ok(command)
}

/// A path that means itself to every shell there is.
struct Plain<'a>(&'a str);

impl<'a> Plain<'a> {
    fn new(path: &'a Path) -> Result<Self, String> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-');
        match path.to_str() {
            Some(path) if path.chars().all(plain) => Ok(Self(path)),
            _ => Err(format!("a shell could misunderstand {}", path.display())),
        }
    }
}

impl fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// The session, from its `.desktop` file, or the command that a login screen
/// has named that Mrrp has not written. Its program is found through the
/// `PATH` that the user has set.
fn session_command() -> Result<Command, String> {
    let mut command = match std::env::var_os(session::COMMAND_VARIABLE) {
        Some(text) => through_exec(text),
        None => installed_session()?,
    };
    // What the shells on the way have left: a terminal on the desktop should
    // not look as if it ran inside of two others.
    for name in [session::VARIABLE, session::COMMAND_VARIABLE, "SHLVL", "OLDPWD", "_"] {
        command.env_remove(name);
    }
    Ok(command)
}

/// As greetd does it, so that its greeters may write the same.
fn through_exec(text: OsString) -> Command {
    let mut line = OsString::from("exec ");
    line.push(text);
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(line);
    command
}

fn installed_session() -> Result<Command, String> {
    let id = std::env::var(session::VARIABLE).map_err(|_| format!("{} is not set", session::VARIABLE))?;
    let id = SessionId::try_from(id).map_err(|e| e.to_string())?;
    let session = session::find(&id).map_err(|e| format!("{id}: {e}"))?;
    Ok(match id.kind() {
        Kind::Wayland => {
            let mut command = Command::new(session.program);
            command.args(session.args);
            command
        }
        Kind::X11 => through_x_files(&session.program, &session.args),
    })
}

fn through_x_files(program: &str, args: &[String]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", READ_X_FILES, program]).args(args);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &Command) -> Vec<String> {
        command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn who_reads_the_profile() {
        for shell in ["/bin/sh", "/usr/bin/bash", "/opt/ksh"] {
            assert!(is_posix(Path::new(shell)), "{shell}");
        }
        for shell in ["/usr/bin/fish", "/usr/bin/zsh", "/bin/tcsh", "/bin/nologin", "/"] {
            assert!(!is_posix(Path::new(shell)), "{shell}");
        }
    }

    #[test]
    fn a_login_shell_is_only_told_where_to_go_on() {
        let command = through_shell(Path::new("/usr/lib/mrrp/mrrp-exec"), Path::new("/usr/bin/fish")).unwrap();
        assert_eq!(command.get_program(), "/usr/bin/fish");
        assert_eq!(words(&command), ["-c", "exec /usr/lib/mrrp/mrrp-exec session"]);
    }

    #[test]
    fn a_path_that_shells_would_split_is_refused() {
        for path in ["/home/a b/mrrp-exec", "/tmp/$HOME", "/tmp/a;b", "/tmp/é"] {
            assert!(through_shell(Path::new(path), Path::new("/bin/sh")).is_err(), "{path}");
        }
    }

    #[test]
    fn sh_gets_everything_as_arguments() {
        let command = through_sh(Path::new("/a b/mrrp-exec"), &["shell".into(), "/usr/bin/fish".into()]);
        assert_eq!(words(&command), ["-c", READ_PROFILE, "/a b/mrrp-exec", "shell", "/usr/bin/fish"]);
    }

    #[test]
    fn a_command_is_one_for_sh() {
        let output = through_exec("printf %s\\\\n 'a b' c".into()).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "a b\nc\n");
    }

    #[test]
    fn an_x11_desktop_gets_its_arguments_as_they_are() {
        if Path::new("/etc/X11/Xsession").exists() {
            eprintln!("this computer has a script that does it differently");
            return;
        }
        let mut command = through_x_files("printf", &["%s\\n".to_owned(), "a b".to_owned(), "$HOME".to_owned()]);
        let output = command.env("HOME", "/nowhere").env_remove("DISPLAY").output().unwrap();
        assert!(String::from_utf8(output.stdout).unwrap().ends_with("a b\n$HOME\n"));
    }

    #[test]
    fn nonsense_is_refused() {
        for args in [&["x"][..], &["shell"], &["session", "mango"], &["shell", "/bin/sh", "x"]] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            assert!(next(&args).is_err(), "{args:?}");
        }
    }
}
