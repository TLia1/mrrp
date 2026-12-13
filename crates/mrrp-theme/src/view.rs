//! What a login screen shows, whatever the theme makes of it.

use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{Struct, Value};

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
const SINGLE: [Property; 14] = [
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
];

impl View {
    /// The properties of the interface that are not as they were.
    pub(crate) fn changes(&self, before: Option<&Self>) -> Vec<(&'static str, Value)> {
        let mut changes = Vec::new();
        if before.is_none_or(|before| before.users != self.users) {
            changes.push(("users", list(&self.users)));
        }
        if before.is_none_or(|before| before.sessions != self.sessions) {
            changes.push(("sessions", list(&self.sessions)));
        }
        if before.is_none_or(|before| before.layouts != self.layouts) {
            changes.push(("layouts", list(&self.layouts)));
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

fn list<T: Clone + Into<Struct>>(items: &[T]) -> Value {
    let items: Vec<Value> = items.iter().cloned().map(|item| Value::Struct(item.into())).collect();
    Value::Model(ModelRc::new(VecModel::from(items)))
}

fn structure<const N: usize>(fields: [(&str, &str); N]) -> Struct {
    fields.into_iter().map(|(name, value)| (name.to_owned(), text(value))).collect()
}

impl From<User> for Struct {
    fn from(user: User) -> Self {
        let initial: SharedString = user.label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        structure([("name", &user.name), ("label", &user.label), ("initial", &initial)])
    }
}

impl From<Session> for Struct {
    fn from(session: Session) -> Self {
        structure([("id", &session.id), ("label", &session.label), ("kind", &session.kind)])
    }
}

impl From<Layout> for Struct {
    fn from(layout: Layout) -> Self {
        structure([("id", &layout.id), ("label", &layout.label)])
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
