//! Other ways to prove who one is, at the same time as the password
//! (docs/design/authentication.md, "Several methods at once").
//!
//! PAM asks one question after the other, and a fingerprint reader answers
//! none before there is a finger. So each method has a worker of its own,
//! and the first one that PAM is content with opens the session.

use std::time::{Duration, Instant};

use super::{Action, Attempt, CRASH_DELAY, Seat, Stage, WorkerId};
use crate::config::Method;
use crate::message::{FromWorker, Login, Running};

/// A method that gives up sooner does not work here: there is no reader, or
/// the user has shown it no finger yet.
const WORKS: Duration = Duration::from_secs(5);

/// So many refusals, and it has to wait for the next attempt.
const REFUSALS: u32 = 3;

/// The least that a refusal costs. Not every module asks for a delay.
const PAUSE: Duration = Duration::from_secs(1);

/// One method of the attempt that is under way.
#[derive(Debug)]
pub(super) struct Beside {
    method: Method,
    /// The login screen's number for the attempt.
    attempt: u32,
    login: Login,
    state: State,
    refusals: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// It begins at this time.
    Due(Instant),
    /// PAM waits for the person, since then.
    Asking(WorkerId, Instant),
    /// It is of no use until the next attempt.
    Over,
}

impl Seat {
    /// Gets the methods ready that the configuration names. Only a person at
    /// one of Mrrp's own graphical login screens can be told what to do.
    pub(super) fn plan_methods(&mut self, attempt: &Attempt) {
        let is_ours = self.greeter.as_ref().is_some_and(|greeter| greeter.kind.is_ours_to_see());
        let Some(number) = attempt.number.filter(|_| is_ours) else { return };
        let (now, login) = (self.now, &attempt.login);
        let beside = |method: &Method| Beside {
            method: method.clone(),
            attempt: number,
            login: login.clone(),
            state: State::Due(now),
            refusals: 0,
        };
        self.methods = self.rules.methods.iter().map(beside).collect();
    }

    /// Starts those that are due.
    pub(super) fn start_methods(&mut self) {
        for index in 0..self.methods.len() {
            if matches!(self.methods[index].state, State::Due(at) if self.now >= at) {
                let worker = self.new_worker(Stage::Beside, false);
                let beside = &mut self.methods[index];
                beside.state = State::Asking(worker, self.now);
                let (attempt, method, login) = (beside.attempt, beside.method.clone(), beside.login.clone());
                self.act(Action::StartMethod { worker, attempt, method, login });
            }
        }
    }

    /// When the next one is due.
    pub(super) fn method_due(&self) -> Option<Instant> {
        let due = |beside: &Beside| if let State::Due(at) = beside.state { Some(at) } else { None };
        self.methods.iter().filter_map(due).min()
    }

    /// Ends them all: the attempt is over, one way or the other.
    pub(super) fn end_methods(&mut self) {
        for beside in std::mem::take(&mut self.methods) {
            if let State::Asking(worker, _) = beside.state
                && self.stage(worker) == Some(Stage::Beside)
            {
                self.set_stage(worker, Stage::Closing { vt: None });
                self.act(Action::Kill(worker));
            }
        }
    }

    /// One of them has an answer.
    pub(super) fn on_method(&mut self, id: WorkerId, message: FromWorker) {
        match message {
            FromWorker::Accepted { user, uid, session, running } => {
                self.on_method_accepted(id, super::Who { user, uid, session }, running);
            }
            FromWorker::Denied { retry_after_ms } => {
                let pause = Duration::from_millis(retry_after_ms.into()).max(PAUSE);
                self.after_method(id, &format!("is refused, the next try waits {} ms", pause.as_millis()), Some(pause));
            }
            FromWorker::Failed { reason } => self.after_method(id, &format!("has ended: {reason}"), None),
            message => self.log(format!("a worker said {message:?} beside a login")),
        }
    }

    fn on_method_accepted(&mut self, id: WorkerId, who: super::Who, running: Option<Running>) {
        // From here on it is the one that all is about. The others may be
        // killed: PAM does not notice.
        self.set_stage(id, Stage::Closing { vt: None });
        self.abandon_attempt();
        self.set_stage(id, Stage::Authenticating);
        self.on_accepted(id, who, running);
    }

    /// Its worker is gone, without a word.
    pub(super) fn on_method_gone(&mut self, id: WorkerId, how: &str) {
        self.after_method(id, &format!("ended in the middle of it: {how}"), Some(CRASH_DELAY));
    }

    /// `refused` is how long to wait if that was no mere timeout.
    fn after_method(&mut self, id: WorkerId, what: &str, refused: Option<Duration>) {
        self.set_stage(id, Stage::Closing { vt: None });
        let now = self.now;
        let is_its = |beside: &&mut Beside| matches!(beside.state, State::Asking(worker, _) if worker == id);
        let Some(beside) = self.methods.iter_mut().find(is_its) else { return };
        let State::Asking(_, since) = beside.state else { return };
        beside.refusals += u32::from(refused.is_some());
        let is_of_use = match refused {
            Some(_) => beside.refusals < REFUSALS,
            None => now >= since + WORKS,
        };
        beside.state = if is_of_use { State::Due(now + refused.unwrap_or_default()) } else { State::Over };
        let name = beside.method.clone();
        // Starting over at the login screen must not be a way around it.
        if let Some(pause) = refused {
            self.not_before = self.not_before.max(now + pause);
        }
        // Nobody at the computer is no news.
        if refused.is_some() || !is_of_use {
            let rest = if is_of_use { "" } else { ". It is not tried again before the next login" };
            self.log(format!("{name} {what}{rest}"));
        }
    }
}
