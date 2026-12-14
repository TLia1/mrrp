//! What a login screen offers, and what it has selected before anyone
//! touches a key. The same for every login screen.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{Config, DefaultSession, UserList};
use crate::session::{Kind, Session, SessionId};
use crate::state::State;

/// Someone who may want to log in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub full_name: Option<String>,
    pub home: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Empty if the login screen should name nobody.
    pub people: Vec<Person>,
    pub sessions: Vec<Session>,
    /// Who probably logs in.
    pub preselected: Option<String>,
    /// For everybody, if the configuration names one.
    default: Option<SessionId>,
    last: BTreeMap<String, SessionId>,
}

impl Offer {
    /// `people` are those the configuration does not hide, and `installed`
    /// is every session that can be started.
    pub fn new(config: &Config, remembered: State, people: Vec<Person>, installed: Vec<Session>) -> Self {
        let default = match &config.sessions.default {
            DefaultSession::Last => None,
            DefaultSession::This(id) => Some(id.clone()),
        };
        // One that is hidden, and named all the same, is meant to be there.
        let is_default =
            |session: &Session| Some(&session.id) == default.as_ref() && session.id.kind() == Kind::Wayland;
        let sessions =
            installed.into_iter().filter(|session| config.sessions.includes(session) || is_default(session)).collect();
        let preselected = match &people[..] {
            // To name one would name somebody.
            _ if config.users.list == UserList::Never => None,
            [only] => Some(only.name.clone()),
            _ => remembered.last_user.filter(|last| people.iter().any(|person| person.name == *last)),
        };
        let people = if config.users.shows(people.len()) { people } else { Vec::new() };
        Self { people, sessions, preselected, default, last: remembered.last_session }
    }

    /// Which of the sessions a user gets who chooses none. None if there is
    /// nothing to choose from.
    pub fn session_of(&self, user: &str) -> Option<usize> {
        let find = |id: &SessionId| self.sessions.iter().position(|session| session.id == *id);
        let default = self.default.as_ref().and_then(find);
        let last = || self.last.get(user).and_then(find);
        default.or_else(last).or((!self.sessions.is_empty()).then_some(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> SessionId {
        SessionId::try_from(text.to_owned()).unwrap()
    }

    fn session(text: &str) -> Session {
        Session {
            id: id(text),
            label: text.to_owned(),
            program: text.to_owned(),
            args: Vec::new(),
            desktop_names: Vec::new(),
            listed: text != "hidden",
        }
    }

    fn offer(config: &Config, people: &[&str]) -> Offer {
        let mut remembered = State::default();
        remembered.remember("alice", Some(&id("sway")));
        remembered.remember("bob", Some(&id("gone")));
        let people = people
            .iter()
            .map(|name| Person { name: (*name).to_owned(), full_name: None, home: PathBuf::new() })
            .collect();
        let sessions = ["hidden", "mango", "sway", "x11:plasma"].map(session).to_vec();
        Offer::new(config, remembered, people, sessions)
    }

    fn chosen(offer: &Offer, user: &str) -> String {
        offer.sessions[offer.session_of(user).unwrap()].id.to_string()
    }

    #[test]
    fn the_last_session_is_chosen_if_it_is_still_there() {
        let offer = offer(&Config::default(), &["alice", "bob"]);
        assert_eq!(chosen(&offer, "alice"), "sway");
        assert_eq!(chosen(&offer, "bob"), "mango");
        assert_eq!(chosen(&offer, "carol"), "mango");
        assert_eq!(offer.sessions.len(), 2);
    }

    #[test]
    fn a_default_wins_even_if_it_is_hidden() {
        let mut config = Config::default();
        config.sessions.default = DefaultSession::This(id("hidden"));
        assert_eq!(chosen(&offer(&config, &[]), "alice"), "hidden");
        // This one cannot be started yet, and that one is not installed.
        for useless in ["x11:plasma", "gone"] {
            config.sessions.default = DefaultSession::This(id(useless));
            assert_eq!(chosen(&offer(&config, &[]), "alice"), "sway");
        }
    }

    #[test]
    fn nothing_installed_is_nothing_to_choose() {
        let offer = Offer::new(&Config::default(), State::default(), Vec::new(), Vec::new());
        assert_eq!(offer.session_of("alice"), None);
        assert_eq!(offer.preselected, None);
    }

    #[test]
    fn who_is_preselected() {
        let mut config = Config::default();
        assert_eq!(offer(&config, &["alice", "bob"]).preselected.as_deref(), Some("bob"));
        // Removed since, or hidden.
        assert_eq!(offer(&config, &["alice", "carol"]).preselected, None);
        assert_eq!(offer(&config, &["carol"]).preselected.as_deref(), Some("carol"));
        config.users.list = UserList::Never;
        let offer = offer(&config, &["bob"]);
        assert_eq!((offer.preselected, offer.people.len()), (None, 0));
    }

    #[test]
    fn many_people_are_not_named_but_remembered() {
        let names = ["a", "b", "bob", "c", "d", "e", "f", "g"];
        let offer = offer(&Config::default(), &names);
        assert_eq!((offer.preselected.as_deref(), offer.people.len()), (Some("bob"), 0));
    }
}
