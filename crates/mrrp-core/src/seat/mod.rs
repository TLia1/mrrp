//! The daemon's decisions, all in one place: events go in, actions come out
//! (docs/design/architecture.md, "The seat is a state machine").
//!
//! Nothing here opens a file, asks the system or looks at the clock, so
//! `tests` can play every order of events there is. `mrrpd` tells a [`Seat`]
//! what has happened and does what it answers.

mod beside;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::config::{Config, DefaultSession, Environment, Method, PowerAction};
use crate::control::{self, Answer, Request, Role, Status};
use crate::message::{
    FromGreeter, FromWorker, GreeterKind, Here, Login, Running, SessionState, ToGreeter, ToWorker, VERSION, Wanted,
};
use crate::session::SessionId;
use crate::state::State;

/// A session that ends sooner after its first frame did not work, and the
/// login screen says why.
pub const SETTLING: Duration = Duration::from_secs(3);

/// How long a requested VT switch may take before it is requested again:
/// the kernel forgets one now and then.
const ASK_AGAIN: Duration = Duration::from_millis(50);

/// How long a VT switch may take, with all its repetitions.
const SWITCH_LIMIT: Duration = Duration::from_secs(3);

/// How long the login screen may take to say goodbye. One that has not shown
/// anything yet is still looking for the graphics card, which the session
/// needs as well, so it has [`FIRST_FRAME_LIMIT`].
const FAREWELL_LIMIT: Duration = Duration::from_millis(400);

/// How long the boot splash may take to stand still, or to end.
const SPLASH_LIMIT: Duration = Duration::from_secs(2);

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

/// A text greeter that lasts this long works.
const TEXT_WORKS: Duration = Duration::from_secs(10);

/// So many that do not, one after the other, and it is better to give up:
/// systemd tries again, and then starts a text login.
const TEXT_TRIES: u32 = 3;

/// How long to wait before another try, times the number of failures.
const GREETER_PAUSE: Duration = Duration::from_millis(200);

/// The longest list of users for [`ToGreeter::LoggedIn`], in bytes.
const LONGEST_LIST: usize = 3000;

/// Each worker gets a number of its own, which is never used again.
pub type WorkerId = u32;

/// And so does each caller on the control socket.
pub type ClientId = u32;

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
    /// So has the desktop of a worker that was [`Self::Gone`] before it.
    DesktopGone(WorkerId),
    /// The answer to [`Action::HoldSplash`]: whether there is one.
    SplashHeld(bool),
    /// The answer to [`Action::EndSplash`] and [`Action::KillSplash`]. There
    /// is none any more.
    SplashEnded,
    /// The configuration has been read again.
    Rules(Rules),
    /// Somebody wants something, on the control socket. The kernel says which
    /// user that is. Answered by [`Action::Answer`] or [`Action::Report`].
    Request(ClientId, u32, Request),
    /// The service is to stop. The sessions are to go on.
    Stop,
}

/// Something to do, in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Own the login screen's VT, in graphics mode, for as long as there is
    /// no login screen: no text console may be seen there, and the kernel
    /// needs somebody to ask before it switches away.
    HoldVt,
    /// Start a worker that runs the login screen, and send what follows to it.
    StartGreeter(WorkerId, GreeterKind),
    /// Start a worker that talks to the login screen, if there is an attempt
    /// to connect it to. Without one, it asks nobody for a password.
    StartLogin {
        worker: WorkerId,
        attempt: Option<u32>,
        login: Login,
    },
    /// Start a worker that tries another method for the same attempt.
    StartMethod {
        worker: WorkerId,
        attempt: u32,
        method: Method,
        login: Login,
    },
    TellGreeter(ToGreeter),
    TellWorker(WorkerId, ToWorker),
    /// From now on this worker goes on without the daemon. See to it that the
    /// next one finds it, and hands it to [`Seat::take_back`].
    Keep(WorkerId),
    /// The same for the desktop on this VT, whose worker is gone. Say when it
    /// has ended too, with [`Event::DesktopGone`].
    KeepDesktop(WorkerId, u32),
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
    /// Make the boot splash let go of the screen, but leave its picture there.
    /// Answered by [`Event::SplashHeld`].
    HoldSplash,
    /// Give the login screen the pictures that the boot splash has left, if
    /// it has said what they are: they are root's to read
    /// ([`crate::splash`]).
    GiveSplash,
    /// End the boot splash, and take its picture away unless something else
    /// is on the screen already. Answered by [`Event::SplashEnded`].
    EndSplash {
        is_covered: bool,
    },
    /// The boot splash hangs, and nobody else can draw while it has the
    /// screen: kill it. Answered by [`Event::SplashEnded`].
    KillSplash,
    Save(State),
    /// Somebody at the login screen wants the computer to do this.
    Power(PowerAction),
    /// Read the configuration again. Answered by [`Event::Rules`].
    ReadRules,
    Answer(ClientId, Answer),
    /// Answer with this, after adding the daemon's own process, and those of
    /// these workers, to it.
    Report {
        client: ClientId,
        status: Status,
        workers: Vec<(Role, WorkerId)>,
    },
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
    /// How long the login screen stays when nobody needs it.
    pub idle_exit: Duration,
    /// How long a session may show nothing. None: as long as it likes.
    pub start_timeout: Option<Duration>,
    pub environment: Environment,
    /// None: the last one.
    pub default_session: Option<SessionId>,
    pub autologin: Option<Autologin>,
    /// What anybody may do with the computer who can touch it.
    pub power: Vec<PowerAction>,
    /// The login screen is a program that Mrrp has not written.
    pub foreign: bool,
    /// What a user may do instead of typing the password.
    pub methods: Vec<Method>,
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
            idle_exit: Duration::from_secs(config.greeter.idle_exit.into()),
            start_timeout: match config.sessions.start_timeout {
                0 => None,
                seconds => Some(Duration::from_secs(seconds.into())),
            },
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
            power: config.greeter.power.clone(),
            foreign: config.greeter.command.is_some(),
            methods: config.users.beside_password.clone(),
        }
    }
}

/// What the daemon finds when it starts.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// The login screen's VT.
    pub vt: u32,
    /// The VT in front.
    pub front: u32,
    /// Only a text greeter.
    pub text: bool,
    /// The computer has just been switched on, so an autologin is due.
    pub at_boot: bool,
    /// The boot splash, if there is one, is the daemon's to end.
    pub splash: bool,
}

