//! The daemon's decisions, all in one place: events go in, actions come out
//! (docs/DESIGN.md, "The seat is a state machine").
//!
//! Nothing here opens a file, asks the system or looks at the clock, so
//! `tests` can play every order of events there is. `mrrpd` tells a [`Seat`]
//! what has happened and does what it answers.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::config::{Config, DefaultSession, Environment};
use crate::message::{FromGreeter, FromWorker, GreeterKind, Login, Running, ToGreeter, ToWorker, VERSION};
use crate::session::SessionId;
use crate::state::State;

/// A session that ends sooner did not work, and the login screen says why.
pub const SETTLING: Duration = Duration::from_secs(3);

/// How long a requested VT switch may take before it is requested again:
/// the kernel forgets one now and then.
const ASK_AGAIN: Duration = Duration::from_millis(50);

/// How long a VT switch may take, with all its repetitions.
const SWITCH_LIMIT: Duration = Duration::from_secs(3);

/// How long the login screen may take to say goodbye.
const FAREWELL_LIMIT: Duration = Duration::from_millis(400);

/// What a crashed worker costs: otherwise a crash would be a way around
/// PAM's delay.
const CRASH_DELAY: Duration = Duration::from_secs(2);

/// How long the login screen may take to close when the service stops.
const STOP_LIMIT: Duration = Duration::from_secs(2);

/// How long a graphical login screen waits for the graphics card that the
/// computer has started with: during boot, its driver may still be loading.
pub const CARD_WAIT: Duration = Duration::from_secs(10);

/// How long a login screen in front may take to show something: the wait for
/// the card, and then as long as for any other answer.
const FIRST_FRAME_LIMIT: Duration = CARD_WAIT.saturating_add(ANSWER_LIMIT);

/// How often a login screen in front is asked whether it is alive.
const PING_EVERY: Duration = Duration::from_secs(5);

/// How long it may take to answer, or to leave when it is told to.
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// So many graphical login screens that end by themselves without a login in
/// between, and the text greeter takes their place.
const GRAPHICAL_TRIES: u32 = 2;

/// A text greeter that lasts this long works.
const TEXT_WORKS: Duration = Duration::from_secs(10);

/// So many that do not, one after the other, and it is better to give up:
/// systemd tries again, and then starts a text login.
const TEXT_TRIES: u32 = 3;

/// How long to wait before another try, times the number of failures.
const GREETER_PAUSE: Duration = Duration::from_millis(200);

/// Each worker gets a number of its own, which is never used again.
pub type WorkerId = u32;

/// Something that has happened.
///
/// When several things have, tell the VT in front first, then what workers
/// said, then what the login screen said, and last which workers are gone.
/// A worker reports a wrong password before the login screen can ask for
/// the next attempt, and that order must survive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Nothing, but a [`Seat::deadline`] has come.
    Time,
    /// This VT is in front now.
    Front(u32),
    /// The login screen that this worker runs has said something.
    Greeter(WorkerId, FromGreeter),
    Worker(WorkerId, FromWorker),
    /// The answer to [`Action::FindVt`].
    Vt(WorkerId, Result<u32, String>),
    /// This worker's process has ended, or never began, and has been reaped.
    Gone(WorkerId, String),
    /// The configuration has been read again.
    Rules(Rules),
    /// The service is to stop. The sessions are to go on.
    Stop,
}

/// Something to do, in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Start a worker that runs the login screen, and send what follows to it.
    StartGreeter(WorkerId, GreeterKind),
    /// Start a worker that talks to the login screen, if there is an attempt
    /// to connect it to. Without one, it asks nobody for a password.
    StartLogin {
        worker: WorkerId,
        attempt: Option<u32>,
        login: Login,
    },
    TellGreeter(ToGreeter),
    TellWorker(WorkerId, ToWorker),
    /// Kill it on the spot: PAM must not notice.
    Kill(WorkerId),
    /// Look for a VT that nobody uses. Answered by [`Event::Vt`].
    FindVt(WorkerId),
    /// Ask the kernel to bring a VT to the front. [`Event::Front`] says
    /// when it is there, also if it has been all along.
    Activate(u32),
    /// Log the state of a VT that does not come to the front.
    DescribeVt(u32),
    /// Unlock a session, by what logind calls it.
    Unlock(String),
    Save(State),
    Log(String),
    /// End the daemon: all is done.
    Exit,
    /// End the daemon with an error.
    GiveUp(String),
}

