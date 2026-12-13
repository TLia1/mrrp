//! The user database. A lookup loads NSS plug-ins and may ask a server, so
//! it belongs in the worker and the greeter, never in the daemon.

use std::ffi::{CStr, CString, c_char};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

/// Far more than any entry has, so a broken database ends the search.
const LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    pub shell: PathBuf,
}

impl User {
    /// Looks a user up. `None` if there is none of that name.
    pub fn by_name(name: &str) -> io::Result<Option<Self>> {
        let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut buffer: Vec<c_char> = vec![0; 1024];
        loop {
            let mut entry = MaybeUninit::<libc::passwd>::uninit();
            let mut found = ptr::null_mut();
            // SAFETY: `name` ends in NUL, `entry` and `found` have room for
            // what is written there, and the buffer has the length given.
            let error = unsafe {
                libc::getpwnam_r(name.as_ptr(), entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), &raw mut found)
            };
            match error {
                0 if found.is_null() => return Ok(None),
                0 => {}
                libc::ERANGE if buffer.len() < LIMIT => {
                    buffer.resize(buffer.len() * 4, 0);
                    continue;
                }
                // What the manual allows for "no such user".
                libc::ENOENT | libc::ESRCH => return Ok(None),
                _ => return Err(io::Error::from_raw_os_error(error)),
            }
            // SAFETY: the call succeeded and found someone, so it filled the entry.
            let entry = unsafe { entry.assume_init() };
            let text = |pointer: *const c_char| {
                // SAFETY: the entry's texts are C strings inside `buffer`.
                unsafe { CStr::from_ptr(pointer) }.to_bytes()
            };
            let path = |pointer| PathBuf::from(std::ffi::OsStr::from_bytes(text(pointer)));
            return Ok(Some(Self {
                name: String::from_utf8(text(entry.pw_name).to_vec()).map_err(io::Error::other)?,
                uid: entry.pw_uid,
                gid: entry.pw_gid,
                home: path(entry.pw_dir),
                shell: path(entry.pw_shell),
            }));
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
}
