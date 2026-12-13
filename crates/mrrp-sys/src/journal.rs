//! The journal, as a place for a program's output.

use std::io::{self, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

const SOCKET: &str = "/run/systemd/journal/stdout";

/// A descriptor whose lines go to the journal under the name `identifier`.
///
/// journald notes who opened it: call this as the user the lines are to
/// belong to, or they cannot read them later.
pub fn stream(identifier: &str) -> io::Result<OwnedFd> {
    let mut stream = UnixStream::connect(SOCKET)?;
    stream.shutdown(Shutdown::Read)?;
    // As sd_journal_stream_fd(3) does: name, unit, priority (info), whether
    // "<3>" in front of a line sets another, and no copy to syslog, the
    // kernel's log or the console.
    stream.write_all(format!("{identifier}\n\n6\n1\n0\n0\n0\n").as_bytes())?;
    Ok(stream.into())
}