/// What the configuration says about the daemon's decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub allow_root: bool,
    pub remember: bool,
    pub reuse: bool,
    pub environment: Environment,
    /// None: the last one.
    pub default_session: Option<SessionId>,
    pub autologin: Option<Autologin>,
}

/// Who logs in without a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Autologin {
    pub user: String,
    pub session: Option<SessionId>,
    pub again: bool,
}

impl From<&Config> for Rules {
    fn from(config: &Config) -> Self {
        let autologin = &config.autologin;
        Self {
            allow_root: config.users.allow_root,
            remember: config.users.remember,
            reuse: config.sessions.reuse,
            environment: config.sessions.environment,
            default_session: match &config.sessions.default {
                DefaultSession::Last => None,
                DefaultSession::This(id) => Some(id.clone()),
            },
            autologin: autologin.user.clone().map(|user| Autologin {
                user,
                session: autologin.session.clone(),
                again: autologin.again,
            }),
        }
    }
}

/// One seat: its login screen, its sessions, and the VT in front of them.
#[derive(Debug)]
pub struct Seat {
    /// The login screen's VT.
    vt: u32,
    /// The VT in front, as last heard.
    front: u32,
    /// What was on it is gone, and its worker too.
    deserted: bool,
    rules: Rules,
    remembered: State,
    workers: BTreeMap<WorkerId, Worker>,
    last_id: WorkerId,
    greeter: Option<Greeter>,
    /// What the next login screen is, and what it should be.
    greeter_kind: GreeterKind,
    preferred_kind: GreeterKind,
    greeter_failures: u32,
    /// When to start the next login screen, if there is none.
    greeter_due: Option<Instant>,
    /// An attempt that waits for `not_before`.
    postponed: Option<Attempt>,
    /// No attempt begins before this: PAM's delay after a wrong password.
    not_before: Instant,
    switch: Option<Switch>,
    /// Why a session ended at once, until its worker sends the log.
    failure: Option<(WorkerId, String)>,
    /// What a login screen that does not exist yet should say.
    untold: Option<ToGreeter>,
    /// Set when the service stops: when to go at the latest.
    stopping: Option<Instant>,
    /// The time of the event that is being handled, and what it leads to.
    now: Instant,
    actions: Vec<Action>,
}

#[derive(Debug)]
struct Greeter {
    /// The worker that runs it.
    id: WorkerId,
    kind: GreeterKind,
    since: Instant,
    fate: Fate,
    /// It has shown something.
    ready: bool,
    /// None while its VT is in the background: nobody sees it there, and to
    /// ask would wake it for nothing.
    watch: Option<Watch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Somebody may be using it.
    Stays,
    /// Its work is done, and it has been told to exit. It is killed if it
    /// has not by then.
    Leaves { by: Option<Instant> },
    /// It has been killed: it did not answer, or showed nothing.
    Hangs,
}

/// How a login screen in front is kept an eye on. One that hangs is worse
/// than none: it has the keyboard, and with it the keys that switch VTs.
#[derive(Debug)]
struct Watch {
    since: Instant,
    ping_at: Instant,
    /// When it has to have answered the last ping.
    answer_by: Option<Instant>,
}

impl Greeter {
    /// Whether it hears what it is told.
    fn listens(&self) -> bool {
        self.fate == Fate::Stays
    }

    /// When it has to have done something, and what it fails to do.
    fn limits(&self) -> impl Iterator<Item = (Instant, &'static str)> {
        let exit = if let Fate::Leaves { by } = self.fate { by } else { None };
        let watch = self.watch.as_ref().filter(|_| self.listens());
        let frame = watch.filter(|_| !self.ready).map(|watch| watch.since + FIRST_FRAME_LIMIT);
        let answer = watch.and_then(|watch| watch.answer_by);
        [(exit, "does not leave"), (frame, "shows nothing"), (answer, "does not answer")]
            .into_iter()
            .filter_map(|(limit, what)| Some((limit?, what)))
    }

    /// What it has not done in time.
    fn failure(&self, now: Instant) -> Option<&'static str> {
        self.limits().find_map(|(limit, what)| (now >= limit).then_some(what))
    }

    fn deadline(&self) -> Option<Instant> {
        let ping = self.watch.as_ref().filter(|_| self.listens()).map(|watch| watch.ping_at);
        self.limits().map(|(limit, _)| limit).chain(ping).min()
    }
}

