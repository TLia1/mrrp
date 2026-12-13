//! The user database. A lookup loads NSS plug-ins and may ask a server, so
//! it belongs in the worker and the greeter, never in the daemon.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

/// Far more than any entry has, so a broken database ends the search.
const LIMIT: usize = 1024 * 1024;

/// More than anyone would look through, if a database has no end.
const MOST: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    /// What people call them, if the database says so.
    pub full_name: Option<String>,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    pub shell: PathBuf,
}

impl User {
    /// Looks a user up. `None` if there is none of that name.
    pub fn by_name(name: &str) -> io::Result<Option<Self>> {
        let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        read_entry(&mut Vec::new(), |entry, buffer, len, found| {
            // SAFETY: `name` ends in NUL. The others are as `read_entry` promises.
            unsafe { libc::getpwnam_r(name.as_ptr(), entry, buffer, len, found) }
        })?
        .transpose()
    }

    /// Everyone the databases are willing to list, in the order of their
    /// names. One that comes from a server may keep its users to itself.
    pub fn all() -> io::Result<Vec<Self>> {
        // SAFETY: takes nothing. Two threads that list users at the same
        // time would each miss some, and do no other harm.
        unsafe { libc::setpwent() };
        let mut users = BTreeMap::new();
        let mut buffer = Vec::new();
        for _ in 0..MOST {
            let entry = read_entry(&mut buffer, |entry, buffer, len, found| {
                // SAFETY: as `read_entry` promises.
                unsafe { libc::getpwent_r(entry, buffer, len, found) }
            });
            match entry {
                // Two databases may know the same user. The first one counts.
                Ok(Some(Ok(user))) => drop(users.entry(user.name.clone()).or_insert(user)),
                // A name that nobody could type.
                Ok(Some(Err(_))) => {}
                Ok(None) => break,
                // What has been found is better than nothing.
                Err(_) if !users.is_empty() => break,
                Err(e) => return Err(e),
            }
        }
        // SAFETY: as for `setpwent`.
        unsafe { libc::endpwent() };
        Ok(users.into_values().collect())
    }

    /// # Safety
    ///
    /// The entry must come from the database, and the buffer it points into
    /// must not have changed since.
    unsafe fn from_entry(entry: &libc::passwd) -> io::Result<Self> {
        let text = |pointer: *const c_char| {
            if pointer.is_null() {
                return &b""[..];
            }
            // SAFETY: the entry's texts are C strings, as the caller promises.
            unsafe { CStr::from_ptr(pointer) }.to_bytes()
        };
        let path = |pointer| Path::new(OsStr::from_bytes(text(pointer))).to_owned();
        // After the name, the field may go on with a room and telephone numbers.
        let full_name = text(entry.pw_gecos).split(|&b| b == b',').next().unwrap_or_default();
        let full_name = String::from_utf8_lossy(full_name).trim().to_owned();
        let shell = path(entry.pw_shell);
        Ok(Self {
            name: String::from_utf8(text(entry.pw_name).to_vec()).map_err(io::Error::other)?,
            full_name: Some(full_name).filter(|name| !name.is_empty()),
            uid: entry.pw_uid,
            gid: entry.pw_gid,
            home: path(entry.pw_dir),
            // What passwd(5) says about an empty one.
            shell: if shell.as_os_str().is_empty() { "/bin/sh".into() } else { shell },
        })
    }
}

/// Calls one of the functions that fill an entry, with more and more room
/// until it fits. What it gets to write to has the size it is told.
fn read_entry(
    buffer: &mut Vec<c_char>,
    mut read: impl FnMut(*mut libc::passwd, *mut c_char, usize, *mut *mut libc::passwd) -> c_int,
) -> io::Result<Option<io::Result<User>>> {
    buffer.resize(buffer.len().max(1024), 0);
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut found = ptr::null_mut();
        match read(entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), &raw mut found) {
            0 if found.is_null() => return Ok(None),
            0 => {
                // SAFETY: the call succeeded and found someone, so it filled the entry.
                let entry = unsafe { entry.assume_init() };
                // SAFETY: it has just been read, and points into `buffer`.
                return Ok(Some(unsafe { User::from_entry(&entry) }));
            }
            libc::ERANGE if buffer.len() < LIMIT => buffer.resize(buffer.len() * 4, 0),
            // What the manual allows for "no such user", and for "no more".
            libc::ENOENT | libc::ESRCH => return Ok(None),
            error => return Err(io::Error::from_raw_os_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_root_and_nobody_else() {
        let root = User::by_name("root").unwrap().unwrap();
        assert_eq!((root.uid, root.gid, root.home.to_str()), (0, 0, Some("/root")));
        assert_eq!(User::by_name("mrrp-no-such-user").unwrap(), None);
        assert!(User::by_name("a\0b").is_err());
    }

    #[test]
    fn lists_everyone_once() {
        let users = User::all().unwrap();
        assert_eq!(users.iter().filter(|user| user.name == "root").count(), 1);
        assert!(users.is_sorted_by(|a, b| a.name < b.name));
        for user in users {
            assert_eq!(User::by_name(&user.name).unwrap().map(|found| found.uid), Some(user.uid));
        }
    }

    #[test]
    fn entries_may_have_gaps() {
        let text = |text: &'static CStr| text.as_ptr().cast_mut();
        let mut entry = libc::passwd {
            pw_name: text(c"alice"),
            pw_passwd: ptr::null_mut(),
            pw_uid: 1000,
            pw_gid: 1000,
            pw_gecos: text(c"Alice Example,Room 1,,"),
            pw_dir: text(c"/home/alice"),
            pw_shell: text(c""),
        };
        // SAFETY: every text in it is a constant or null.
        let user = unsafe { User::from_entry(&entry) }.unwrap();
        assert_eq!(user.full_name.as_deref(), Some("Alice Example"));
        assert_eq!(user.shell, Path::new("/bin/sh"));
        entry.pw_gecos = ptr::null_mut();
        // SAFETY: as above.
        assert_eq!(unsafe { User::from_entry(&entry) }.unwrap().full_name, None);
    }
}
