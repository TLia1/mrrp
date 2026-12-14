//! The users' pictures (docs/design/sessions.md, "Users"). They are opened
//! before the sandbox closes and decoded in it, and both by a process that may
//! do nothing that the user who has put the file there could wish for.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use mrrp_core::offer::Person;
use mrrp_theme::Picture;
use rustix::fs::OFlags;

/// Where `mrrp avatar set` and AccountsService put them, by the user's name.
const FOLDERS: [&str; 2] = ["/var/lib/mrrp/avatars", "/var/lib/AccountsService/icons"];

/// In the user's home.
const FILES: [&str; 2] = [".face.icon", ".face"];

/// The longest file that counts as a picture.
const LONGEST: u64 = 4 << 20;

/// Whoever has none is not in it.
pub fn find(people: &[Person]) -> HashMap<String, Picture> {
    people.iter().filter_map(|person| Some((person.name.clone(), picture_of(person)?))).collect()
}

fn picture_of(Person { name, home, .. }: &Person) -> Option<Picture> {
    // From a database that nobody here has written.
    let is_name = !name.contains('/') && !name.starts_with('.');
    let shared = FOLDERS.iter().map(|folder| Path::new(folder).join(name)).filter(|_| is_name);
    let own = FILES.iter().map(|file| home.join(file));
    shared.chain(own).find_map(|path: PathBuf| open(&path).ok()).map(Picture::from)
}

/// Anybody can have put anything there: a link to a file that only this
/// user may read, a pipe that nobody writes to, or something without an end.
fn open(path: &Path) -> io::Result<File> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = OpenOptions::new().read(true).custom_flags(flags.bits() as i32).open(path)?;
    let data = file.metadata()?;
    if !data.is_file() || data.len() == 0 || data.len() > LONGEST {
        return Err(io::Error::other("this is no picture"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use rustix::fs::{CWD, FileType, Mode, mknodat};

    use super::*;

    #[test]
    fn only_a_regular_file_is_a_picture() {
        let home = std::env::temp_dir().join(format!("mrrp-avatars-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let person = Person { name: "alice".to_owned(), full_name: None, home: home.clone() };
        let has_one = || picture_of(&person).is_some();
        assert!(!has_one());
        fs::write(home.join(".face"), "x").unwrap();
        assert!(has_one());
        // The first one that can be used.
        symlink("/etc/passwd", home.join(".face.icon")).unwrap();
        assert!(open(&home.join(".face.icon")).is_err() && has_one());
        fs::remove_file(home.join(".face")).unwrap();
        assert!(!has_one());
        // Nothing here waits for somebody to write to it.
        mknodat(CWD, home.join(".face"), FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        assert!(!has_one());
        fs::remove_file(home.join(".face")).unwrap();
        File::create(home.join(".face")).unwrap().set_len(LONGEST + 1).unwrap();
        assert!(!has_one());
        fs::remove_dir_all(home).unwrap();
    }
}