#[derive(Debug)]
struct Attempt {
    /// The login screen's number for it. None for an autologin.
    number: Option<u32>,
    login: Login,
}

#[derive(Debug)]
struct Worker {
    stage: Stage,
    /// Nobody has typed a password for it.
    autologin: bool,
    /// Who was let in, and to what.
    login: Option<(String, SessionId)>,
}

/// Where a worker is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// It runs the login screen.
    Greeter,
    /// PAM is asking questions.
    Authenticating,
    /// PAM is content. A VT is being looked for.
    Accepted,
    /// PAM opens the session, while the login screen says goodbye.
    Opening { vt: u32, open: bool, farewell: bool, farewell_by: Instant },
    /// The session's VT is about to come to the front.
    Switching { vt: u32 },
    /// The session has started, but may still turn out not to work.
    Settling { vt: u32, since: Instant },
    /// A user is logged in.
    Running { vt: u32 },
    /// The session has ended. The worker answers for its VT until that is in
    /// the background.
    Ended { vt: u32 },
    /// Nothing more is expected from it than to exit.
    Closing { vt: Option<u32> },
}

impl Stage {
    /// The VT of a session that is there, or is about to be.
    fn lives_on(self) -> Option<u32> {
        match self {
            Self::Opening { vt, .. } | Self::Switching { vt } | Self::Settling { vt, .. } | Self::Running { vt } => {
                Some(vt)
            }
            _ => None,
        }
    }

    /// The VT of a session that is over.
    fn left_behind(self) -> Option<u32> {
        match self {
            Self::Ended { vt } => Some(vt),
            Self::Closing { vt } => vt,
            _ => None,
        }
    }
}

/// A VT switch that is asked for until it happens.
#[derive(Debug)]
struct Switch {
    target: u32,
    purpose: Purpose,
    began: Instant,
    ask_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Purpose {
    /// Back to the login screen.
    LoginScreen,
    /// This worker's session starts when its VT is in front.
    Start(WorkerId),
    /// This user returns to a session that is running.
    Return(String),
}

impl Seat {
    /// A seat without a login screen: the first [`Event::Time`] starts one.
    /// `at_boot` is whether an autologin is due.
    pub fn new(
        vt: u32,
        front: u32,
        greeter: GreeterKind,
        rules: Rules,
        remembered: State,
        at_boot: bool,
        now: Instant,
    ) -> Self {
        let mut seat = Self {
            vt,
            front,
            deserted: false,
            rules,
            remembered,
            workers: BTreeMap::new(),
            last_id: 0,
            greeter: None,
            greeter_kind: greeter,
            preferred_kind: greeter,
            greeter_failures: 0,
            greeter_due: Some(now),
            postponed: None,
            not_before: now,
            switch: None,
            failure: None,
            untold: None,
            stopping: None,
            now,
            actions: Vec::new(),
        };
        if at_boot {
            seat.plan_autologin();
        }
        seat
    }

    /// The only place that decides what happens next.
    pub fn on(&mut self, event: Event, now: Instant) -> Vec<Action> {
        self.now = now;
        match event {
            Event::Time => {}
            Event::Front(vt) => self.on_front(vt),
            Event::Greeter(id, message) => self.on_greeter(id, message),
            Event::Worker(id, message) => self.on_worker(id, message),
            Event::Vt(id, vt) => self.on_vt_found(id, vt),
            Event::Gone(id, how) => self.on_gone(id, &how),
            Event::Rules(rules) => self.on_rules(rules),
            Event::Stop => self.on_stop(),
        }
        self.on_time();
        // Whatever has failed, and however often.
        if self.switch.is_none() && (self.deserted || self.is_left_behind(self.front)) {
            self.switch_to(self.vt, Purpose::LoginScreen);
        }
        std::mem::take(&mut self.actions)
    }

    /// When to come back with [`Event::Time`], if nothing happens before.
    pub fn deadline(&self) -> Option<Instant> {
        let stages = self.workers.values().filter_map(|worker| match worker.stage {
            Stage::Opening { open: true, farewell_by, .. } => Some(farewell_by),
            Stage::Settling { since, .. } => Some(since + SETTLING),
            _ => None,
        });
        stages
            .chain(self.switch.as_ref().map(|switch| switch.ask_at))
            .chain(self.postponed.as_ref().map(|_| self.not_before))
            .chain(self.greeter_due)
            .chain(self.greeter.as_ref().and_then(Greeter::deadline))
            .chain(self.stopping)
            .min()
    }

