//! The X server of an X11 session (docs/design/sessions.md, "X11 sessions").
//!
//! Wayland has one program that is both the server and the desktop. Here
//! they are two, so this process stays, starts both, and ends what is left
//! when one of them does.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitCode, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending};
use mrrp_sys::signals::{self, Signals};

/// On many distributions a script that looks for the right one. It finds out
/// whether the server needs root, which it does not with a modern driver.
const SERVER: &str = "/usr/bin/Xorg";

/// How long the server may take to be ready. Old graphics cards need
/// seconds.
const START_LIMIT: Duration = Duration::from_secs(30);

/// And to clean up when it is asked to end.
const END_LIMIT: Duration = Duration::from_secs(5);

/// Where the server says which display it is. Nothing else goes there.
const STDOUT: &str = "1";

// What the poller knows the descriptors by.
const SIGNALS: u64 = 0;
const SERVER_END: u64 = 1;
const DESKTOP_END: u64 = 2;
const DISPLAY: u64 = 3;

/// Runs this program once more, with `args`, inside of a new X server.
/// Standard input is the session's VT: the script above lets only people at
/// the console in, and that is how it tells.
pub fn run(args: &[OsString]) -> Result<ExitCode, String> {
    let get = |name: &str| std::env::var_os(name).ok_or_else(|| format!("{name} is not set"));
    let vt = get("XDG_VTNR")?.into_string().map_err(|_| "XDG_VTNR is no number".to_owned())?;
    let key = Key::create(Path::new(&get("XDG_RUNTIME_DIR")?), &vt).map_err(|e| format!("the X server's key: {e}"))?;
    let signals = Signals::block(&[signals::TERMINATE, signals::HANG_UP]).map_err(text)?;

    let mut server = Server::start(&key, &vt)?;
    let display = server.wait_for_display(&signals)?;
    let me = std::env::current_exe().map_err(text)?;
    let mut command = Command::new(me);
    command.args(args).stdin(Stdio::null()).env("DISPLAY", display).env("XAUTHORITY", &key.0);
    process::reset_signals(&mut command);
    process::end_together(&mut command);
    let desktop = command.spawn().map_err(|e| format!("starting the desktop: {e}"))?;
    let how = wait_for_end(desktop, &mut server.child, &signals)?;
    drop(server);
    match how {
        // As if the desktop were the worker's own child.
        End::Desktop(status) => match status.code() {
            Some(code) => Ok(ExitCode::from(u8::try_from(code).unwrap_or(u8::MAX))),
            None => Err(format!("the desktop has ended: {}", Ending(status))),
        },
        End::Server(status) => Err(format!("the X server has ended: {}", Ending(status))),
    }
}

/// Which of the two was the first to end.
enum End {
    Desktop(ExitStatus),
    Server(ExitStatus),
}

fn wait_for_end(mut desktop: Child, server: &mut Child, signals: &Signals) -> Result<End, String> {
    let poller = Poller::new().map_err(text)?;
    poller.add(signals, Interest::Read, SIGNALS).map_err(text)?;
    // The poller forgets those that are closed.
    let ends = [process::pidfd(&desktop).map_err(text)?, process::pidfd(server).map_err(text)?];
    for (end, number) in ends.iter().zip([DESKTOP_END, SERVER_END]) {
        poller.add(end, Interest::Read, number).map_err(text)?;
    }
    loop {
        if let Some(status) = desktop.try_wait().map_err(text)? {
            return Ok(End::Desktop(status));
        }
        if let Some(status) = server.try_wait().map_err(text)? {
            // Without it there is nothing left to do but save what there is.
            end(&mut desktop);
            return Ok(End::Server(status));
        }
        if poller.wait(None).map_err(text)?.contains(&SIGNALS) {
            signals.next(Some(Instant::now())).map_err(text)?;
            // The server goes last: the desktop may have something to say.
            process::terminate(&desktop).map_err(text)?;
        }
    }
}