/// What the daemon before this one has started, and that goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// A worker that has a session, or had one.
    Session,
    /// A worker that runs a login screen, which has lost its daemon and
    /// leaves.
    Greeter,
    /// A desktop without a worker.
    Desktop { vt: u32 },
}

/// The boot splash. One that were left running would paint the console over
/// the desktop's last frame whenever its VT comes to the front, so it ends
/// on every path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Splash {
    /// There may be one. Nobody has looked yet.
    Unknown,
    /// It has been told to stand still.
    Asked,
    /// Its picture stays until there is another one.
    Held,
    /// The screen has to be empty for what comes next.
    Ending,
    /// It has not done what it was told.
    Dying,
    /// There is none, or none to care about.
    Gone,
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
    /// What the next login screen is.
    greeter_kind: GreeterKind,
    only_text: bool,
    /// The next one has the default theme because somebody has asked for it,
    /// and only until somebody has logged in.
    is_by_request: bool,
    /// Why it is not the one that the configuration names.
    notice: Option<String>,
    text_failures: u32,
    /// When to start the next login screen, if there is none and somebody
    /// needs one. It may be the boot splash that it waits for, but not longer
    /// than this.
    greeter_due: Option<Instant>,
    splash: Splash,
    /// The login screen's VT is still as the daemon has found it.
    is_vt_untouched: bool,
    /// An attempt that waits for `not_before`.
    postponed: Option<Attempt>,
    /// What else the one that is under way accepts.
    methods: Vec<beside::Beside>,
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
    /// It has been told that a session starts: it says goodbye, and then
    /// watches for the session's first frame.
    leaving: bool,
    /// Since when its VT is in front, if it is.
    in_front_since: Option<Instant>,
    /// None while nobody sees it and nothing is expected of it: to ask would
    /// wake it for nothing.
    watch: Option<Watch>,
    /// When it has last said something.
    heard: Instant,
    /// Since when nobody needs it.
    idle_since: Option<Instant>,
    /// Who it says is logged in.
    logged_in: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Somebody may be using it.
    Stays,
    /// Its work is done, and it has been told to exit. It is killed if it
    /// has not by then.
    Leaves { by: Option<Instant> },
    /// It has been killed, because of this.
    Hangs(&'static str),
}

/// How a login screen in front is kept an eye on. One that hangs is worse
/// than none: it has the keyboard, and with it the keys that switch VTs. And
/// one that watches for a session's first frame must not miss it.
#[derive(Debug)]
struct Watch {
    ping_at: Instant,
    /// When it has to have answered the last ping.
    answer_by: Option<Instant>,
}

impl Greeter {
    /// Whether it hears what it is told.
    fn listens(&self) -> bool {
        self.fate == Fate::Stays
    }

    /// One that has just been started.
    fn new(id: WorkerId, kind: GreeterKind, now: Instant) -> Self {
        Self {
            id,
            kind,
            since: now,
            fate: Fate::Stays,
            ready: false,
            leaving: false,
            in_front_since: None,
            watch: None,
            heard: now,
            idle_since: None,
            logged_in: Vec::new(),
        }
    }