    fn on_time(&mut self) {
        if self.greeter_due.is_some_and(|due| self.now >= due) {
            self.start_greeter();
        }
        if self.now >= self.not_before
            && let Some(attempt) = self.postponed.take()
        {
            self.begin(attempt);
        }
        if self.switch.as_ref().is_some_and(|switch| self.now >= switch.ask_at) {
            self.ask_for_switch();
        }
        let ids: Vec<WorkerId> = self.workers.keys().copied().collect();
        for id in ids {
            match self.stage(id) {
                Some(Stage::Opening { open: true, farewell_by, .. }) if self.now >= farewell_by => {
                    self.log("the login screen takes too long to say goodbye, going on without it");
                    self.show_session(id);
                }
                Some(Stage::Settling { vt, since }) if self.now >= since + SETTLING => {
                    self.set_stage(id, Stage::Running { vt });
                    if let Some((user, session)) = self.workers[&id].login.clone() {
                        self.remember(&user, Some(&session));
                    }
                    self.dismiss_greeter();
                }
                _ => {}
            }
        }
        self.watch_greeter();
        if self.stopping.is_some_and(|limit| self.greeter.is_none() || self.now >= limit) {
            self.act(Action::Exit);
        }
    }

    fn on_stop(&mut self) {
        self.stopping = Some(self.now + STOP_LIMIT);
        self.greeter_due = None;
        self.abandon_attempt();
        self.dismiss_greeter();
    }

    /// The next login screen goes by the new rules, and gets another chance
    /// to be the graphical one. One that somebody may be looking at is left
    /// alone.
    fn on_rules(&mut self, rules: Rules) {
        self.rules = rules;
        self.greeter_kind = self.preferred_kind;
        self.greeter_failures = 0;
        if self.front != self.vt && self.switch.is_none() && self.attempt().is_none() && self.postponed.is_none() {
            self.dismiss_greeter();
        }
    }

    // The login screen

    fn start_greeter(&mut self) {
        self.greeter_due = None;
        let (id, kind) = (self.new_worker(Stage::Greeter, false), self.greeter_kind);
        self.greeter = Some(Greeter { id, kind, since: self.now, fate: Fate::Stays, ready: false, watch: None });
        self.act(Action::StartGreeter(id, kind));
        let remembered = if self.rules.remember { self.remembered.for_message() } else { State::default() };
        self.tell_greeter(ToGreeter::Hello { version: VERSION, remembered });
        if let Some(message) = self.untold.take() {
            self.tell_greeter(message);
        }
    }

    /// Ends the login screen: its work is done. A new one follows, which
    /// knows nothing of what was typed into this one.
    fn dismiss_greeter(&mut self) {
        let by = Some(self.now + ANSWER_LIMIT);
        if let Some(greeter) = self.greeter.as_mut().filter(|greeter| greeter.listens()) {
            greeter.fate = Fate::Leaves { by };
            self.act(Action::TellGreeter(ToGreeter::Exit));
        }
    }

    /// Asks the login screen whether it is alive, and kills it if it is not.
    fn watch_greeter(&mut self) {
        let (now, in_front) = (self.now, self.front == self.vt);
        let Some(greeter) = &mut self.greeter else { return };
        if !in_front {
            greeter.watch = None;
        }
        if let Some(what) = greeter.failure(now) {
            let id = greeter.id;
            greeter.fate = if greeter.listens() { Fate::Hangs } else { Fate::Leaves { by: None } };
            self.log(format!("the login screen {what}, killing it"));
            return self.act(Action::TellWorker(id, ToWorker::KillGreeter));
        }
        if !in_front || !greeter.listens() {
            return;
        }
        let watch = greeter.watch.get_or_insert(Watch { since: now, ping_at: now, answer_by: None });
        if now >= watch.ping_at {
            watch.ping_at = now + PING_EVERY;
            watch.answer_by.get_or_insert(now + ANSWER_LIMIT);
            self.tell_greeter(ToGreeter::Ping);
        }
    }

