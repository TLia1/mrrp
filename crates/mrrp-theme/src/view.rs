//! What a login screen shows, whatever the theme makes of it.

use mrrp_core::config::PowerAction;
use slint::{Image, ModelRc, SharedString, VecModel};
use slint_interpreter::{Struct, Value};

use crate::images::Picture;

/// The state of the login screen, as `ui/mrrp.slint` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub users: Vec<User>,
    pub sessions: Vec<Session>,
    pub layouts: Vec<Layout>,
    pub choices: Choices,
    pub layout: usize,
    pub phase: Phase,
    pub prompt: String,
    pub prompt_secret: bool,
    pub message: String,
    pub notice: String,
    pub caps_lock: bool,
    pub time: String,
    pub date: String,
    pub host_name: String,
    pub can_start_clean: bool,
    /// What the computer can do, and may be told to from here.
    pub power: Vec<PowerAction>,
}

/// What a theme may change by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Choices {
    pub user: usize,
    pub session: usize,
    pub clean: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Busy,
    Prompt,
    Starting,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub label: String,
    pub avatar: Option<Picture>,
    pub is_logged_in: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub id: String,
    pub label: String,
}

/// A property of the interface, and how to read it from a [`View`].
type Property = (&'static str, fn(&View) -> Value);

/// Everything but the lists, which come first: an index into a list that is
/// not there yet would be out of range.
const SINGLE: [Property; 18] = [
    ("user", |view| view.choices.user.into()),
    ("session", |view| view.choices.session.into()),
    ("layout", |view| view.layout.into()),
    ("phase", |view| view.phase.into()),
    ("prompt", |view| text(&view.prompt)),
    ("prompt-secret", |view| view.prompt_secret.into()),
    ("message", |view| text(&view.message)),
    ("notice", |view| text(&view.notice)),
    ("caps-lock", |view| view.caps_lock.into()),
    ("time", |view| text(&view.time)),
    ("date", |view| text(&view.date)),
    ("hostname", |view| text(&view.host_name)),
    ("can-start-clean", |view| view.can_start_clean.into()),
    ("clean", |view| view.choices.clean.into()),
    ("can-suspend", |view| view.power.contains(&PowerAction::Suspend).into()),
    ("can-hibernate", |view| view.power.contains(&PowerAction::Hibernate).into()),
    ("can-restart", |view| view.power.contains(&PowerAction::Restart).into()),
    ("can-power-off", |view| view.power.contains(&PowerAction::PowerOff).into()),
];

impl View {
    /// The properties of the interface that are not as they were. `load`
    /// makes a user's picture ready for the monitor.
    pub(crate) fn changes(
        &self,
        before: Option<&Self>,
        mut load: impl FnMut(&Picture) -> Option<Image>,
    ) -> Vec<(&'static str, Value)> {
        let mut changes = Vec::new();
        if before.is_none_or(|before| before.users != self.users) {
            changes.push(("users", list(&self.users, |user| user.structure(user.avatar.as_ref().and_then(&mut load)))));
        }
        if before.is_none_or(|before| before.sessions != self.sessions) {
            changes.push(("sessions", list(&self.sessions, Session::structure)));
        }
        if before.is_none_or(|before| before.layouts != self.layouts) {
            changes.push(("layouts", list(&self.layouts, Layout::structure)));
        }
        if before.is_none_or(|before| before.time != self.time) {
            let characters: Vec<Value> = self.time.chars().map(|c| Value::String(c.into())).collect();
            changes.push(("time-characters", Value::Model(ModelRc::new(VecModel::from(characters)))));
        }
        for (name, get) in SINGLE {
            let value = get(self);
            if before.is_none_or(|before| get(before) != value) {
                changes.push((name, value));
            }
        }
        changes
    }
}

fn text(text: &str) -> Value {
    Value::String(text.into())
}

fn list<T>(items: &[T], structure: impl FnMut(&T) -> Struct) -> Value {
    let items: Vec<Value> = items.iter().map(structure).map(Value::Struct).collect();
    Value::Model(ModelRc::new(VecModel::from(items)))
}

fn structure<const N: usize>(fields: [(&str, Value); N]) -> Struct {
    fields.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}

impl User {
    fn structure(&self, avatar: Option<Image>) -> Struct {
        let initial: SharedString = self.label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        structure([
            ("name", text(&self.name)),
            ("label", text(&self.label)),
            ("initial", text(&initial)),
            ("has-avatar", avatar.is_some().into()),
            ("avatar", Value::Image(avatar.unwrap_or_default())),
            ("logged-in", self.is_logged_in.into()),
        ])
    }
}

impl Session {
    fn structure(&self) -> Struct {
        structure([("id", text(&self.id)), ("label", text(&self.label)), ("kind", text(&self.kind))])
    }
}

impl Layout {
    fn structure(&self) -> Struct {
        structure([("id", text(&self.id)), ("label", text(&self.label))])
    }
}

impl From<Phase> for Value {
    fn from(phase: Phase) -> Self {
        let name = match phase {
            Phase::Idle => "idle",
            Phase::Busy => "busy",
            Phase::Prompt => "prompt",
            Phase::Starting => "starting",
            Phase::Failed => "failed",
        };
        Self::EnumerationValue("Phase".to_owned(), name.to_owned())
    }
}

/// What a theme calls it.
pub(crate) fn power_action(value: &Value) -> Option<PowerAction> {
    let Value::EnumerationValue(_, name) = value else { return None };
    Some(match name.as_str() {
        "suspend" => PowerAction::Suspend,
        "hibernate" => PowerAction::Hibernate,
        "restart" => PowerAction::Restart,
        "power-off" => PowerAction::PowerOff,
        _ => return None,
    })
}