    /// When it has to have done something, and what it fails to do.
    fn limits(&self) -> impl Iterator<Item = (Instant, &'static str)> {
        let exit = if let Fate::Leaves { by } = self.fate { by } else { None };
        let dark_since = self.in_front_since.filter(|_| self.listens() && !self.ready);
        let frame = dark_since.map(|since| since + FIRST_FRAME_LIMIT);
        let answer = self.watch.as_ref().filter(|_| self.listens()).and_then(|watch| watch.answer_by);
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
    /// Who was let in.
    login: Option<Who>,
    /// What logind calls the session, once it is open.
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct Who {
    user: String,
    uid: u32,
    /// What was chosen, if that has a name.
    session: Option<SessionId>,
}

/// Where a worker is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// It runs the login screen.
    Greeter,
    /// Another daemon has started it, and it has not said yet what it does.
    Unknown,
    /// PAM is asking questions.
    Authenticating,
    /// So it does here, for another method.
    Beside,
    /// PAM is content. A VT is being looked for.
    Accepted,
    /// PAM opens the session, while the login screen says goodbye.
    Opening { vt: u32, open: bool, farewell: bool, farewell_by: Instant },
    /// The session's VT is about to come to the front.
    Switching { vt: u32 },
    /// The session has started, but may still turn out not to work. `covered`
    /// is when it has drawn its first frame.
    Settling { vt: u32, since: Instant, covered: Option<Instant> },
    /// A user is logged in.
    Running { vt: u32 },
    /// The same, but the worker's process is gone.
    Orphan { vt: u32 },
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
            Self::Opening { vt, .. } | Self::Switching { vt } => Some(vt),
            stage => stage.desktop(),
        }
    }

    /// The VT of a desktop that has been started, and has not ended.
    fn desktop(self) -> Option<u32> {
        match self {
            Self::Settling { vt, .. } | Self::Running { vt } | Self::Orphan { vt } => Some(vt),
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
    /// Its owner wants to see a session.
    Visit,
}

impl Seat {
    /// A seat without a login screen: the first [`Event::Time`] starts one.
    pub fn new(start: Start, rules: Rules, remembered: State, now: Instant) -> Self {
        let Start { vt, front, text, at_boot, splash } = start;
        let mut seat = Self {
            vt,
            front,
            deserted: false,
            rules,
            remembered,
            workers: BTreeMap::new(),
            last_id: 0,
            greeter: None,
            greeter_kind: GreeterKind::Text,
            only_text: text,
            is_by_request: false,
            notice: None,
            text_failures: 0,
            greeter_due: Some(now),
            splash: if splash { Splash::Unknown } else { Splash::Gone },
            is_vt_untouched: true,
            postponed: None,
            methods: Vec::new(),
            not_before: now,
            switch: None,
            failure: None,
            untold: None,
            stopping: None,
            now,
            actions: Vec::new(),
        };
        seat.greeter_kind = seat.preferred_kind();
        if at_boot {
            seat.plan_autologin();
        }
        seat
    }

    /// Goes on with what the daemon before this one has started. To be called
    /// before the first event.
    pub fn take_back(&mut self, kept: Kept) -> WorkerId {
        match kept {
            Kept::Session => {
                self.go_on_with_sessions();
                let id = self.new_worker(Stage::Unknown, false);
                self.act(Action::TellWorker(id, ToWorker::WhoAreYou));
                id
            }
            Kept::Desktop { vt } => {
                self.go_on_with_sessions();
                self.new_worker(Stage::Orphan { vt }, false)
            }
            Kept::Greeter if self.greeter.is_none() => {
                let id = self.new_worker(Stage::Greeter, false);
                let mut greeter = Greeter::new(id, self.greeter_kind, self.now);
                greeter.fate = Fate::Leaves { by: Some(self.now + ANSWER_LIMIT) };
                self.greeter = Some(greeter);
                // Two would fight over the VT.
                self.greeter_due = None;
                id
            }
            Kept::Greeter => self.new_worker(Stage::Closing { vt: None }, false),
        }
    }

    /// Somebody is at work.
    fn go_on_with_sessions(&mut self) {
        if self.front != self.vt {
            self.greeter_due = None;
        }
        // Nobody knows whether the other daemon got round to this.
        if self.splash == Splash::Unknown {
            self.splash = Splash::Held;
            self.end_splash();
        }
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
            Event::DesktopGone(id) => self.on_desktop_gone(id),
            Event::SplashHeld(held) => self.on_splash_held(held),
            Event::SplashEnded => self.on_splash_ended(),
            Event::Rules(rules) => self.on_rules(rules),
            Event::Request(client, uid, request) => self.on_request(client, uid, request),
            Event::Stop => self.on_stop(),
        }
        // Before anything else that is due: an autologin that follows a logout
        // is to find the login screen there.
        self.leave_dead_vt();
        self.on_time();
        self.leave_dead_vt();
        self.tell_who_is_logged_in();
        std::mem::take(&mut self.actions)
    }

    /// Whatever has failed, and however often.
    fn leave_dead_vt(&mut self) {
        if self.switch.is_none() && (self.deserted || self.is_left_behind(self.front)) {
            self.switch_to(self.vt, Purpose::LoginScreen);
        }
    }

    /// Whether this worker has left a desktop behind, whose end is to be
    /// watched for.
    pub fn has_desktop(&self, id: WorkerId) -> bool {
        matches!(self.stage(id), Some(Stage::Orphan { .. }))
    }

    /// When to come back with [`Event::Time`], if nothing happens before.
    pub fn deadline(&self) -> Option<Instant> {
        let stages = self.workers.values().filter_map(|worker| match worker.stage {
            Stage::Opening { open: true, farewell_by, .. } => Some(farewell_by),
            Stage::Settling { covered: Some(covered), .. } => Some(covered + SETTLING),
            // What is waited for is the login screen's next answer.
            _ => None,
        });
        stages
            .chain(self.switch.as_ref().map(|switch| switch.ask_at))
            .chain(self.postponed.as_ref().filter(|_| !self.is_waiting_for_splash()).map(|_| self.not_before))
            .chain(self.method_due())
            .chain(self.greeter_due)
            .chain(self.greeter.as_ref().and_then(Greeter::deadline))
            .chain(self.idle_until())
            .chain(self.stopping)
            .min()
    }

    fn on_time(&mut self) {
        if self.greeter_due.is_some_and(|due| self.now >= due) {
            self.start_greeter();
        }
        // With nobody to take it over, it may still be as it was.
        let is_free = self.greeter.is_none() && self.greeter_due.is_none() && self.stopping.is_none();
        if self.is_vt_untouched && is_free {
            self.hold_vt();
        }
        // An autologin waits until there is a login screen to be told of it.
        if self.now >= self.not_before
            && !self.is_waiting_for_splash()
            && let Some(attempt) = self.postponed.take()
        {
            self.begin(attempt);
        }
        self.start_methods();
        if self.switch.as_ref().is_some_and(|switch| self.now >= switch.ask_at) {
            self.ask_for_switch();
        }
        let ids: Vec<WorkerId> = self.workers.keys().copied().collect();
        for id in ids {
            match self.stage(id) {
                Some(Stage::Opening { open: true, farewell, farewell_by, .. }) => {
                    // Nobody says goodbye where nobody is.
                    let is_awaited = !farewell && self.is_saying_goodbye();
                    if is_awaited && self.now >= farewell_by {
                        self.log("the login screen takes too long to say goodbye, going on without it");
                    }
                    if !is_awaited || self.now >= farewell_by {
                        self.show_session(id);
                    }
                }
                Some(Stage::Settling { vt, since, covered: None }) => self.wait_for_picture(id, vt, since),
                Some(Stage::Settling { vt, covered: Some(covered), .. }) if self.now >= covered + SETTLING => {
                    self.set_stage(id, Stage::Running { vt });
                    if let Some(Who { user, session, .. }) = self.workers[&id].login.clone() {
                        self.remember(&user, session.as_ref());
                    }
                    self.log(format!("the session on VT {vt} works"));
                    self.dismiss_greeter();
                }
                _ => {}
            }
        }
        self.watch_greeter();
        self.dismiss_idle_greeter();
        let is_done = self.greeter.is_none() && self.splash != Splash::Ending;
        if self.stopping.is_some_and(|limit| is_done || self.now >= limit) {
            self.act(Action::Exit);
        }
    }

    fn on_stop(&mut self) {
        self.stopping = Some(self.now + STOP_LIMIT);
        self.greeter_due = None;
        // Whatever comes after this daemon finds a console that can be seen.
        if matches!(self.splash, Splash::Asked | Splash::Held) {
            self.splash = Splash::Ending;
            self.act(Action::EndSplash { is_covered: false });
        }
        self.abandon_attempt();
        self.dismiss_greeter();
    }

    /// The next login screen goes by the new rules, and gets another chance
    /// to be the graphical one. One that somebody may be looking at is left
    /// alone.
    fn on_rules(&mut self, rules: Rules) {
        self.rules = rules;
        self.use_preferred_greeter();
        if self.front != self.vt && self.switch.is_none() && self.attempt().is_none() && self.postponed.is_none() {
            self.dismiss_greeter();
        }
    }

    // The boot splash

    /// Makes the boot splash ready for a login screen. False if that has to
    /// wait: it is started later then, when the splash has answered, or when
    /// it has had the time to.
    fn prepare_splash(&mut self) -> bool {
        match (self.splash, self.greeter_kind) {
            (Splash::Unknown, kind) if kind.is_ours_to_see() => {
                self.splash = Splash::Asked;
                self.act(Action::HoldSplash);
            }
            (Splash::Held, kind) if kind.is_ours_to_see() => return true,
            // It needs the console, which the splash would cover.
            (Splash::Unknown | Splash::Held, _) | (Splash::Asked, GreeterKind::Text | GreeterKind::Foreign) => {
                self.splash = Splash::Ending;
                self.act(Action::EndSplash { is_covered: false });
            }
            (Splash::Asked | Splash::Ending, _) => {
                self.log("the boot splash does not answer, killing it");
                self.splash = Splash::Dying;
                self.act(Action::KillSplash);
            }
            (Splash::Dying, _) => {
                self.log("the boot splash cannot be killed, going on regardless");
                self.splash = Splash::Gone;
                return true;
            }
            (Splash::Gone, _) => return true,
        }
        self.greeter_due = Some(self.now + SPLASH_LIMIT);
        false
    }

    /// Whether there is no login screen yet because of it.
    fn is_waiting_for_splash(&self) -> bool {
        matches!(self.splash, Splash::Asked | Splash::Ending | Splash::Dying)
    }

    fn on_splash_held(&mut self, held: bool) {
        if self.splash == Splash::Asked {
            if held {
                self.log("the boot splash stands still, until there is something else to see");
            }
            self.splash = if held { Splash::Held } else { Splash::Gone };
            self.greeter_due = self.greeter_due.map(|_| self.now);
        }
    }

    fn on_splash_ended(&mut self) {
        if matches!(self.splash, Splash::Ending | Splash::Dying) {
            self.splash = Splash::Gone;
            self.greeter_due = self.greeter_due.map(|_| self.now);
        }
    }

    /// There is another picture on the screen now, or nobody waits for one.
    fn end_splash(&mut self) {
        if self.splash == Splash::Held {
            self.splash = Splash::Gone;
            self.act(Action::EndSplash { is_covered: true });
        }
    }

    // The login screen

    fn start_greeter(&mut self) {
        self.greeter_due = None;
        if !self.prepare_splash() {
            return;
        }
        if self.is_vt_untouched {
            self.hold_vt();
        }
        let (id, kind) = (self.new_worker(Stage::Greeter, false), self.greeter_kind);
        self.greeter = Some(Greeter::new(id, kind, self.now));
        self.act(Action::StartGreeter(id, kind));
        // Its worker is one of those that outlive the daemon, if only for a
        // moment, and there must not be two login screens.
        self.act(Action::Keep(id));
        let remembered = if self.rules.remember { self.remembered.for_message() } else { State::default() };
        self.tell_greeter(ToGreeter::Hello { version: VERSION, remembered });
        // Before its first frame, which can then be the splash's last.
        if self.splash == Splash::Held {
            self.act(Action::GiveSplash);
        }
        if let Some(notice) = self.notice.clone() {
            self.tell_greeter(ToGreeter::Notice(notice));
        }
        if let Some(message) = self.untold.take() {
            self.tell_greeter(message);
        }
    }

    /// Whether somebody looks at the login screen, or is about to. Anybody
    /// else gets one when they come.
    fn is_greeter_needed(&self) -> bool {
        self.front == self.vt || self.switch.as_ref().is_some_and(|switch| switch.target == self.vt)
    }

    /// Starts a login screen as soon as possible, unless there is one.
    fn want_greeter(&mut self) {
        if self.greeter.is_none() && self.stopping.is_none() {
            self.greeter_due.get_or_insert(self.now);
        }
    }

    /// Whoever comes next has to log in, so there had better be a login screen.
    fn want_greeter_if_last(&mut self) {
        if !self.is_in_use() {
            self.want_greeter();
        }
    }

    /// Whether somebody is logged in, or may be.
    fn is_in_use(&self) -> bool {
        self.has_session() || self.workers.values().any(|worker| worker.stage == Stage::Unknown)
    }

    /// Whether somebody is logged in, or about to be.
    fn has_session(&self) -> bool {
        self.workers.values().any(|worker| worker.stage.lives_on().is_some())
    }

    /// Whether nobody would miss the login screen: somebody is logged in, the
    /// screen shows something else, and no login needs it to go on. What
    /// was begun in it and left there is not worth more than its memory.
    fn is_greeter_idle(&self) -> bool {
        let has_begun = self.attempt().is_some_and(|id| self.stage(id) != Some(Stage::Authenticating));
        self.front != self.vt && self.switch.is_none() && !has_begun && !self.is_autologin() && self.has_session()
    }

    fn idle_until(&self) -> Option<Instant> {
        let greeter = self.greeter.as_ref().filter(|greeter| greeter.listens())?;
        Some(greeter.idle_since? + self.rules.idle_exit)
    }

    fn dismiss_idle_greeter(&mut self) {
        let is_idle = self.is_greeter_idle();
        if let Some(greeter) = &mut self.greeter {
            greeter.idle_since = if is_idle { greeter.idle_since.or(Some(self.now)) } else { None };
        }
        if self.idle_until().is_some_and(|until| self.now >= until) {
            self.log("nobody needs the login screen any more");
            self.dismiss_greeter();
        }
    }

    /// Not before the boot splash has let go of it.
    fn hold_vt(&mut self) {
        self.is_vt_untouched = false;
        self.act(Action::HoldVt);
    }

    /// What the configuration asks for.
    fn preferred_kind(&self) -> GreeterKind {
        match () {
            () if self.only_text => GreeterKind::Text,
            () if self.rules.foreign => GreeterKind::Foreign,
            () => GreeterKind::Graphical,
        }
    }

    fn use_preferred_greeter(&mut self) {
        self.greeter_kind = self.preferred_kind();
        self.is_by_request = false;
        self.notice = None;
        self.text_failures = 0;
    }

    /// Ctrl+Alt+Backspace: there may be nothing else that the theme leaves
    /// to the person in front of it.
    fn on_default_theme(&mut self) {
        // A session that is about to start needs the one that is there.
        let is_wanted = |greeter: &Greeter| greeter.kind == GreeterKind::Graphical && !greeter.leaving;
        if self.greeter.as_ref().is_some_and(is_wanted) {
            self.log("somebody wants the default theme");
            self.abandon_attempt();
            self.dismiss_greeter();
            self.greeter_kind = GreeterKind::DefaultTheme;
            self.is_by_request = true;
        }
    }

    /// Ends the login screen: its work is done. The next one starts when
    /// somebody needs it, and knows nothing of what was typed into this one.
    fn dismiss_greeter(&mut self) {
        if self.is_by_request {
            self.use_preferred_greeter();
        }
        self.end_splash();
        let by = Some(self.now + ANSWER_LIMIT);
        if let Some(greeter) = self.greeter.as_mut().filter(|greeter| greeter.listens()) {
            greeter.fate = Fate::Leaves { by };
            self.act(Action::TellGreeter(ToGreeter::Exit));
        }
    }

    /// Whether a session waits for the login screen to say goodbye, or to
    /// see its first frame.
    fn is_saying_goodbye(&self) -> bool {
        self.greeter.as_ref().is_some_and(|greeter| greeter.listens() && greeter.leaving)
    }

    /// Since when a session has had the screen without drawing anything, as
    /// far as the login screen has said.
    fn dark_since(&self) -> Option<Instant> {
        self.workers.values().find_map(|worker| match worker.stage {
            Stage::Settling { since, covered: None, .. } => Some(since),
            _ => None,
        })
    }

    /// When that session has had enough time.
    fn picture_due(&self) -> Option<Instant> {
        Some(self.dark_since()? + self.rules.start_timeout?)
    }

    /// Asks the login screen whether it is alive, and kills it if it is not.
    fn watch_greeter(&mut self) {
        let (now, in_front, due) = (self.now, self.front == self.vt, self.picture_due());
        let is_needed = in_front || self.dark_since().is_some();
        let Some(greeter) = &mut self.greeter else { return };
        if in_front {
            greeter.in_front_since.get_or_insert(now);
        } else {
            greeter.in_front_since = None;
        }
        if !is_needed {
            greeter.watch = None;
        }
        if let Some(what) = greeter.failure(now) {
            let id = greeter.id;
            greeter.fate = if greeter.listens() { Fate::Hangs(what) } else { Fate::Leaves { by: None } };
            self.log(format!("the login screen {what}, killing it"));
            return self.act(Action::TellWorker(id, ToWorker::KillGreeter));
        }
        if !is_needed || !greeter.listens() {
            return;
        }
        let watch = greeter.watch.get_or_insert(Watch { ping_at: now, answer_by: None });
        // Whoever has not seen a session's picture by then has to be awake.
        if let Some(due) = due.filter(|due| *due > now) {
            watch.ping_at = watch.ping_at.min(due);
        }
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
        self.hold_vt();
        if let Fate::Leaves { .. } = greeter.fate {
            self.text_failures = 0;
            if self.is_greeter_needed() {
                self.want_greeter();
            }
            return;
        }
        let what = if let Fate::Hangs(what) = greeter.fate { what } else { "ended by itself" };
        let (next, notice) = match greeter.kind {
            GreeterKind::Graphical => (GreeterKind::DefaultTheme, "The theme has failed, so this is the default one"),
            GreeterKind::Foreign => {
                (GreeterKind::DefaultTheme, "The program in greeter.command has failed, so this is Mrrp's own")
            }
            GreeterKind::DefaultTheme => (GreeterKind::Text, "The graphical login screen does not work here"),
            GreeterKind::Text => return self.on_text_greeter_failed(greeter),
        };
        self.log(format!("{notice}, until the next reload"));
        self.notice = Some(format!("{notice}. It {what}."));
        self.greeter_kind = next;
        self.is_by_request = false;
        if self.is_greeter_needed() {
            self.want_greeter();
        }
    }

    /// There is nothing simpler, so it gets another chance.
    fn on_text_greeter_failed(&mut self, greeter: &Greeter) {
        if self.now >= greeter.since + TEXT_WORKS {
            self.text_failures = 0;
        }
        self.text_failures += 1;
        if self.text_failures >= TEXT_TRIES {
            return self.act(Action::GiveUp(format!("the login screen has failed {TEXT_TRIES} times in a row")));
        }
        self.log("the login screen ended by itself");
        if self.is_greeter_needed() {
            self.greeter_due = Some(self.now + GREETER_PAUSE * self.text_failures);
        }
    }

    /// Whose name has a mark on the login screen. Not the text greeter's.
    fn tell_who_is_logged_in(&mut self) {
        let mut length = 0;
        let mut users: Vec<String> = Vec::new();
        for worker in self.workers.values() {
            if let (Some(_), Some(Who { user, .. })) = (worker.stage.desktop(), &worker.login)
                && !users.contains(user)
            {
                length += user.len() + 2;
                if length > LONGEST_LIST {
                    break;
                }
                users.push(user.clone());
            }
        }
        users.sort();
        let Some(greeter) = self.greeter.as_mut() else { return };
        if greeter.kind.is_ours_to_see() && greeter.listens() && greeter.logged_in != users {
            greeter.logged_in.clone_from(&users);
            self.act(Action::TellGreeter(ToGreeter::LoggedIn(users)));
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
        if let Some(greeter) = self.greeter.as_mut().filter(|greeter| greeter.listens()) {
            greeter.leaving = false;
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
        greeter.heard = self.now;
        if let Some(watch) = &mut greeter.watch {
            watch.answer_by = None;
        }
        match message {
            FromGreeter::FirstFrame => {
                greeter.ready = true;
                // One that started in the background had to wait for its turn.
                let since = greeter.in_front_since.unwrap_or(greeter.since);
                let took = self.now.duration_since(since).as_millis();
                self.log(format!("the login screen is ready after {took} ms"));
                self.end_splash();
            }
            FromGreeter::Alive => {}
            FromGreeter::Begin { attempt, user, session, clean } => {
                let environment = if clean { Environment::Clean } else { self.rules.environment };
                let session = Wanted::This(session);
                let login = Login { user, session, environment, allow_root: self.rules.allow_root };
                self.on_begin(Attempt { number: Some(attempt), login });
            }
            // It brings a command line, so it has to be one that the
            // administrator has chosen.
            FromGreeter::BeginForeign { attempt, user } if greeter.kind == GreeterKind::Foreign => {
                let Rules { environment, allow_root, .. } = self.rules;
                let login = Login { user, session: Wanted::Program, environment, allow_root };
                self.on_begin(Attempt { number: Some(attempt), login });
            }
            FromGreeter::BeginForeign { .. } => self.log("the login screen may not choose a command"),
            FromGreeter::Cancel => self.abandon_attempt(),
            FromGreeter::FarewellShown => self.on_farewell(),
            FromGreeter::Covered => self.on_covered(),
            FromGreeter::DefaultTheme => self.on_default_theme(),
            FromGreeter::Power(action) => self.on_power(action),
        }
    }

    fn on_power(&mut self, action: PowerAction) {
        // Nobody can press a button that is not on the screen.
        if self.rules.power.contains(&action) && self.front == self.vt {
            self.log(format!("somebody at the login screen asks for this: {action:?}"));
            self.act(Action::Power(action));
        } else {
            self.log(format!("the login screen may not do this: {action:?}"));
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
            Stage::Greeter
            | Stage::Unknown
            | Stage::Beside
            | Stage::Running { .. }
            | Stage::Orphan { .. }
            | Stage::Ended { .. }
            | Stage::Closing { .. } => None,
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
            self.postpone(attempt);
        }
    }

    /// It begins as soon as the delay has passed, see [`Self::on_time`]. From
    /// now on the login screen is about this one, and not about a session
    /// whose worker is still busy with the log.
    fn postpone(&mut self, attempt: Attempt) {
        self.failure = None;
        self.postponed = Some(attempt);
    }

    fn plan_autologin(&mut self) {
        let Some(Autologin { user, session, .. }) = self.rules.autologin.clone() else { return };
        let last = || self.remembered.last_session.get(&user).filter(|_| self.rules.remember);
        let session = session.or_else(|| self.rules.default_session.clone()).or_else(|| last().cloned());
        let session = session.map_or(Wanted::Any, Wanted::This);
        let (environment, allow_root) = (self.rules.environment, self.rules.allow_root);
        self.postpone(Attempt { number: None, login: Login { user, session, environment, allow_root } });
    }

    fn begin(&mut self, attempt: Attempt) {
        self.plan_methods(&attempt);
        let Attempt { number, login } = attempt;
        let worker = self.new_worker(Stage::Authenticating, number.is_none());
        if number.is_none() {
            self.log(format!("logging {} in without a password", login.user));
            let splash = self.splash == Splash::Held;
            self.tell_greeter(ToGreeter::Autologin { user: login.user.clone(), splash });
        }
        self.act(Action::StartLogin { worker, attempt: number, login });
    }

    /// Ends the attempt, if PAM has not accepted it yet. Killing the worker
    /// is the only way that leaves no trace in `pam_faillock`.
    fn abandon_attempt(&mut self) {
        self.postponed = None;
        self.end_methods();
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
        self.workers.insert(self.last_id, Worker { stage, autologin, login: None, name: None });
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
            (FromWorker::Here(here), Stage::Unknown) => self.on_here(id, here),
            // Said to the daemon before this one, and still true.
            (_, Stage::Unknown) => {}
            // The other process that it speaks of is not the seat's business.
            (FromWorker::Started, _) => {}
            (message, Stage::Beside) => self.on_method(id, message),
            (FromWorker::Denied { retry_after_ms }, Stage::Authenticating) => {
                self.log(format!("login refused, the next attempt waits {retry_after_ms} ms"));
                self.not_before = self.not_before.max(self.now + Duration::from_millis(retry_after_ms.into()));
                self.set_stage(id, Stage::Closing { vt: None });
                // The login screen begins another attempt.
                self.end_methods();
            }
            (FromWorker::Accepted { user, uid, session, running }, Stage::Authenticating) => {
                self.on_accepted(id, Who { user, uid, session }, running);
            }
            // It is shown as soon as the login screen agrees, see `on_time`.
            (FromWorker::SessionOpen { id: name }, Stage::Opening { vt, farewell, farewell_by, .. }) => {
                self.set_stage(id, Stage::Opening { vt, open: true, farewell, farewell_by });
                if let Some(worker) = self.workers.get_mut(&id) {
                    worker.name = name;
                }
            }
            (FromWorker::Ended { how }, Stage::Greeter) => self.log(format!("the login screen has ended: {how}")),
            (FromWorker::Failed { reason }, Stage::Greeter) => {
                self.log(format!("the login screen did not start: {reason}"));
            }
            (FromWorker::Failed { reason }, Stage::Authenticating | Stage::Opening { .. }) => {
                self.end_methods();
                self.tell_failure(reason, Vec::new());
                let vt = if let Stage::Opening { vt, .. } = stage { Some(vt) } else { None };
                self.set_stage(id, Stage::Closing { vt });
            }
            (FromWorker::Ended { how }, Stage::Settling { vt, since, .. }) => {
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

    /// A worker of the daemon before this one says what it is.
    fn on_here(&mut self, id: WorkerId, here: Here) {
        let Here { version, user, uid, session, id: name, vt, state, .. } = here;
        self.log(format!("there is a session of {user} on VT {vt}, {state:?}, with a worker of version {version}"));
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.login = Some(Who { user, uid, session });
            worker.name = name;
        }
        match state {
            SessionState::Running => self.set_stage(id, Stage::Running { vt }),
            SessionState::Ended => self.on_session_ended(id, vt),
            // Who wanted it is at the login screen again by now.
            SessionState::Waiting => {
                self.act(Action::TellWorker(id, ToWorker::Release { explain: false }));
                self.set_stage(id, Stage::Closing { vt: Some(vt) });
                self.want_greeter_if_last();
            }
        }
    }

    fn on_accepted(&mut self, id: WorkerId, who: Who, running: Option<Running>) {
        self.end_methods();
        // logind may not have heard yet that a session is over, and takes one
        // for over when it only has no worker any more.
        let running = running
            .filter(|running| !self.is_left_behind(running.vt))
            .or_else(|| {
                let (_, worker, _, vt) = self.desktops_of(who.uid).find(|(_, _, other, _)| other.uid == who.uid)?;
                Some(Running { id: worker.name.clone()?, vt })
            })
            .filter(|_| self.rules.reuse);
        if let Some(Running { id: name, vt }) = running {
            let user = who.user;
            self.log(format!("{user} returns to session {name} on VT {vt}"));
            self.act(Action::TellWorker(id, ToWorker::Release { explain: false }));
            self.set_stage(id, Stage::Closing { vt: None });
            // Whoever locked it meant it, so that takes a password.
            if !self.workers.get(&id).is_some_and(|worker| worker.autologin) {
                self.act(Action::Unlock(name));
            }
            return self.switch_to(vt, Purpose::Return(user));
        }
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.stage = Stage::Accepted;
            worker.login = Some(who);
        }
        self.act(Action::FindVt(id));
    }

    fn on_vt_found(&mut self, id: WorkerId, vt: Result<u32, String>) {
        let Some(Worker { stage: Stage::Accepted, login: Some(who), .. }) = self.workers.get(&id) else { return };
        let Who { user, session, .. } = who.clone();
        let vt = match vt {
            Ok(vt) => vt,
            Err(e) => {
                self.log(format!("finding a VT for {user}: {e}"));
                self.act(Action::TellWorker(id, ToWorker::Release { explain: false }));
                self.set_stage(id, Stage::Closing { vt: None });
                return self.tell_failure(format!("There is no room for another session: {e}"), Vec::new());
            }
        };
        let session = session.as_ref().map_or_else(|| "a session".to_owned(), ToString::to_string);
        self.log(format!("{user} is logging in to {session} on VT {vt}"));
        let starting = ToGreeter::Starting { session, vt };
        let mut limit = FAREWELL_LIMIT;
        if let Some(greeter) = self.greeter.as_mut().filter(|greeter| greeter.listens()) {
            greeter.leaving = true;
            if !greeter.ready {
                limit = FIRST_FRAME_LIMIT;
            }
        }
        self.tell_greeter(starting);
        self.act(Action::TellWorker(id, ToWorker::OpenSession { vt }));
        self.set_stage(id, Stage::Opening { vt, open: false, farewell: false, farewell_by: self.now + limit });
    }

    fn on_gone(&mut self, id: WorkerId, how: &str) {
        let Some(mut worker) = self.workers.remove(&id) else { return };
        match worker.stage {
            Stage::Greeter => {
                if let Some(greeter) = self.greeter.take_if(|greeter| greeter.id == id) {
                    self.on_greeter_gone(&greeter);
                }
            }
            Stage::Authenticating => {
                self.log(format!("a worker ended in the middle of a login: {how}"));
                self.end_methods();
                self.not_before = self.now + CRASH_DELAY;
                self.tell_failure(format!("The login process ended unexpectedly: {how}"), Vec::new());
            }
            Stage::Beside => self.on_method_gone(id, how),
            Stage::Accepted => self.tell_failure(format!("The session was not started: {how}"), Vec::new()),
            Stage::Opening { vt, .. } | Stage::Switching { vt } => {
                self.log(format!("a worker ended while it opened a session: {how}"));
                self.tell_failure(format!("The session was not started: {how}"), Vec::new());
                self.return_from(vt);
            }
            Stage::Settling { vt, .. } | Stage::Running { vt } => {
                self.log(format!("the worker of the session on VT {vt} has ended: {how}; the session goes on"));
                let is_settled = worker.stage == Stage::Running { vt };
                worker.stage = Stage::Orphan { vt };
                self.workers.insert(id, worker);
                self.act(Action::KeepDesktop(id, vt));
                // Nobody is left to ask how the session does.
                if !is_settled {
                    self.dismiss_greeter();
                }
            }
            Stage::Ended { vt } | Stage::Closing { vt: Some(vt) } => self.return_from(vt),
            Stage::Unknown => {
                self.log(format!("a worker of the daemon before this one has ended: {how}"));
                self.want_greeter_if_last();
            }
            Stage::Closing { vt: None } | Stage::Orphan { .. } => {}
        }
        // If it has not sent a log, there is none.
        self.report_failure(id, Vec::new());
    }

    /// Nobody else would have noticed.
    fn on_desktop_gone(&mut self, id: WorkerId) {
        let Some(Stage::Orphan { vt }) = self.stage(id) else { return };
        self.log(format!("the session on VT {vt} has ended, without its worker"));
        self.workers.remove(&id);
        let in_front = self.front == vt;
        self.return_from(vt);
        self.want_greeter_if_last();
        self.log_in_again(in_front);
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
        }
    }

    /// The login screen has seen the session's first frame.
    fn on_covered(&mut self) {
        let Some(id) = self.attempt() else { return };
        if let Some(Stage::Settling { vt, since, covered: None }) = self.stage(id) {
            let took = self.now.duration_since(since).as_millis();
            self.log(format!("the session on VT {vt} has drawn its first frame after {took} ms"));
            self.set_stage(id, Stage::Settling { vt, since, covered: Some(self.now) });
            self.end_splash();
        }
    }

    /// A session has not drawn anything yet, as far as anybody has said.
    fn wait_for_picture(&mut self, id: WorkerId, vt: u32, since: Instant) {
        let watcher = self.greeter.as_ref().filter(|greeter| greeter.kind.is_ours_to_see());
        let Some(heard) = watcher.filter(|_| self.is_saying_goodbye()).map(|greeter| greeter.heard) else {
            // Nobody can tell, so all that counts is that it runs.
            return self.set_stage(id, Stage::Settling { vt, since, covered: Some(self.now) });
        };
        // One that hangs has seen nothing either. Only one that is awake may
        // take somebody away from a session.
        if self.picture_due().is_none_or(|due| heard < due) {
            return;
        }
        let waited = self.now.duration_since(since).as_secs();
        self.log(format!("the session on VT {vt} has drawn nothing for {waited} s, going back; it goes on"));
        self.set_stage(id, Stage::Running { vt });
        let way_back = if self.rules.reuse { " Log in again to return to it." } else { "" };
        let reason = format!("The session has shown nothing for {waited} s. It is still running.{way_back}");
        self.tell_failure(reason, Vec::new());
        if self.front == vt {
            self.switch_to(self.vt, Purpose::LoginScreen);
        }
    }

    /// Brings a session's VT to the front. The session starts when it is there.
    fn show_session(&mut self, id: WorkerId) {
        if let Some(Stage::Opening { vt, .. }) = self.stage(id) {
            self.set_stage(id, Stage::Switching { vt });
            // Before anything changes on the screen: if this daemon ends, the
            // next one has to know that nobody is at home there.
            self.act(Action::Keep(id));
            self.switch_to(vt, Purpose::Start(id));
        }
    }

    fn on_session_ended(&mut self, id: WorkerId, vt: u32) {
        self.set_stage(id, Stage::Ended { vt });
        self.return_from(vt);
        self.want_greeter_if_last();
        // Nobody is looking, so nothing has to change in front of them.
        self.release_background_vts();
    }

    /// After a logout, not after every end of a session: if somebody else is
    /// still logged in or logging in, the seat is theirs.
    fn log_in_again(&mut self, in_front: bool) {
        let again = self.rules.autologin.as_ref().is_some_and(|autologin| autologin.again);
        if again
            && in_front
            && !self.is_in_use()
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
        // It can get ready while the kernel switches.
        if target == self.vt {
            self.want_greeter();
        }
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
                self.act(Action::TellWorker(id, ToWorker::Release { explain: false }));
                self.set_stage(id, Stage::Closing { vt: Some(target) });
                self.tell_failure("The screen did not change to the new session.".to_owned(), Vec::new());
            }
            Purpose::Return(_) => {
                self.tell_failure("The screen did not change to the running session.".to_owned(), Vec::new());
            }
            // Whoever wanted that can see that it did not happen.
            Purpose::Visit => {}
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
            if vt == self.vt {
                self.want_greeter();
            }
        }
        if let Some(switch) = self.switch.take_if(|switch| switch.target == vt) {
            let took = self.now.duration_since(switch.began).as_millis();
            self.log(format!("VT {vt} came to the front in {took} ms"));
            match switch.purpose {
                Purpose::LoginScreen | Purpose::Visit => {}
                Purpose::Start(id) => {
                    self.act(Action::TellWorker(id, ToWorker::Go));
                    self.set_stage(id, Stage::Settling { vt, since: self.now, covered: None });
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
            let explain = self.failure.as_ref().is_some_and(|(failed, _)| *failed == id);
            self.act(Action::TellWorker(id, ToWorker::Release { explain }));
            self.set_stage(id, Stage::Closing { vt: Some(vt) });
        }
    }

    // The control socket

    fn on_request(&mut self, client: ClientId, uid: u32, request: Request) {
        let result = match request {
            Request::Status => return self.report(client, uid),
            Request::Switch(None) => self.show_login_screen(uid),
            Request::Switch(Some(name)) => self.visit(uid, &name),
            Request::Reload | Request::RestartGreeter if uid != 0 => Err("only root may do that".to_owned()),
            Request::Reload => {
                self.act(Action::ReadRules);
                Ok(())
            }
            Request::RestartGreeter => self.restart_greeter(),
            // The daemon has put the user there if it believes who asks.
            Request::LoginScreenFor { .. } => Err("only mrrp-dbus may ask for somebody else".to_owned()),
        };
        self.act(Action::Answer(client, result.map_or_else(Answer::Refused, |()| Answer::Done)));
    }

    /// The desktops that are there, with their VT, for the owner's eyes and
    /// root's.
    fn desktops_of(&self, uid: u32) -> impl Iterator<Item = (WorkerId, &Worker, &Who, u32)> {
        self.workers.iter().filter_map(move |(&id, worker)| {
            let who = worker.login.as_ref().filter(|who| uid == 0 || who.uid == uid)?;
            Some((id, worker, who, worker.stage.desktop()?))
        })
    }

    fn report(&mut self, client: ClientId, uid: u32) {
        let mut sessions = Vec::new();
        let mut workers = Vec::new();
        if let Some(greeter) = &self.greeter {
            workers.extend([(Role::GreetersWorker, greeter.id), (Role::Greeter, greeter.id)]);
        }
        for (id, worker, who, vt) in self.desktops_of(uid).take(control::MOST_SESSIONS) {
            let Who { user, session, .. } = who.clone();
            sessions.push(control::Session { id: worker.name.clone(), user, desktop: session, vt });
            if !matches!(worker.stage, Stage::Orphan { .. }) {
                workers.push((Role::Worker { vt }, id));
            }
        }
        sessions.sort_by_key(|session| session.vt);
        let status = Status { front: self.front, login_vt: self.vt, sessions, processes: Vec::new() };
        self.act(Action::Report { client, status, workers });
    }

    /// Whether the screen is about to change anyway. Two who want different
    /// things would leave it to chance who gets them.
    fn expect_no_change(&self) -> Result<(), String> {
        let is_starting = self.attempt().is_some_and(|id| self.stage(id) != Some(Stage::Authenticating));
        match () {
            () if self.stopping.is_some() => Err("Mrrp is stopping".to_owned()),
            () if is_starting => Err("a session is only just starting, try again in a moment".to_owned()),
            () if self.switch.is_some() => Err("the screen is changing already, try again in a moment".to_owned()),
            () => Ok(()),
        }
    }

    /// For somebody who leaves their session to another person. Nobody else
    /// may take the screen away from them.
    fn show_login_screen(&mut self, uid: u32) -> Result<(), String> {
        let is_theirs = uid == 0 || self.desktops_of(uid).any(|(.., vt)| vt == self.front);
        if !is_theirs {
            return Err("only root and whoever's session is in front may do that".to_owned());
        }
        self.expect_no_change()?;
        if self.front != self.vt {
            self.log(format!("user {uid} wants the login screen"));
            self.switch_to(self.vt, Purpose::LoginScreen);
        }
        Ok(())
    }

    fn visit(&mut self, uid: u32, name: &str) -> Result<(), String> {
        let found = self.desktops_of(uid).find(|(_, worker, ..)| worker.name.as_deref() == Some(name));
        // Not a word about whether somebody else has one of that name.
        let Some(vt) = found.map(|(.., vt)| vt) else {
            return Err(format!("there is no session {name:?} here, or it is not yours"));
        };
        self.expect_no_change()?;
        if self.front != vt {
            self.log(format!("user {uid} wants session {name} on VT {vt}"));
            self.switch_to(vt, Purpose::Visit);
        }
        Ok(())
    }

    /// With everything as the configuration says, also if that has failed
    /// before.
    fn restart_greeter(&mut self) -> Result<(), String> {
        self.expect_no_change()?;
        self.abandon_attempt();
        self.use_preferred_greeter();
        self.dismiss_greeter();
        Ok(())
    }

    fn act(&mut self, action: Action) {
        self.actions.push(action);
    }

    fn log(&mut self, line: impl Into<String>) {
        self.act(Action::Log(line.into()));
    }
}