    /// Its worker has exited, and so has its session with logind.
    fn on_greeter_gone(&mut self, greeter: &Greeter) {
        if !self.is_autologin() {
            self.abandon_attempt();
        }
        if self.stopping.is_some() {
            return;
        }
        if let Fate::Leaves { .. } = greeter.fate {
            self.greeter_failures = 0;
            self.greeter_due = Some(self.now);
            return;
        }
        if greeter.kind == GreeterKind::Text && self.now >= greeter.since + TEXT_WORKS {
            self.greeter_failures = 0;
        }
        self.greeter_failures += 1;
        match greeter.kind {
            GreeterKind::Graphical if greeter.fate == Fate::Hangs || self.greeter_failures >= GRAPHICAL_TRIES => {
                self.log("the graphical login screen does not work here, using the text greeter until the next reload");
                self.greeter_kind = GreeterKind::Text;
                self.greeter_failures = 0;
                self.greeter_due = Some(self.now);
            }
            GreeterKind::Text if self.greeter_failures >= TEXT_TRIES => {
                self.act(Action::GiveUp(format!("the login screen has failed {TEXT_TRIES} times in a row")));
            }
            _ => {
                self.log("the login screen ended by itself, starting it again");
                self.greeter_due = Some(self.now + GREETER_PAUSE * self.greeter_failures);
            }
        }
    }

    /// Without a login screen, or with one that does not listen, things go
    /// on: nothing here depends on it.
    fn tell_greeter(&mut self, message: ToGreeter) {
        if self.greeter.as_ref().is_some_and(Greeter::listens) {
            self.act(Action::TellGreeter(message));
        }
    }

    /// Says why there is a login screen and not a session, if need be as
    /// soon as there is one to say it.
    fn tell_failure(&mut self, reason: String, log: Vec<String>) {
        let message = ToGreeter::Failed { reason, log };
        if self.greeter.as_ref().is_some_and(Greeter::listens) {
            self.act(Action::TellGreeter(message));
        } else {
            self.untold = Some(message);
        }
    }

    fn on_greeter(&mut self, id: WorkerId, message: FromGreeter) {
        let Some(greeter) = self.greeter.as_mut().filter(|greeter| greeter.id == id && greeter.listens()) else {
            return;
        };
        // Whatever it says, it is alive.
        if let Some(watch) = &mut greeter.watch {
            watch.answer_by = None;
        }
        match message {
            FromGreeter::FirstFrame => {
                greeter.ready = true;
                // One that started in the background had to wait for its turn.
                let since = greeter.watch.as_ref().map_or(greeter.since, |watch| watch.since);
                let took = self.now.duration_since(since).as_millis();
                self.log(format!("the login screen is ready after {took} ms"));
            }
            FromGreeter::Alive => {}
            FromGreeter::Begin { attempt, user, session, clean } => {
                let environment = if clean { Environment::Clean } else { self.rules.environment };
                let login = Login { user, session: Some(session), environment, allow_root: self.rules.allow_root };
                self.on_begin(Attempt { number: Some(attempt), login });
            }
            FromGreeter::Cancel => self.abandon_attempt(),
            FromGreeter::FarewellShown => self.on_farewell(),
        }
    }

    // Attempts to log in

    /// The worker of the login that is under way: one at a time.
    fn attempt(&self) -> Option<WorkerId> {
        self.workers.iter().find_map(|(&id, worker)| match worker.stage {
            Stage::Authenticating
            | Stage::Accepted
            | Stage::Opening { .. }
            | Stage::Switching { .. }
            | Stage::Settling { .. } => Some(id),
            Stage::Greeter | Stage::Running { .. } | Stage::Ended { .. } | Stage::Closing { .. } => None,
        })
    }

    fn is_autologin(&self) -> bool {
        match (&self.postponed, self.attempt()) {
            (Some(attempt), _) => attempt.number.is_none(),
            (None, Some(id)) => self.workers[&id].autologin,
            (None, None) => false,
        }
    }

    fn on_begin(&mut self, attempt: Attempt) {
        self.abandon_attempt();
        let returning = matches!(&self.switch, Some(Switch { purpose: Purpose::Return(_), .. }));
        if self.attempt().is_some() || returning {
            // It ends with the login screen gone, or told what went wrong.
            self.log("a session is about to come to the front, not beginning another login");
        } else if self.stopping.is_none() {
            // As soon as the delay has passed, see `on_time`.
            self.postponed = Some(attempt);
        }
    }

    fn plan_autologin(&mut self) {
        let Some(Autologin { user, session, .. }) = self.rules.autologin.clone() else { return };
        let last = || self.remembered.last_session.get(&user).filter(|_| self.rules.remember);
        let session = session.or_else(|| self.rules.default_session.clone()).or_else(|| last().cloned());
        let (environment, allow_root) = (self.rules.environment, self.rules.allow_root);
        self.postponed = Some(Attempt { number: None, login: Login { user, session, environment, allow_root } });
    }

