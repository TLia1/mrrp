//! What Mrrp remembers from one login to the next
//! (docs/design/state-and-control.md, "State"). Only the daemon reads and
//! writes the file.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use toml::de::DeTable;

use crate::config::quoted;
use crate::session::SessionId;

/// Where it is kept.
pub const FILE: &str = "/var/lib/mrrp/state.toml";

const VERSION: &str = "1";

/// So much fits in a message, next to everything else in it.
const MESSAGE_ROOM: usize = 3072;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Who logged in last.
    pub last_user: Option<String>,
    /// What each user has started last.
    pub last_session: BTreeMap<String, SessionId>,
}

impl State {
    /// Reads the file. One that is missing or broken is an empty state, and
    /// so is everything in it that makes no sense.
    pub fn load(file: &Path) -> Self {
        fs::read_to_string(file).map(|text| Self::parse(&text)).unwrap_or_default()
    }

    pub fn parse(text: &str) -> Self {
        let Ok(table) = DeTable::parse(text) else { return Self::default() };
        let get = |key: &str| table.get_ref().iter().find(|(name, _)| name.get_ref() == key).map(|(_, v)| v.get_ref());
        if get("version").and_then(|version| version.as_integer()).is_none_or(|version| version.as_str() != VERSION) {
            return Self::default();
        }
        let last_user = get("last_user").and_then(|user| user.as_str()).map(str::to_owned);
        let mut state = Self { last_user, last_session: BTreeMap::new() };
        for (user, session) in get("last_session").and_then(|sessions| sessions.as_table()).into_iter().flatten() {
            if let Some(Ok(id)) = session.get_ref().as_str().map(|id| SessionId::try_from(id.to_owned())) {
                state.last_session.insert(user.get_ref().to_string(), id);
            }
        }
        state
    }

    /// Replaces the file in one step, so that it is never half written.
    /// Nobody but root can read it: it says who uses this computer.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let new = file.with_extension("new");
        // Left over from a computer that was switched off at this point.
        let _ = fs::remove_file(&new);
        let mut handle: File = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        handle.write_all(self.to_toml().as_bytes())?;
        handle.sync_all()?;
        fs::rename(new, file)
    }

    fn to_toml(&self) -> String {
        let mut text = format!("# Written by mrrpd.\nversion = {VERSION}\n");
        if let Some(user) = &self.last_user {
            text.push_str(&format!("last_user = {}\n", quoted(user)));
        }
        text.push_str("\n[last_session]\n");
        for (user, session) in &self.last_session {
            text.push_str(&format!("{} = {}\n", quoted(user), quoted(session.as_str())));
        }
        text
    }

    /// Notes a login. `session` is None if it went back to one that was
    /// already running. Returns whether that changes anything.
    pub fn remember(&mut self, user: &str, session: Option<&SessionId>) -> bool {
        let before = self.clone();
        self.last_user = Some(user.to_owned());
        if let Some(session) = session {
            self.last_session.insert(user.to_owned(), session.clone());
        }
        *self != before
    }

    /// As much of it as fits in a message. With very many users some of them
    /// lose their last session, but never the one who was here last.
    pub fn for_message(&self) -> Self {
        let mut short = Self { last_user: self.last_user.clone(), last_session: BTreeMap::new() };
        let last = self.last_user.iter().filter_map(|user| self.last_session.get_key_value(user));
        let mut room = MESSAGE_ROOM.saturating_sub(self.last_user.as_ref().map_or(0, String::len));
        for (user, session) in last.chain(&self.last_session) {
            // Both lengths take two bytes at most.
            let size = user.len() + session.as_str().len() + 4;
            if size > room {
                break;
            }
            if short.last_session.insert(user.clone(), session.clone()).is_none() {
                room -= size;
            }
        }
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(id: &str) -> SessionId {
        SessionId::try_from(id.to_owned()).unwrap()
    }

    fn state() -> State {
        let mut state = State::default();
        assert!(state.remember("bob", Some(&id("x11:plasma"))));
        assert!(state.remember("al \"the\" ice", Some(&id("mango"))));
        state
    }

    #[test]
    fn comes_back_as_it_was() {
        let folder = std::env::temp_dir().join(format!("mrrp-state-{}", std::process::id()));
        let file = folder.join("deeper/state.toml");
        assert_eq!(State::load(&file), State::default());
        for state in [state(), State::default()] {
            state.save(&file).unwrap();
            assert_eq!(State::load(&file), state);
        }
        fs::write(file.with_extension("new"), "left over").unwrap();
        state().save(&file).unwrap();
        assert_eq!(State::load(&file), state());
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_makes_no_sense_is_left_out() {
        assert_eq!(State::parse("version = 1\nlast_user = "), State::default());
        assert_eq!(State::parse("version = 2\nlast_user = \"bob\""), State::default());
        let state =
            State::parse("version = 1\nlast_user = 3\n[last_session]\nbob = \"../x\"\nal = \"mango\"\neve = 1\n");
        assert_eq!(state.last_user, None);
        assert_eq!(state.last_session, BTreeMap::from([("al".to_owned(), id("mango"))]));
    }

    #[test]
    fn remembering_the_same_again_changes_nothing() {
        let mut state = state();
        assert!(state.remember("bob", None));
        assert!(!state.remember("bob", None));
        assert!(!state.remember("bob", Some(&id("x11:plasma"))));
        assert!(state.remember("bob", Some(&id("mango"))));
    }

    #[test]
    fn always_fits_in_a_message() {
        let mut state = State::default();
        for i in 0..500 {
            state.remember(&format!("user-{i:03}"), Some(&id("a-session-with-a-name")));
        }
        assert_eq!(state.last_user.as_deref(), Some("user-499"));
        let short = state.for_message();
        assert!(short.last_session.contains_key("user-499"));
        assert!(short.last_session.len() > 50);
        let hello = crate::message::ToGreeter::Hello { version: 1, remembered: short };
        assert!(crate::message::encode(&hello, &mut crate::message::buffer()).is_ok());
        assert_eq!(self::state().for_message(), self::state());
    }

    proptest::proptest! {
        #[test]
        fn any_name_survives(user in ".{1,20}") {
            let mut state = State::default();
            state.remember(&user, Some(&id("mango")));
            proptest::prop_assert_eq!(State::parse(&state.to_toml()), state);
        }
    }
}