/// Asks a process to end, and makes it if that takes too long.
fn end(child: &mut Child) {
    let asked = || -> io::Result<bool> {
        let poller = Poller::new()?;
        let process = process::pidfd(child)?;
        poller.add(&process, Interest::Read, 0)?;
        process::terminate(child)?;
        Ok(!poller.wait(Some(Instant::now() + END_LIMIT))?.is_empty())
    };
    if !asked().unwrap_or(false) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

struct Server {
    child: Child,
}

impl Server {
    fn start(key: &Key, vt: &str) -> Result<Self, String> {
        let mut command = Command::new(SERVER);
        command.args(["-displayfd", STDOUT, "-nolisten", "tcp"]).arg("-auth").arg(&key.0);
        // It would start over when the first client ends, and the first ones
        // are small programs that set something.
        command.arg("-noreset");
        // logind gives it the devices only if it keeps its terminal. Which VT
        // is in front is the daemon's business.
        command.args(["-keeptty", "-novtswitch"]);
        // The login screen stays until the desktop has something to show.
        command.args(["-background", "none"]);
        command.arg(format!("vt{vt}")).stdout(Stdio::piped());
        process::reset_signals(&mut command);
        process::end_together(&mut command);
        let child = command.spawn().map_err(|e| format!("starting {SERVER}: {e}"))?;
        Ok(Self { child })
    }

    /// Waits until it is ready, and returns what to call it: `:0`.
    fn wait_for_display(&mut self, signals: &Signals) -> Result<String, String> {
        let mut answer = self.child.stdout.take().ok_or("the X server has no output")?;
        let limit = Instant::now() + START_LIMIT;
        let poller = Poller::new().map_err(text)?;
        poller.add(signals, Interest::Read, SIGNALS).map_err(text)?;
        poller.add(&answer, Interest::Read, DISPLAY).map_err(text)?;
        let ready = poller.wait(Some(limit)).map_err(text)?;
        if ready.is_empty() {
            return Err(format!("the X server was not ready after {} s", START_LIMIT.as_secs()));
        }
        if !ready.contains(&DISPLAY) {
            return Err("it was ended before the X server was ready".to_owned());
        }
        match read_number(&mut answer).map_err(text)? {
            Some(number) => Ok(format!(":{number}")),
            None => Err(self.why_not()),
        }
    }

    /// It has closed its output without a word. Its errors are in the
    /// journal already.
    fn why_not(&mut self) -> String {
        match self.child.wait() {
            Ok(status) => format!("the X server did not start: {}", Ending(status)),
            Err(e) => format!("the X server did not start: {e}"),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        end(&mut self.child);
    }
}

/// The line that the server writes when it is ready. None if it ends without
/// one.
fn read_number(answer: &mut ChildStdout) -> io::Result<Option<u32>> {
    let mut line = Vec::new();
    // It comes in one or two pieces, one right after the other.
    while !line.ends_with(b"\n") {
        let mut piece = [0; 16];
        match answer.read(&mut piece)? {
            0 => return Ok(None),
            length => line.extend_from_slice(&piece[..length]),
        }
    }
    let line = String::from_utf8_lossy(&line);
    line.trim().parse().map(Some).map_err(|_| io::Error::other(format!("the X server has no number: {line:?}")))
}

/// The file with the secret that a program needs to use the X server. Gone
/// with the session.
struct Key(PathBuf);

impl Key {
    fn create(folder: &Path, vt: &str) -> io::Result<Self> {
        let path = folder.join(format!("mrrp-xauthority-{vt}"));
        // One may be left from a session that had no time to clean up.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut secret = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut secret)?;
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        let key = Self(path);
        file.write_all(&entry(&secret))?;
        Ok(key)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The one entry of the file, as Xau(3) describes it. It is for any computer
/// and any display: which one this will be is not known yet, and the file is
/// for this session only.
fn entry(secret: &[u8; 16]) -> Vec<u8> {
    const ANY: u16 = 0xffff;
    let mut entry = ANY.to_be_bytes().to_vec();
    let (address, display): (&[u8], &[u8]) = (b"", b"");
    for part in [address, display, b"MIT-MAGIC-COOKIE-1", secret] {
        entry.extend((part.len() as u16).to_be_bytes());
        entry.extend(part);
    }
    entry
}

fn text(e: io::Error) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_key_is_one_that_xauth_would_write() {
        let entry = entry(&[7; 16]);
        let name = b"MIT-MAGIC-COOKIE-1";
        let expected = [&[0xff, 0xff, 0, 0, 0, 0, 0, 18][..], name, &[0, 16], &[7; 16]].concat();
        assert_eq!(entry, expected);
    }

    #[test]
    fn nobody_else_can_read_the_key() {
        let folder = std::env::temp_dir().join(format!("mrrp-key-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let first = Key::create(&folder, "2").unwrap();
        let before = fs::read(&first.0).unwrap();
        assert_eq!(fs::metadata(&first.0).unwrap().permissions().mode() & 0o777, 0o600);
        // As if the last session had crashed.
        std::mem::forget(first);
        let second = Key::create(&folder, "2").unwrap();
        assert_ne!(fs::read(&second.0).unwrap(), before, "it is the same secret");
        let path = second.0.clone();
        drop(second);
        assert!(!path.exists());
        fs::remove_dir_all(folder).unwrap();
    }

    fn sh(script: &str) -> Child {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).stdout(Stdio::piped());
        process::reset_signals(&mut command);
        command.spawn().unwrap()
    }

    #[test]
    fn the_server_says_which_display_it_is() {
        let signals = Signals::block(&[signals::TERMINATE]).unwrap();
        let wait = |script: &str| Server { child: sh(script) }.wait_for_display(&signals);
        assert_eq!(wait("printf 1; sleep 0.05; printf '2\\n'; exec sleep 60"), Ok(":12".to_owned()));
        assert_eq!(wait("exit 1"), Err("the X server did not start: exit status 1".to_owned()));
        assert!(wait("echo hello; exec sleep 60").unwrap_err().contains("no number"));
    }

    #[test]
    fn whoever_is_left_is_ended() {
        let signals = Signals::block(&[signals::TERMINATE]).unwrap();
        let mut server = sh("exec sleep 60");
        let how = wait_for_end(sh("exit 3"), &mut server, &signals).unwrap();
        assert!(matches!(how, End::Desktop(status) if status.code() == Some(3)));
        end(&mut server);
        assert!(server.try_wait().unwrap().is_some());

        let how = wait_for_end(sh("exec sleep 60"), &mut sh("exit 1"), &signals).unwrap();
        assert!(matches!(how, End::Server(status) if status.code() == Some(1)));
    }
}