    fn begin(&mut self, Attempt { number, login }: Attempt) {
        let worker = self.new_worker(Stage::Authenticating, number.is_none());
        if number.is_none() {
            self.log(format!("logging {} in without a password", login.user));
            self.tell_greeter(ToGreeter::Autologin { user: login.user.clone() });
        }
        self.act(Action::StartLogin { worker, attempt: number, login });
    }

    /// Ends the attempt, if PAM has not accepted it yet. Killing the worker
    /// is the only way that leaves no trace in `pam_faillock`.
    fn abandon_attempt(&mut self) {
        self.postponed = None;
        if let Some(id) = self.attempt()
            && self.stage(id) == Some(Stage::Authenticating)
        {
            self.set_stage(id, Stage::Closing { vt: None });
            self.act(Action::Kill(id));
        }
    }

    // Workers

    fn new_worker(&mut self, stage: Stage, autologin: bool) -> WorkerId {
        self.last_id += 1;
        self.workers.insert(self.last_id, Worker { stage, autologin, login: None });
        self.last_id
    }

    fn stage(&self, id: WorkerId) -> Option<Stage> {
        self.workers.get(&id).map(|worker| worker.stage)
    }

    /// Whether this VT is no place to go to any more. The kernel may give the
    /// number to a new session before the old one's worker is gone.
    fn is_left_behind(&self, vt: u32) -> bool {
        let any = |of: fn(Stage) -> Option<u32>| self.workers.values().any(|worker| of(worker.stage) == Some(vt));
        any(Stage::left_behind) && !any(Stage::lives_on)
    }

    fn set_stage(&mut self, id: WorkerId, stage: Stage) {
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.stage = stage;
        }
    }

    fn on_worker(&mut self, id: WorkerId, message: FromWorker) {
        let Some(stage) = self.stage(id) else { return };
        match (message, stage) {
            (FromWorker::Denied { retry_after_ms }, Stage::Authenticating) => {
                self.log(format!("login refused, the next attempt waits {retry_after_ms} ms"));
                self.not_before = self.now + Duration::from_millis(retry_after_ms.into());
                self.set_stage(id, Stage::Closing { vt: None });
            }
            (FromWorker::Accepted { user, session, running }, Stage::Authenticating) => {
                self.on_accepted(id, user, session, running);
            }
            (FromWorker::SessionOpen, Stage::Opening { vt, farewell, farewell_by, .. }) => {
                self.set_stage(id, Stage::Opening { vt, open: true, farewell, farewell_by });
                if farewell {
                    self.show_session(id);
                }
            }
            (FromWorker::Ended { how }, Stage::Greeter) => self.log(format!("the login screen has ended: {how}")),
            (FromWorker::Failed { reason }, Stage::Greeter) => {
                self.log(format!("the login screen did not start: {reason}"));
            }
            (FromWorker::Failed { reason }, Stage::Authenticating | Stage::Opening { .. }) => {
                self.tell_failure(reason, Vec::new());
                let vt = if let Stage::Opening { vt, .. } = stage { Some(vt) } else { None };
                self.set_stage(id, Stage::Closing { vt });
            }
            (FromWorker::Ended { how }, Stage::Settling { vt, since }) => {
                let lived = self.now.duration_since(since);
                self.log(format!("the session on VT {vt} has ended after {} ms: {how}", lived.as_millis()));
                self.failure = Some((id, format!("The session ended after {:.1} s: {how}", lived.as_secs_f32())));
                self.on_session_ended(id, vt);
            }
            (FromWorker::Ended { how }, Stage::Running { vt }) => {
                self.log(format!("the session on VT {vt} has ended: {how}"));
                let in_front = self.front == vt;
                self.on_session_ended(id, vt);
                self.log_in_again(in_front);
            }
            (FromWorker::Log(log), _) => self.report_failure(id, log),
            // From a worker that was abandoned a moment ago.
            (_, Stage::Closing { .. }) => {}
            (message, stage) => self.log(format!("a worker said {message:?} while {stage:?}")),
        }
    }

