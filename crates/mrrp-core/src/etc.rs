//! Files such as `/etc/locale.conf` and `/etc/vconsole.conf`: one
//! `NAME=value` per line, as `localectl` writes them.

/// The value of `name`. None if it is missing or empty.
pub fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let value = text.lines().rev().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('='))?;
    Some(value.trim_matches(['"', '\''])).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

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
