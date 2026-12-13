//! What a text terminal sends when keys are pressed.

use mrrp_core::message::Zeroizing;

/// A key the text greeter knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    /// Ctrl+U: empty the line.
    Clear,
    /// Esc, or Ctrl+C.
    Escape,
    Tab,
    /// Ctrl+E: a clean environment.
    Clean,
}

/// Turns bytes into keys, and passes over what the greeter has no use for,
/// such as arrow keys.
#[derive(Debug)]
pub struct Decoder {
    /// The beginning of a character whose other bytes have not arrived.
    /// Like all that was typed, it may be a part of a password.
    partial: Zeroizing<Vec<u8>>,
}

impl Default for Decoder {
    fn default() -> Self {
        // The longest character has four bytes, so it never has to grow.
        Self { partial: Zeroizing::new(Vec::with_capacity(4)) }
    }
}

const ESC: u8 = 0x1b;

impl Decoder {
    /// Decodes what one `read` returned. The console writes the sequence of
    /// a key in one piece, so an ESC with nothing behind it is the Esc key.
    pub fn feed(&mut self, mut bytes: &[u8], mut on_key: impl FnMut(Key)) {
        while let [first, rest @ ..] = bytes {
            bytes = rest;
            if *first < 0x80 {
                self.partial.clear();
            }
            match first {
                b'\r' | b'\n' => on_key(Key::Enter),
                0x08 | 0x7f => on_key(Key::Backspace),
                0x15 => on_key(Key::Clear),
                0x03 => on_key(Key::Escape),
                b'\t' => on_key(Key::Tab),
                0x05 => on_key(Key::Clean),
                &ESC if rest.is_empty() => on_key(Key::Escape),
                &ESC => bytes = &rest[sequence_len(rest)..],
                0x20..0x7f => on_key(Key::Char(char::from(*first))),
                0..0x20 => {}
                0x80.. => {
                    self.partial.push(*first);
                    match std::str::from_utf8(&self.partial) {
                        Ok(text) => {
                            text.chars().filter(|c| !c.is_control()).for_each(|c| on_key(Key::Char(c)));
                            self.partial.clear();
                        }
                        // No character begins like that.
                        Err(e) if e.error_len().is_some() => self.partial.clear(),
                        Err(_) => {}
                    }
                }
            }
        }
    }
}

/// How much of `bytes`, what follows an ESC, belongs to the same key.
fn sequence_len(bytes: &[u8]) -> usize {
    match bytes {
        // F1 to F5 on the console: ESC [ [ A.
        [b'[', b'[', ..] => bytes.len().min(3),
        // ESC [ parameters, and a final byte.
        [b'[', rest @ ..] => rest.iter().position(|b| (0x40..0x7f).contains(b)).map_or(bytes.len(), |at| at + 2),
        [b'O', _, ..] => 2,
        // Alt and a key.
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(chunks: &[&[u8]]) -> Vec<Key> {
        let mut decoder = Decoder::default();
        let mut keys = Vec::new();
        for chunk in chunks {
            decoder.feed(chunk, |key| keys.push(key));
        }
        keys
    }

    #[test]
    fn letters_and_editing() {
        assert_eq!(keys(&[b"aB 1\r"]), [Key::Char('a'), Key::Char('B'), Key::Char(' '), Key::Char('1'), Key::Enter]);
        assert_eq!(keys(&[b"\x7f\x08\x15\n"]), [Key::Backspace, Key::Backspace, Key::Clear, Key::Enter]);
        assert_eq!(keys(&[b"\t\x05"]), [Key::Tab, Key::Clean]);
        assert_eq!(keys(&[b"\x00\x01\x1f"]), []);
    }

    #[test]
    fn escape_is_not_an_arrow_key() {
        assert_eq!(keys(&[b"\x1b"]), [Key::Escape]);
        assert_eq!(keys(&[b"\x03"]), [Key::Escape]);
        assert_eq!(keys(&[b"\x1b[A"]), []);
        assert_eq!(keys(&[b"\x1b[3~x"]), [Key::Char('x')]);
        assert_eq!(keys(&[b"\x1b[[Ax"]), [Key::Char('x')]);
        assert_eq!(keys(&[b"\x1bOPx"]), [Key::Char('x')]);
        assert_eq!(keys(&[b"\x1bqx"]), [Key::Char('x')]);
        assert_eq!(keys(&[b"a\x1b"]), [Key::Char('a'), Key::Escape]);
    }

    #[test]
    fn characters_may_arrive_in_pieces() {
        assert_eq!(keys(&["ê€".as_bytes()]), [Key::Char('ê'), Key::Char('€')]);
        assert_eq!(keys(&[b"\xc3", b"\xaa"]), [Key::Char('ê')]);
        // One that never ends, and one that cannot begin.
        assert_eq!(keys(&[b"\xc3", b"a"]), [Key::Char('a')]);
        assert_eq!(keys(&[b"\xffa"]), [Key::Char('a')]);
        // A control character in two bytes.
        assert_eq!(keys(&["\u{85}".as_bytes()]), []);
    }
}