    fn on_accepted(&mut self, id: WorkerId, user: String, session: SessionId, running: Option<Running>) {
        // logind may not have heard yet that a session is over.
        let running = running.filter(|running| self.rules.reuse && !self.is_left_behind(running.vt));
        if let Some(Running { id: name, vt }) = running {
            self.log(format!("{user} returns to session {name} on VT {vt}"));
            self.act(Action::TellWorker(id, ToWorker::Release));
            self.set_stage(id, Stage::Closing { vt: None });
            // Whoever locked it meant it, so that takes a password.
            if !self.workers.get(&id).is_some_and(|worker| worker.autologin) {
                self.act(Action::Unlock(name));
            }
            return self.switch_to(vt, Purpose::Return(user));
        }
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.stage = Stage::Accepted;
            worker.login = Some((user, session));
        }
        self.act(Action::FindVt(id));
    }

    fn on_vt_found(&mut self, id: WorkerId, vt: Result<u32, String>) {
        let Some(Worker { stage: Stage::Accepted, login: Some((user, session)), .. }) = self.workers.get(&id) else {
            return;
        };
        let vt = match vt {
            Ok(vt) => vt,
            Err(e) => {
                self.log(format!("finding a VT for {user}: {e}"));
                self.act(Action::TellWorker(id, ToWorker::Release));
                self.set_stage(id, Stage::Closing { vt: None });
                return self.tell_failure(format!("There is no room for another session: {e}"), Vec::new());
            }
        };
        let starting = ToGreeter::Starting { session: session.to_string() };
        self.log(format!("{user} is logging in to {session} on VT {vt}"));
        // Nobody says goodbye where nobody is.
        let farewell = self.greeter.as_ref().is_none_or(|greeter| !greeter.listens());
        self.tell_greeter(starting);
        self.act(Action::TellWorker(id, ToWorker::OpenSession { vt }));
        let farewell_by = self.now + FAREWELL_LIMIT;
        self.set_stage(id, Stage::Opening { vt, open: false, farewell, farewell_by });
    }

    fn on_gone(&mut self, id: WorkerId, how: &str) {
        let Some(worker) = self.workers.remove(&id) else { return };
        match worker.stage {
            Stage::Greeter => {
                if let Some(greeter) = self.greeter.take_if(|greeter| greeter.id == id) {
                    self.on_greeter_gone(&greeter);
                }
            }
            Stage::Authenticating => {
                self.log(format!("a worker ended in the middle of a login: {how}"));
                self.not_before = self.now + CRASH_DELAY;
                self.tell_failure(format!("The login process ended unexpectedly: {how}"), Vec::new());
            }
            Stage::Accepted => self.tell_failure(format!("The session was not started: {how}"), Vec::new()),
            Stage::Opening { vt, .. } | Stage::Switching { vt } => {
                self.log(format!("a worker ended while it opened a session: {how}"));
                self.tell_failure(format!("The session was not started: {how}"), Vec::new());
                self.return_from(vt);
            }
            Stage::Settling { vt, .. } => {
                self.log(format!("the worker of the session on VT {vt} has ended: {how}; the session goes on"));
                self.dismiss_greeter();
            }
            Stage::Running { vt } => {
                self.log(format!("the worker of the session on VT {vt} has ended: {how}; the session goes on"));
            }
            Stage::Ended { vt } | Stage::Closing { vt: Some(vt) } => self.return_from(vt),
            Stage::Closing { vt: None } => {}
        }
        // If it has not sent a log, there is none.
        self.report_failure(id, Vec::new());
    }

    fn report_failure(&mut self, id: WorkerId, log: Vec<String>) {
        if let Some((_, reason)) = self.failure.take_if(|(worker, _)| *worker == id) {
            self.tell_failure(reason, log);
        }
    }

    fn remember(&mut self, user: &str, session: Option<&SessionId>) {
        if self.rules.remember && self.remembered.remember(user, session) {
            self.act(Action::Save(self.remembered.clone()));
        }
    }

    // From the login screen to a session and back

    fn on_farewell(&mut self) {
        let Some(id) = self.attempt() else { return };
        if let Some(Stage::Opening { vt, open, farewell_by, .. }) = self.stage(id) {
            self.set_stage(id, Stage::Opening { vt, open, farewell: true, farewell_by });
            if open {
                self.show_session(id);
            }
        }
    }

    /// Brings a session's VT to the front. The session starts when it is there.
    fn show_session(&mut self, id: WorkerId) {
        if let Some(Stage::Opening { vt, .. }) = self.stage(id) {
            self.set_stage(id, Stage::Switching { vt });
            self.switch_to(vt, Purpose::Start(id));
        }
    }

    fn on_session_ended(&mut self, id: WorkerId, vt: u32) {
        self.set_stage(id, Stage::Ended { vt });
        self.return_from(vt);
        // Nobody is looking, so nothing has to change in front of them.
        self.release_background_vts();
    }

    /// After a logout, not after every end of a session: if somebody else is
    /// still logged in or logging in, the seat is theirs.
    fn log_in_again(&mut self, in_front: bool) {
        let in_use = self.workers.values().any(|worker| matches!(worker.stage, Stage::Running { .. }));
        let again = self.rules.autologin.as_ref().is_some_and(|autologin| autologin.again);
        if again
            && in_front
            && !in_use
            && self.attempt().is_none()
            && self.postponed.is_none()
            && self.stopping.is_none()
        {
            self.plan_autologin();
        }
    }

    /// Nothing is left on `vt`, and nobody needs to go there any more. If it
    /// is in front, the login screen follows, see [`Self::on`].
    fn return_from(&mut self, vt: u32) {
        if self.workers.values().any(|worker| worker.stage.lives_on() == Some(vt)) {
            return;
        }
        if let Some(switch) = self.switch.take_if(|switch| switch.target == vt)
            && let Purpose::Return(_) = switch.purpose
        {
            self.tell_failure("The session has just ended.".to_owned(), Vec::new());
        }
        self.deserted |= self.front == vt;
    }

    fn switch_to(&mut self, target: u32, purpose: Purpose) {
        self.switch = Some(Switch { target, purpose, began: self.now, ask_at: self.now });
        self.ask_for_switch();
    }

    /// Asks the kernel, which forgets a request now and then, until the VT
    /// is in front.
    fn ask_for_switch(&mut self) {
        let Some(switch) = &mut self.switch else { return };
        if self.now < switch.began + SWITCH_LIMIT {
            switch.ask_at = self.now + ASK_AGAIN;
            let target = switch.target;
            return self.act(Action::Activate(target));
        }
        let Some(Switch { target, purpose, .. }) = self.switch.take() else { return };
        self.log(format!("VT {target} did not come to the front"));
        self.act(Action::DescribeVt(target));
        match purpose {
            Purpose::Start(id) => {
                self.act(Action::TellWorker(id, ToWorker::Release));
                self.set_stage(id, Stage::Closing { vt: Some(target) });
                self.tell_failure("The screen did not change to the new session.".to_owned(), Vec::new());
            }
            Purpose::Return(_) => {
                self.tell_failure("The screen did not change to the running session.".to_owned(), Vec::new());
            }
            // The kernel waits for an owner that does not answer, or refuses.
            // In text mode and without one it has no reason to.
            Purpose::LoginScreen => self.release(|_| true),
        }
    }

    fn on_front(&mut self, vt: u32) {
        if vt != self.front {
            self.log(format!("VT {vt} is in front"));
            self.front = vt;
            self.deserted = false;
        }
        if let Some(switch) = self.switch.take_if(|switch| switch.target == vt) {
            let took = self.now.duration_since(switch.began).as_millis();
            self.log(format!("VT {vt} came to the front in {took} ms"));
            match switch.purpose {
                Purpose::LoginScreen => {}
                Purpose::Start(id) => {
                    self.act(Action::TellWorker(id, ToWorker::Go));
                    self.set_stage(id, Stage::Settling { vt, since: self.now });
                }
                Purpose::Return(user) => {
                    self.remember(&user, None);
                    self.dismiss_greeter();
                }
            }
        }
        self.release_background_vts();
    }

    /// The VTs of ended sessions can be put back once nobody sees it.
    fn release_background_vts(&mut self) {
        let front = self.front;
        self.release(|vt| vt != front);
    }

    fn release(&mut self, which: impl Fn(u32) -> bool) {
        let ended: Vec<(WorkerId, u32)> = self
            .workers
            .iter()
            .filter_map(|(&id, worker)| match worker.stage {
                Stage::Ended { vt } if which(vt) => Some((id, vt)),
                _ => None,
            })
            .collect();
        for (id, vt) in ended {
            self.act(Action::TellWorker(id, ToWorker::Release));
            self.set_stage(id, Stage::Closing { vt: Some(vt) });
        }
    }

    fn act(&mut self, action: Action) {
        self.actions.push(action);
    }

    fn log(&mut self, line: impl Into<String>) {
        self.act(Action::Log(line.into()));
    }
}
