//! Files such as `/etc/locale.conf` and `/etc/vconsole.conf`: one
//! `NAME=value` per line, as `localectl` writes them.

use std::fs;
use std::path::Path;

/// Where the language is. Debian has had a place of its own for it.
pub const LOCALE: [&str; 2] = ["/etc/locale.conf", "/etc/default/locale"];

/// Where the keyboard is. On Debian, `localectl` writes the second one, with
/// the same names in it.
pub const KEYBOARD: [&str; 2] = ["/etc/vconsole.conf", "/etc/default/keyboard"];

/// What is in the first of these files that has a value for any of `names`.
/// Never some of one and some of another, which need not fit together.
pub fn read(files: &[impl AsRef<Path>], names: &[&str]) -> String {
    let texts = files.iter().filter_map(|file| fs::read_to_string(file).ok());
    texts.into_iter().find(|text| names.iter().any(|name| value(text, name).is_some())).unwrap_or_default()
}

/// The value of `name`. None if it is missing or empty.
pub fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let value = text.lines().rev().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('='))?;
    Some(value.trim_matches(['"', '\''])).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_file_that_says_something_counts() {
        let folder = std::env::temp_dir().join(format!("mrrp-etc-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let files = ["missing", "first", "second"].map(|name| folder.join(name));
        fs::write(&files[1], "KEYMAP=\nFONT=big\n").unwrap();
        fs::write(&files[2], "XKBLAYOUT=fr\n").unwrap();
        let names = ["XKBLAYOUT", "KEYMAP"];
        assert_eq!(read(&files, &names), "XKBLAYOUT=fr\n");
        fs::write(&files[1], "KEYMAP=de\n").unwrap();
        assert_eq!(read(&files, &names), "KEYMAP=de\n");
        assert_eq!(read(&files, &["LANG"]), "");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn values_with_and_without_quotes() {
        let text = "# A=no\nA=1\n  B=\"two words\"\nC=\nAB='x'\nD=old\nD=new\n";
        assert_eq!(value(text, "A"), Some("1"));
        assert_eq!(value(text, "B"), Some("two words"));
        assert_eq!(value(text, "AB"), Some("x"));
        // As in a shell, the last one counts.
        assert_eq!(value(text, "D"), Some("new"));
        assert_eq!(value(text, "C"), None);
        assert_eq!(value(text, "E"), None);
    }
}
