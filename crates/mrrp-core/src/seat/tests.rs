//! A [`Seat`] in a world made of memory: a kernel that switches VTs and
//! sometimes forgets to, workers that crash, people who type at the wrong
//! moment. The world checks every action against what must always hold, and
//! when it is left alone for a while, somebody must be able to log in or work.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;

const LOGIN_VT: u32 = 1;

use GreeterKind::{DefaultTheme, Foreign, Graphical, Text};

/// A session that Mrrp has not started.
const FOREIGN_VT: u32 = 2;
const FOREIGN_USER: &str = "carol";

/// How long a session may show nothing. Not what is the default, so that the
/// tests cannot rely on how that compares to other limits.
const START_TIMEOUT: Duration = Duration::from_secs(7);

/// How long the login screen stays when nobody needs it.
const IDLE_EXIT: Duration = Duration::from_secs(20);

/// How long the login screen leaves the boot splash alone for an autologin.
const QUIET_LIMIT: Duration = Duration::from_secs(5);

/// A text login. Nobody has any business there but the person who went there.
const TEXT_VT: u32 = 12;

fn id(id: &str) -> SessionId {
    SessionId::try_from(id.to_owned()).unwrap()
}

fn rules() -> Rules {
    Rules {
        allow_root: false,
        remember: true,
        reuse: true,
        idle_exit: IDLE_EXIT,
        start_timeout: Some(START_TIMEOUT),
        environment: Environment::LoginShell,
        default_session: None,
        autologin: None,
        power: vec![PowerAction::Suspend],
        foreign: false,
        methods: Vec::new(),
    }
}

fn with_fingerprint(rules: Rules) -> Rules {
    Rules { methods: vec![Method::try_from("fingerprint".to_owned()).unwrap()], ..rules }
}

fn autologin(again: bool) -> Rules {
    let autologin = Autologin { user: "alice".to_owned(), session: Some(id("mango")), again };
    Rules { autologin: Some(autologin), ..rules() }
}

/// What a worker is doing.
#[derive(Debug, Clone, PartialEq)]
enum Doing {
    Greeter,
    /// PAM asks for a password, or for nothing.
    Asking(Login),
    /// Waits for a VT, or to hear that none is needed.
    Accepted,
    Opening(u32),
    /// Waits until its VT is in front.
    Open(u32),
    Desktop {
        vt: u32,
        since: Instant,
        /// When there was something to see.
        drawn: Option<Instant>,
    },
    /// The desktop has ended. The VT must not be seen until it is released.
    Ended(u32),
    Exiting,
}

/// What the login screen shows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Showing {
    Name,
    /// It has asked for this attempt, or an autologin is under way.
    Waiting(u32),
    Password(WorkerId),
    Goodbye,
}

/// The login screen, as the person in front of it and the kernel see it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Screen {
    /// The worker that runs it.
    id: WorkerId,
    kind: GreeterKind,
    showing: Showing,
    /// It has drawn something. It can only do that in front.
    drawn: bool,
    /// It hears nothing, says nothing and does nothing.
    frozen: bool,
    /// It lets the boot splash have the screen until then.
    quiet_until: Option<Instant>,
    /// It looks for the first picture on this VT.
    watches: Option<u32>,
}

/// The boot splash.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Plymouth {
    /// It draws, and it has the login screen's VT.
    Runs,
    /// Its picture is on the screen, and it does nothing.
    Holds,
    Gone,
}

struct World {
    seat: Seat,
    now: Instant,
    front: u32,
    /// What the kernel has been asked for.
    wanted: Option<u32>,
    workers: BTreeMap<WorkerId, (Doing, String)>,
    /// Those that wait for a finger, beside one that waits for a password.
    methods: BTreeSet<WorkerId>,
    /// Those that the next daemon will find.
    kept: BTreeMap<WorkerId, Kept>,
    /// Desktops whose worker has crashed, with their VT and user. They go on
    /// without it.
    orphans: Vec<(WorkerId, u32, String)>,
    greeter: Option<Screen>,
    plymouth: Plymouth,
    /// What it has not answered yet, and since when.
    plymouth_owes: Option<(Event, Instant)>,
    /// The daemon owns the login screen's VT.
    vt_is_held: bool,
    /// How often the login screen has been given the splash's pictures.
    splash_given: u32,
    attempts: u32,
    reuse: bool,
    /// PAM's delay, as a person would time it.
    no_attempt_before: Instant,
    /// Since when the login screen is being asked for in vain.
    waiting_for_login_vt: Option<Instant>,
    /// Since when the screen shows something else than the login screen's VT.
    hidden_since: Option<Instant>,
    /// Reasons for a login screen to leave that the world cannot see.
    may_leave: bool,
    saved: Option<State>,
    /// What the login screen was told last.
    logged_in: Vec<String>,
    /// What somebody at the control socket was told last.
    answer: Option<Answer>,
    over: Option<Action>,
}

impl World {
    fn new(rules: Rules, at_boot: bool) -> Self {
        Self::with(Graphical, rules, at_boot, Plymouth::Gone)
    }

    fn with(greeter: GreeterKind, rules: Rules, at_boot: bool, plymouth: Plymouth) -> Self {
        let now = Instant::now();
        let reuse = rules.reuse;
        let start = Start { vt: LOGIN_VT, front: LOGIN_VT, text: greeter == Text, at_boot, splash: true };
        let rules = Rules { foreign: greeter == Foreign, ..rules };
        let mut world = Self {
            seat: Seat::new(start, rules, State::default(), now),
            now,
            plymouth,
            plymouth_owes: None,
            vt_is_held: false,
            splash_given: 0,
            front: LOGIN_VT,
            wanted: None,
            workers: BTreeMap::new(),
            methods: BTreeSet::new(),
            kept: BTreeMap::new(),
            orphans: Vec::new(),
            greeter: None,
            attempts: 0,
            reuse,
            no_attempt_before: now,
            waiting_for_login_vt: None,
            hidden_since: None,
            may_leave: false,
            saved: None,
            logged_in: Vec::new(),
            answer: None,
            over: None,
        };
        world.tell(Event::Time);
        if plymouth == Plymouth::Gone {
            world.plymouth_answers();
        }
        world
    }

    fn tell(&mut self, event: Event) {
        if self.over.is_some() {
            return;
        }
        let mut answers = Vec::new();
        for action in self.seat.on(event, self.now) {
            self.perform(action, &mut answers);
        }
        for answer in answers {
            self.tell(answer);
        }
    }

    /// Does what the seat wants, if it may want that.
    fn perform(&mut self, action: Action, answers: &mut Vec<Event>) {
        match action {
            Action::HoldSplash => {
                // Also if the daemon before this one has done it already.
                let held = self.plymouth != Plymouth::Gone;
                self.plymouth_owes = Some((Event::SplashHeld(held), self.now));
            }
            Action::EndSplash { is_covered } => {
                let has_picture = self.greeter.is_some_and(|screen| screen.drawn) || self.somebody_has_drawn();
                assert!(!is_covered || has_picture || self.may_leave, "the splash ends too early");
                self.plymouth = Plymouth::Gone;
                self.plymouth_owes = Some((Event::SplashEnded, self.now));
            }
            Action::GiveSplash => {
                assert_eq!(self.plymouth, Plymouth::Holds, "pictures of a splash that does not hold them");
                assert!(self.greeter.is_some_and(|screen| !screen.drawn), "pictures for nobody, or too late");
                self.splash_given += 1;
            }
            Action::KillSplash => {
                assert!(self.has_splash_taken_too_long(), "the splash has done nothing wrong");
                self.plymouth = Plymouth::Gone;
                self.plymouth_owes = Some((Event::SplashEnded, self.now));
            }
            Action::HoldVt => {
                assert!(self.greeter.is_none(), "the login screen loses its VT");
                assert!(self.plymouth != Plymouth::Runs, "the splash loses its VT");
                self.vt_is_held = true;
            }
            Action::StartGreeter(id, kind) => {
                assert!(self.greeter.is_none(), "two login screens");
                assert!(std::mem::take(&mut self.vt_is_held), "VT {LOGIN_VT} was nobody's");
                let is_hidden = !kind.is_ours_to_see() && self.plymouth != Plymouth::Gone;
                assert!(!is_hidden, "the splash hides the text greeter");
                let showing = Showing::Name;
                let screen =
                    Screen { id, kind, showing, drawn: false, frozen: false, quiet_until: None, watches: None };
                self.greeter = Some(screen);
                self.workers.insert(id, (Doing::Greeter, String::new()));
            }
            Action::StartLogin { worker, attempt, login } => {
                let busy = |doing: &Doing| {
                    matches!(doing, Doing::Asking(_) | Doing::Accepted | Doing::Opening(_) | Doing::Open(_))
                };
                assert!(!self.workers.values().any(|(doing, _)| busy(doing)), "two logins at a time");
                assert!(self.now >= self.no_attempt_before, "an attempt before PAM's delay is over");
                if let (Some(attempt), Some(screen)) = (attempt, &mut self.greeter)
                    && screen.showing == Showing::Waiting(attempt)
                {
                    screen.showing = Showing::Password(worker);
                }
                let user = login.user.clone();
                self.workers.insert(worker, (Doing::Asking(login), user));
            }
            Action::StartMethod { worker, attempt: _, method, login } => {
                assert_eq!(method.service(), "mrrp-fingerprint");
                assert!(self.methods.iter().all(|id| self.workers[id].0 == Doing::Exiting), "two wait for a finger");
                assert!(self.asks_for_password(), "there is no attempt to be beside of");
                assert!(self.greeter.is_some_and(|screen| screen.kind.is_ours_to_see()), "nobody says what to do");
                let user = login.user.clone();
                self.workers.insert(worker, (Doing::Asking(login), user));
                self.methods.insert(worker);
            }
            Action::TellGreeter(message) => answers.extend(self.greeter_hears(message)),
            Action::TellWorker(id, message) => answers.extend(self.worker_hears(id, &message)),
            Action::Keep(id) => {
                let is_greeter = self.workers.get(&id).expect("it is there").0 == Doing::Greeter;
                self.kept.insert(id, if is_greeter { Kept::Greeter } else { Kept::Session });
            }
            Action::KeepDesktop(id, vt) => {
                assert!(self.orphans.iter().any(|orphan| (orphan.0, orphan.1) == (id, vt)), "nobody is on VT {vt}");
            }
            Action::Kill(id) => {
                let doing = self.workers.get_mut(&id).map(|(doing, _)| doing).expect("it is there");
                assert!(matches!(doing, Doing::Asking(_)), "killed while {doing:?}");
                *doing = Doing::Exiting;
            }
            Action::FindVt(id) => {
                let used = |vt| self.workers.values().any(|(doing, _)| vt_of(doing) == Some(vt));
                let free = (FOREIGN_VT + 1..TEXT_VT).find(|&vt| !used(vt) && !self.is_orphan(vt));
                answers.push(Event::Vt(id, free.ok_or_else(|| "all are in use".to_owned())));
            }
            Action::Activate(vt) => {
                let has_owner = |(doing, _): &(Doing, String)| matches!(doing, Doing::Open(at) | Doing::Desktop { vt: at, .. } if *at == vt);
                let living =
                    [LOGIN_VT, FOREIGN_VT].contains(&vt) || self.is_orphan(vt) || self.workers.values().any(has_owner);
                assert!(living, "nobody is on VT {vt}: {:?}", self.workers);
                if vt == LOGIN_VT {
                    self.waiting_for_login_vt.get_or_insert(self.now);
                }
                if vt == self.front {
                    answers.push(Event::Front(vt));
                } else {
                    self.wanted = Some(vt);
                }
            }
            Action::Unlock(session) => assert!(session.starts_with('s')),
            Action::Power(action) => {
                assert!(action == PowerAction::Suspend && self.front == LOGIN_VT, "nobody may do that");
            }
            Action::Save(state) => self.saved = Some(state),
            Action::ReadRules => answers.push(Event::Rules(self.seat.rules.clone())),
            Action::Answer(_, answer) => self.answer = Some(answer),
            Action::Report { status, workers, .. } => {
                assert!(workers.iter().all(|(_, id)| self.workers.contains_key(id)), "{workers:?}");
                self.answer = Some(Answer::Status(status));
            }
            Action::DescribeVt(_) | Action::Log(_) => {}
            Action::Exit | Action::GiveUp(_) => self.over = Some(action),
        }
    }

    /// Whether somebody could type a password.
    fn asks_for_password(&self) -> bool {
        let asks = |(id, (doing, _)): (&WorkerId, &(Doing, String))| {
            matches!(doing, Doing::Asking(_)) && !self.methods.contains(id)
        };
        self.workers.iter().any(asks)
    }

    fn greeter_hears(&mut self, message: ToGreeter) -> Option<Event> {
        if message == ToGreeter::Exit {
            let blind = self.greeter.is_some_and(|screen| !screen.kind.is_ours_to_see() || screen.watches.is_none());
            let settled = |doing: &Doing| match *doing {
                Doing::Desktop { vt, since, drawn } => {
                    let seen = if blind { Some(since) } else { drawn };
                    // Or somebody returns to one that has drawn nothing yet.
                    seen.is_some_and(|seen| self.now >= seen + SETTLING)
                        || vt == self.front && self.now >= since + START_TIMEOUT
                }
                _ => false,
            };
            let settled = self.workers.values().any(|(doing, _)| settled(doing));
            let returned = self.front == FOREIGN_VT || self.is_orphan(self.front);
            let idle = self.hidden_since.is_some_and(|since| self.now >= since + IDLE_EXIT) && self.is_in_use();
            let may = settled || returned || idle || self.may_leave;
            assert!(may, "the login screen must leave too early: {:?}", self.workers);
        }
        let awaits_picture =
            self.workers.values().any(|(doing, _)| matches!(doing, Doing::Desktop { drawn: None, .. }));
        let has_session = |user: &String| {
            self.desktops().iter().any(|(_, other)| other == user)
                || self.orphans.iter().any(|(.., other)| other == user)
        };
        if let ToGreeter::LoggedIn(users) = &message {
            assert!(users.iter().all(has_session), "{users:?} are not logged in");
        }
        let screen = self.greeter.as_mut().expect("somebody to talk to");
        if screen.frozen {
            return None;
        }
        match message {
            ToGreeter::Hello { .. } => {}
            ToGreeter::LoggedIn(users) => {
                assert!(screen.kind.is_ours_to_see());
                self.logged_in = users;
            }
            ToGreeter::Notice(_) => assert_ne!(screen.kind, Graphical, "what is wrong with it?"),
            ToGreeter::Conversation { .. } | ToGreeter::Beside { .. } | ToGreeter::Splash { .. } => {
                unreachable!("the seat does not see sockets or files")
            }
            ToGreeter::Starting { vt, .. } => {
                screen.showing = Showing::Goodbye;
                screen.watches = Some(vt);
            }
            ToGreeter::Failed { .. } => {
                screen.showing = Showing::Name;
                screen.watches = None;
            }
            ToGreeter::Autologin { splash, .. } => {
                screen.showing = Showing::Waiting(0);
                assert_eq!(splash, self.plymouth == Plymouth::Holds);
                screen.quiet_until = splash.then_some(self.now + QUIET_LIMIT);
            }
            ToGreeter::Exit => self.workers.get_mut(&screen.id).expect("it runs").0 = Doing::Exiting,
            ToGreeter::Ping => {
                assert!(self.front == LOGIN_VT || awaits_picture, "woken where nobody sees it");
                return Some(Event::Greeter(screen.id, FromGreeter::Alive));
            }
        }
        None
    }

    fn worker_hears(&mut self, id: WorkerId, message: &ToWorker) -> Option<Event> {
        // It may have crashed a moment ago.
        let (doing, user) = self.workers.get(&id).cloned()?;
        let next = match (message, &doing) {
            (ToWorker::WhoAreYou, _) => {
                let (vt, state) = match doing {
                    Doing::Open(vt) => (vt, SessionState::Waiting),
                    Doing::Desktop { vt, .. } => (vt, SessionState::Running),
                    Doing::Ended(vt) => (vt, SessionState::Ended),
                    _ => return None,
                };
                let (uid, session) = (uid_of(&user), Some(id_of_mango()));
                let name = Some(format!("s{vt}"));
                let here = Here { version: VERSION, process: id, user, uid, session, id: name, vt, state };
                return Some(Event::Worker(id, FromWorker::Here(here)));
            }
            (ToWorker::OpenSession { vt }, Doing::Accepted) => {
                let same_user =
                    |(doing, other): &(Doing, String)| matches!(doing, Doing::Desktop { .. }) && *other == user;
                assert!(!self.reuse || !self.workers.values().any(same_user), "{user} has two sessions");
                Doing::Opening(*vt)
            }
            (ToWorker::Go, Doing::Open(vt)) => {
                assert_eq!(self.front, *vt, "the session starts where nobody sees it");
                Doing::Desktop { vt: *vt, since: self.now, drawn: None }
            }
            (ToWorker::Release { explain: false }, Doing::Accepted | Doing::Open(_)) => Doing::Exiting,
            (ToWorker::Release { .. }, Doing::Ended(vt)) => {
                let stuck = self.waiting_for_login_vt.is_some_and(|since| self.now >= since + SWITCH_LIMIT);
                assert!(self.front != *vt || stuck, "the console of VT {vt} is seen");
                Doing::Exiting
            }
            (ToWorker::KillGreeter, Doing::Greeter) => {
                let screen = self.greeter.expect("there is one to kill");
                assert!(screen.frozen || !screen.drawn, "killed although it works");
                Doing::Exiting
            }
            (_, Doing::Exiting) => Doing::Exiting,
            _ => panic!("told {message:?} while {doing:?}"),
        };
        self.workers.get_mut(&id).expect("it is there").0 = next;
        None
    }

    fn come_to_front(&mut self, vt: u32) {
        if self.front != vt {
            self.front = vt;
            if vt == LOGIN_VT {
                self.waiting_for_login_vt = None;
                self.hidden_since = None;
            } else {
                self.hidden_since.get_or_insert(self.now);
            }
            self.tell(Event::Front(vt));
        }
    }

    fn pass(&mut self, time: Duration) {
        let end = self.now + time;
        while let Some(deadline) = self.seat.deadline().filter(|deadline| *deadline <= end)
            && self.over.is_none()
        {
            self.now = self.now.max(deadline);
            self.tell(Event::Time);
        }
        self.now = end;
    }

    /// The process of a worker is gone.
    fn end(&mut self, id: WorkerId) {
        let Some((doing, user)) = self.workers.remove(&id) else { return };
        self.kept.remove(&id);
        self.methods.remove(&id);
        if matches!(doing, Doing::Asking(_)) {
            self.no_attempt_before = self.now + CRASH_DELAY;
        }
        if let Doing::Desktop { vt, .. } = doing {
            self.orphans.push((id, vt, user));
            self.may_leave = true;
        }
        if self.greeter.is_some_and(|screen| screen.id == id) {
            self.greeter = None;
        }
        self.tell(Event::Gone(id, "signal 11".to_owned()));
        self.may_leave = false;
    }

    /// A desktop without a worker ends.
    fn end_orphan(&mut self) {
        if let Some((id, ..)) = self.orphans.pop() {
            self.tell(Event::DesktopGone(id));
        }
    }

    /// The daemon is killed, and the next one takes over.
    fn restart(&mut self) {
        let rules = self.seat.rules.clone();
        let remembered = self.saved.clone().unwrap_or_default();
        let start = Start { vt: LOGIN_VT, front: self.front, text: false, at_boot: false, splash: true };
        self.seat = Seat::new(start, rules, remembered, self.now);
        self.vt_is_held = false;
        self.plymouth_owes = None;
        self.waiting_for_login_vt = None;
        self.no_attempt_before = self.now;

        self.methods.clear();
        let kept = std::mem::take(&mut self.kept);
        for (old, (doing, user)) in std::mem::take(&mut self.workers) {
            // The others notice, and give up at once.
            let Some(&kept) = kept.get(&old) else {
                assert!(!matches!(doing, Doing::Desktop { .. } | Doing::Ended(_)), "the session of {user} is lost");
                continue;
            };
            let id = self.seat.take_back(kept);
            let mut doing = doing;
            // Nobody can say any more whether it has drawn something, so the
            // next daemon takes it for one that works.
            if let Doing::Desktop { since, .. } = &mut doing {
                *since = self.now.checked_sub(START_TIMEOUT).unwrap();
            }
            if let Some(screen) = self.greeter.as_mut().filter(|screen| screen.id == old) {
                screen.id = id;
                // So does the login screen, if it can.
                if !screen.frozen {
                    doing = Doing::Exiting;
                }
            }
            self.workers.insert(id, (doing, user));
            self.kept.insert(id, kept);
        }
        for (id, vt, _) in &mut self.orphans {
            *id = self.seat.take_back(Kept::Desktop { vt: *vt });
        }
        // With a session there, it ends the splash without looking.
        self.may_leave = true;
        self.tell(Event::Time);
        self.may_leave = false;
    }

    /// Somebody wants something, on the control socket.
    fn ask(&mut self, uid: u32, request: Request) -> Option<Answer> {
        self.may_leave = match request {
            Request::RestartGreeter => true,
            Request::Reload => self.front != LOGIN_VT,
            Request::Status | Request::Switch(_) | Request::LoginScreenFor { .. } => false,
        };
        self.tell(Event::Request(1, uid, request));
        self.may_leave = false;
        assert!(self.over.is_some() || self.answer.is_some(), "somebody is left waiting");
        self.answer.take()
    }

    /// The boot splash does what it was told.
    fn plymouth_answers(&mut self) {
        let Some((answer, _)) = self.plymouth_owes.take() else { return };
        if answer == Event::SplashHeld(true) && self.plymouth == Plymouth::Runs {
            self.plymouth = Plymouth::Holds;
        }
        self.tell(answer);
    }

    fn has_splash_taken_too_long(&self) -> bool {
        self.plymouth_owes.as_ref().is_some_and(|(_, since)| self.now >= *since + SPLASH_LIMIT)
    }

    /// Or has had the time to, if no login screen was there to see it.
    fn somebody_has_drawn(&self) -> bool {
        let has_drawn = |doing: &Doing| match *doing {
            Doing::Desktop { since, drawn, .. } => drawn.is_some() || self.now >= since + SETTLING,
            _ => false,
        };
        let any = self.workers.values().any(|(doing, _)| has_drawn(doing));
        any || [FOREIGN_VT, TEXT_VT].contains(&self.front) || !self.orphans.is_empty()
    }

    fn is_orphan(&self, vt: u32) -> bool {
        self.orphans.iter().any(|(_, other, _)| *other == vt)
    }

    /// Whether anybody is logged in, or about to be.
    fn is_in_use(&self) -> bool {
        let opens = |(doing, _): &(Doing, String)| matches!(doing, Doing::Opening(_) | Doing::Open(_));
        !self.desktops().is_empty() || !self.orphans.is_empty() || self.workers.values().any(opens)
    }

    /// The desktop has something to show, which it can do only in front.
    fn paint(&mut self, id: WorkerId) {
        let front = self.front;
        let Some((Doing::Desktop { vt, drawn: drawn @ None, .. }, _)) = self.workers.get_mut(&id) else { return };
        if *vt != front {
            return;
        }
        *drawn = Some(self.now);
        if let Some(screen) =
            self.screen().filter(|screen| screen.kind.is_ours_to_see() && screen.watches == Some(front))
        {
            let id = screen.id;
            self.tell(Event::Greeter(id, FromGreeter::Covered));
        }
    }

    /// Lets a worker take the next step, the good one or another.
    fn work(&mut self, id: WorkerId, goes_well: bool) {
        let Some((doing, user)) = self.workers.get(&id).cloned() else { return };
        let has_login_screen = self.greeter.is_some_and(|screen| screen.showing == Showing::Password(id));
        let (next, message) = match doing {
            Doing::Asking(login) if goes_well => {
                // As logind sees it: a session that has just ended counts.
                let running = |(doing, other): &(Doing, String)| match doing {
                    Doing::Desktop { vt, .. } | Doing::Ended(vt) if *other == user => Some(*vt),
                    _ => None,
                };
                let vt = self.workers.values().find_map(running);
                let vt = vt.or((user == FOREIGN_USER).then_some(FOREIGN_VT));
                let running = vt.map(|vt| Running { id: format!("s{vt}"), vt });
                let session = match login.session {
                    Wanted::Any => Some(self::id("first")),
                    Wanted::This(id) => Some(id),
                    Wanted::Program => None,
                };
                (Doing::Accepted, FromWorker::Accepted { uid: uid_of(&user), user, session, running })
            }
            // Another finger, or none for too long.
            Doing::Asking(_) if self.methods.contains(&id) => {
                let message = if id.is_multiple_of(2) {
                    self.no_attempt_before = self.now + Duration::from_secs(2);
                    FromWorker::Denied { retry_after_ms: 2000 }
                } else {
                    FromWorker::Failed { reason: "no finger".to_owned() }
                };
                self.workers.get_mut(&id).expect("it is there").0 = Doing::Exiting;
                return self.tell(Event::Worker(id, message));
            }
            // Nobody has guessed a password, and nobody is there to be told.
            Doing::Asking(_) if !has_login_screen => {
                (Doing::Exiting, FromWorker::Failed { reason: "refused".to_owned() })
            }
            Doing::Asking(_) => {
                self.no_attempt_before = self.now + Duration::from_secs(2);
                (Doing::Exiting, FromWorker::Denied { retry_after_ms: 2000 })
            }
            Doing::Opening(vt) if goes_well => {
                (Doing::Open(vt), FromWorker::SessionOpen { id: Some(format!("s{vt}")) })
            }
            Doing::Opening(_) => (Doing::Exiting, FromWorker::Failed { reason: "no".to_owned() }),
            Doing::Desktop { vt, .. } if !goes_well => {
                (Doing::Ended(vt), FromWorker::Ended { how: "exit status 0".to_owned() })
            }
            Doing::Exiting => return self.end(id),
            Doing::Greeter => return self.draw(),
            Doing::Desktop { .. } => return self.paint(id),
            Doing::Accepted | Doing::Open(_) | Doing::Ended(_) => return,
        };
        let refused = matches!(message, FromWorker::Denied { .. });
        self.workers.get_mut(&id).expect("it is there").0 = next;
        // From here on it is like any other.
        self.methods.remove(&id);
        self.tell(Event::Worker(id, message));
        if refused && let Some(screen) = &mut self.greeter {
            // The worker tells the login screen, which asks for the same user.
            screen.showing = Showing::Name;
            self.begin("alice");
        }
    }

    /// The login screen, if it can do anything at all.
    fn screen(&mut self) -> Option<&mut Screen> {
        let workers = &self.workers;
        self.greeter.as_mut().filter(|screen| !screen.frozen && workers[&screen.id].0 == Doing::Greeter)
    }

    fn draw(&mut self) {
        // A console can be written to at any time.
        let (in_front, now) = (self.front == LOGIN_VT, self.now);
        let is_quiet = |screen: &Screen| {
            matches!(screen.showing, Showing::Waiting(0) | Showing::Goodbye)
                && screen.quiet_until.is_some_and(|until| now < until)
        };
        let may_draw = |screen: &&mut Screen| !screen.drawn && (in_front && !is_quiet(screen) || screen.kind == Text);
        if let Some(screen) = self.screen().filter(may_draw) {
            screen.drawn = true;
            let id = screen.id;
            self.tell(Event::Greeter(id, FromGreeter::FirstFrame));
        }
    }

    fn begin(&mut self, user: &str) {
        let attempt = self.attempts + 1;
        let Some(screen) = self.screen().filter(|screen| screen.showing != Showing::Goodbye) else { return };
        screen.showing = Showing::Waiting(attempt);
        let (id, user) = (screen.id, user.to_owned());
        let begin = match screen.kind {
            Foreign => FromGreeter::BeginForeign { attempt, user },
            _ => FromGreeter::Begin { attempt, user, session: id_of_mango(), clean: false },
        };
        self.attempts = attempt;
        self.tell(Event::Greeter(id, begin));
    }

    fn cancel(&mut self) {
        let waits = |screen: &&mut Screen| matches!(screen.showing, Showing::Waiting(_) | Showing::Password(_));
        if let Some(screen) = self.screen().filter(waits) {
            screen.showing = Showing::Name;
            let id = screen.id;
            self.tell(Event::Greeter(id, FromGreeter::Cancel));
        }
    }

    fn say_goodbye(&mut self) {
        if let Some(&mut Screen { id, showing: Showing::Goodbye, .. }) = self.screen() {
            self.tell(Event::Greeter(id, FromGreeter::FarewellShown));
        }
    }

    /// Ctrl+Alt+Backspace.
    fn want_default_theme(&mut self) {
        if let Some(&mut Screen { id, kind: Graphical | DefaultTheme, .. }) = self.screen() {
            self.may_leave = true;
            self.tell(Event::Greeter(id, FromGreeter::DefaultTheme));
            self.may_leave = false;
        }
    }

    fn ask_for_power(&mut self, action: PowerAction) {
        if let Some(&mut Screen { id, .. }) = self.screen() {
            self.tell(Event::Greeter(id, FromGreeter::Power(action)));
        }
    }

    fn freeze(&mut self) {
        if let Some(screen) = self.screen() {
            screen.frozen = true;
        }
    }

    fn read_rules_again(&mut self, rules: Rules) {
        self.reuse = rules.reuse;
        let rules = Rules { foreign: self.seat.rules.foreign, ..rules };
        self.may_leave = self.front != LOGIN_VT;
        self.tell(Event::Rules(rules));
        self.may_leave = false;
    }

    /// From here on everything works, and nobody does anything new.
    fn calm_down(&mut self) {
        // Long enough to notice one login screen after the other that hangs.
        for _ in 0..400 {
            self.plymouth_answers();
            if let Some(vt) = self.wanted.take() {
                self.come_to_front(vt);
            }
            self.say_goodbye();
            for id in self.workers.keys().copied().collect::<Vec<_>>() {
                // Nobody types the password, also if the login screen hangs.
                let asks = matches!(self.workers.get(&id), Some((Doing::Asking(_), _)));
                if asks && self.methods.contains(&id) {
                    continue;
                }
                if !asks || self.greeter.is_none_or(|screen| screen.showing != Showing::Password(id)) {
                    self.work(id, true);
                }
            }
            self.pass(Duration::from_millis(100));
        }
    }

    fn expect_a_way_on(&self) {
        if let Some(over) = &self.over {
            assert!(matches!(over, Action::GiveUp(_)), "{over:?}");
            return;
        }
        let on_desktop =
            self.workers.values().any(|(doing, _)| matches!(doing, Doing::Desktop { vt, .. } if *vt == self.front));
        let in_front = self.front == LOGIN_VT;
        if let Some(screen) = self.greeter {
            let is_needed = in_front || !self.is_in_use() || self.hidden_since > Some(self.now - IDLE_EXIT);
            assert!(is_needed, "nobody needs the login screen: {screen:?}");
            assert_eq!(self.workers[&screen.id].0, Doing::Greeter);
            assert!(!in_front || screen.drawn && !screen.frozen, "the login screen hangs: {screen:?}");
            match screen.showing {
                // It is asked as soon as somebody goes there.
                _ if screen.frozen => {}
                Showing::Name => {}
                Showing::Password(worker) => assert!(
                    matches!(self.workers.get(&worker), Some((Doing::Asking(_), _))),
                    "the login screen waits for a worker that is not there"
                ),
                Showing::Waiting(_) | Showing::Goodbye => panic!("the login screen is stuck: {screen:?}"),
            }
        } else {
            assert!(!in_front, "there is no login screen");
            assert!(self.vt_is_held, "the text console of VT {LOGIN_VT} is seen when somebody goes there");
        }
        // Somebody who went elsewhere at once finds the splash when they
        // return, until the login screen draws.
        let is_untouched = !in_front && self.greeter.is_none_or(|screen| !screen.drawn);
        assert!(self.plymouth == Plymouth::Gone || is_untouched, "the splash would stay forever");
        assert!(
            on_desktop
                || self.is_orphan(self.front)
                || [LOGIN_VT, FOREIGN_VT, TEXT_VT].contains(&self.front)
                || self.is_free(self.front),
            "VT {} is in front, where nothing is: {:?}",
            self.front,
            self.workers
        );
        let waiting = |id: &WorkerId, doing: &Doing| {
            !matches!(doing, Doing::Greeter | Doing::Desktop { .. }) && !self.methods.contains(id)
        };
        let waiting = self.workers.iter().filter(|(id, (doing, _))| waiting(id, doing)).count();
        assert!(self.methods.is_empty() || self.asks_for_password(), "somebody waits for a finger for nothing");
        assert!(waiting <= 1, "workers wait for nothing: {:?}", self.workers);
    }

    /// Nobody but the person in front of it has ever brought it there, or it
    /// was put back before.
    fn is_free(&self, vt: u32) -> bool {
        !self.workers.values().any(|(doing, _)| vt_of(doing) == Some(vt))
    }

    fn desktops(&self) -> Vec<(u32, &str)> {
        let workers = self.workers.values();
        workers
            .filter_map(|(doing, user)| match doing {
                Doing::Desktop { vt, .. } => Some((*vt, user.as_str())),
                _ => None,
            })
            .collect()
    }

    fn worker(&self, what: impl Fn(&Doing) -> bool) -> WorkerId {
        *self.workers.iter().find(|(_, (doing, _))| what(doing)).expect("there is one").0
    }

    /// The whole way of a login that nothing disturbs.
    fn log_in(&mut self, user: &str) {
        self.begin(user);
        let id = self.worker(|doing| matches!(doing, Doing::Asking(_)));
        self.work(id, true);
        self.calm_down();
    }

    fn log_out(&mut self) {
        let front = self.front;
        let id = self.worker(|doing| matches!(doing, Doing::Desktop { vt, .. } if *vt == front));
        self.work(id, false);
    }
}

fn id_of_mango() -> SessionId {
    id("mango")
}

fn uid_of(user: &str) -> u32 {
    match user {
        "alice" => 1000,
        "bob" => 1001,
        _ => 1002,
    }
}

fn vt_of(doing: &Doing) -> Option<u32> {
    match doing {
        Doing::Opening(vt) | Doing::Open(vt) | Doing::Desktop { vt, .. } | Doing::Ended(vt) => Some(*vt),
        Doing::Greeter | Doing::Asking(_) | Doing::Accepted | Doing::Exiting => None,
    }
}

#[test]
fn a_login_and_a_logout() {
    let mut world = World::new(rules(), true);
    world.log_in("alice");
    assert_eq!((world.front, world.desktops()), (3, vec![(3, "alice")]));
    let mut remembered = State::default();
    remembered.remember("alice", Some(&id("mango")));
    assert_eq!(world.saved.take(), Some(remembered));
    world.log_out();
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.desktops()), (LOGIN_VT, vec![]));
    // The same again changes nothing that would have to be written.
    world.log_in("alice");
    assert_eq!(world.saved, None);
}

#[test]
fn a_finger_is_as_good_as_the_password() {
    let mut world = World::new(with_fingerprint(rules()), false);
    world.begin("alice");
    let finger = *world.methods.first().expect("somebody waits for a finger");
    world.work(finger, true);
    assert!(!world.asks_for_password(), "the password is still waited for");
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!(world.desktops(), [(3, "alice")]);

    // And the other way round.
    world.come_to_front(LOGIN_VT);
    world.begin("bob");
    let password = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    let finger = *world.methods.first().unwrap();
    assert!(password < finger);
    world.work(password, true);
    assert_eq!(world.workers[&finger].0, Doing::Exiting);
    world.calm_down();
    assert_eq!(world.desktops().len(), 2);
}

#[test]
fn a_finger_has_a_few_tries_and_then_no_more() {
    let mut world = World::new(with_fingerprint(rules()), false);
    world.begin("alice");
    let password = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    for left in [2, 1, 0] {
        let finger = *world.methods.first().unwrap();
        world.workers.get_mut(&finger).unwrap().0 = Doing::Exiting;
        world.tell(Event::Worker(finger, FromWorker::Denied { retry_after_ms: 2000 }));
        world.work(finger, true);
        world.pass(Duration::from_millis(1900));
        assert!(world.methods.is_empty(), "PAM's delay is not over");
        world.pass(Duration::from_millis(200));
        assert_eq!(world.methods.len(), usize::from(left > 0));
    }
    assert!(matches!(world.workers[&password].0, Doing::Asking(_)), "the password is not asked for any more");
    // Somebody starts over, and may try again.
    world.begin("alice");
    world.pass(Duration::from_secs(3));
    assert_eq!(world.methods.len(), 1);
}

#[test]
fn a_reader_that_is_not_there_is_not_asked_again() {
    for (lasted, again) in [(1, 0), (30, 1)] {
        let mut world = World::new(with_fingerprint(rules()), false);
        world.begin("alice");
        world.pass(Duration::from_secs(lasted));
        let finger = *world.methods.first().unwrap();
        world.workers.get_mut(&finger).unwrap().0 = Doing::Exiting;
        world.tell(Event::Worker(finger, FromWorker::Failed { reason: "no reader".to_owned() }));
        world.work(finger, true);
        world.pass(Duration::from_secs(1));
        assert_eq!(world.methods.len(), again, "after {lasted} s");
    }
}

#[test]
fn logging_in_again_returns_to_the_session() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.log_in("bob");
    assert_eq!((world.front, world.desktops()), (4, vec![(3, "alice"), (4, "bob")]));
    world.come_to_front(LOGIN_VT);
    world.log_in("alice");
    assert_eq!((world.front, world.desktops()), (3, vec![(3, "alice"), (4, "bob")]));
    assert_eq!(world.greeter, None, "what was typed is still there");
    assert_eq!(world.saved.as_ref().unwrap().last_user.as_deref(), Some("alice"));

    world.come_to_front(LOGIN_VT);
    world.log_in(FOREIGN_USER);
    assert_eq!((world.front, world.desktops().len()), (FOREIGN_VT, 2));

    world.come_to_front(LOGIN_VT);
    world.read_rules_again(Rules { reuse: false, ..rules() });
    world.log_in("alice");
    assert_eq!((world.front, world.desktops().len()), (5, 3));
}

#[test]
fn an_ended_session_is_no_place_to_return_to() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    let desktop = world.worker(|doing| matches!(doing, Doing::Desktop { .. }));
    world.come_to_front(LOGIN_VT);
    world.begin("alice");
    // It ends while the password is checked, or while the VT is to come back.
    world.work(desktop, false);
    let asking = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(asking, true);
    world.calm_down();
    assert_eq!(world.desktops().len(), 1);

    world.come_to_front(LOGIN_VT);
    world.begin("alice");
    let asking = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    let desktop = world.worker(|doing| matches!(doing, Doing::Desktop { .. }));
    world.work(asking, true);
    world.work(desktop, false);
    world.wanted = None;
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.greeter.unwrap().showing), (LOGIN_VT, Showing::Name));
}

#[test]
fn autologin_once_and_again() {
    for (again, after_logout) in [(false, 0), (true, 1)] {
        let mut world = World::new(autologin(again), true);
        world.calm_down();
        assert_eq!(world.desktops().len(), 1, "nobody has typed anything");
        world.log_out();
        world.calm_down();
        world.expect_a_way_on();
        assert_eq!(world.desktops().len(), after_logout);
        // Started again later, such as after an update.
        let mut world = World::new(autologin(again), false);
        world.calm_down();
        assert_eq!(world.desktops().len(), 0);
    }
}

#[test]
fn autologin_does_not_go_round_in_circles() {
    let mut world = World::new(autologin(true), true);
    let asking = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(asking, true);
    world.work(asking, true);
    world.say_goodbye();
    let vt = world.wanted.take().unwrap();
    world.come_to_front(vt);
    world.pass(Duration::from_secs(1));
    world.log_out();
    world.calm_down();
    assert_eq!((world.front, world.desktops()), (LOGIN_VT, vec![]));
    world.expect_a_way_on();
}

#[test]
fn an_autologin_can_be_stopped_and_does_not_need_a_login_screen() {
    let mut world = World::new(autologin(true), true);
    assert_eq!(world.greeter.unwrap().showing, Showing::Waiting(0));
    world.cancel();
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.desktops()), (LOGIN_VT, vec![]));

    let mut world = World::new(autologin(false), true);
    world.end(world.greeter.unwrap().id);
    world.calm_down();
    assert_eq!(world.desktops().len(), 1);
}

#[test]
fn an_autologin_unlocks_nothing() {
    for rules in [rules(), autologin(true)] {
        let now = Instant::now();
        let without_password = rules.autologin.is_some();
        let start = Start { vt: LOGIN_VT, front: LOGIN_VT, text: false, at_boot: true, splash: false };
        let mut seat = Seat::new(start, rules, State::default(), now);
        let mut actions = seat.on(Event::Time, now);
        if !without_password {
            let [Action::HoldVt, Action::StartGreeter(greeter, _), ..] = actions[..] else { panic!("{actions:?}") };
            let begin = FromGreeter::Begin { attempt: 1, user: "alice".into(), session: id_of_mango(), clean: false };
            actions = seat.on(Event::Greeter(greeter, begin), now);
        }
        let started = actions.iter().find_map(|action| match action {
            Action::StartLogin { worker, .. } => Some(*worker),
            _ => None,
        });
        let running = Some(Running { id: "s1".into(), vt: FOREIGN_VT });
        let session = Some(id_of_mango());
        let accepted = FromWorker::Accepted { user: "alice".into(), uid: 1000, session, running };
        let actions = seat.on(Event::Worker(started.unwrap(), accepted), now);
        assert!(actions.contains(&Action::Activate(FOREIGN_VT)), "{actions:?}");
        assert_eq!(actions.contains(&Action::Unlock("s1".into())), !without_password, "{actions:?}");
    }
}

#[test]
fn new_rules_wait_for_a_login_screen_that_is_in_use() {
    let mut world = World::new(rules(), false);
    let greeter = |world: &World| world.greeter.unwrap().id;
    let first = greeter(&world);
    world.read_rules_again(rules());
    world.calm_down();
    assert_eq!(greeter(&world), first);
    // One that nobody sees can go. The next one knows them.
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.come_to_front(3);
    let waiting = greeter(&world);
    world.read_rules_again(rules());
    assert_eq!(world.workers[&waiting].0, Doing::Exiting);
    world.calm_down();
    assert_eq!(world.greeter, None);
}

#[test]
fn stopping_leaves_the_sessions_alone() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.may_leave = true;
    world.tell(Event::Stop);
    assert_eq!(world.over, None);
    world.end(world.greeter.unwrap().id);
    assert_eq!(world.over, Some(Action::Exit));
    assert_eq!(world.desktops().len(), 1);

    // Without a login screen there is nothing to wait for.
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.tell(Event::Stop);
    assert_eq!(world.over, Some(Action::Exit));

    // One that does not answer is not waited for.
    let mut world = World::new(rules(), false);
    world.may_leave = true;
    world.tell(Event::Stop);
    world.pass(STOP_LIMIT);
    assert_eq!(world.over, Some(Action::Exit));
}

#[test]
fn a_text_greeter_that_always_fails_ends_the_daemon() {
    let mut world = World::with(Text, rules(), false, Plymouth::Gone);
    for _ in 0..TEXT_TRIES {
        assert_eq!(world.over, None);
        world.end(world.greeter.unwrap().id);
        world.pass(Duration::from_secs(1));
    }
    assert!(matches!(world.over, Some(Action::GiveUp(_))));
}

#[test]
fn a_login_screen_that_crashes_makes_room_for_a_simpler_one() {
    for first in [Graphical, Foreign] {
        let mut world = World::with(first, rules(), false, Plymouth::Gone);
        let kind = |world: &World| world.greeter.unwrap().kind;
        // However long each has lasted: it may be the password that does it.
        for expected in [first, DefaultTheme, Text] {
            world.calm_down();
            assert_eq!(kind(&world), expected);
            world.expect_a_way_on();
            if expected != Text {
                world.end(world.greeter.unwrap().id);
            }
        }
        // It stays, also after it was used, until somebody has repaired something.
        world.log_in("alice");
        world.come_to_front(LOGIN_VT);
        assert_eq!(kind(&world), Text);
        world.come_to_front(3);
        world.read_rules_again(rules());
        world.calm_down();
        world.come_to_front(LOGIN_VT);
        assert_eq!(kind(&world), first);
        // A theme that has failed once is not tried again before that.
        world.end(world.greeter.unwrap().id);
        world.calm_down();
        world.log_in("bob");
        world.come_to_front(LOGIN_VT);
        assert_eq!(kind(&world), DefaultTheme);
    }
}

#[test]
fn somebody_can_ask_for_the_default_theme() {
    let mut world = World::new(rules(), false);
    let kind = |world: &World| world.greeter.unwrap().kind;
    world.calm_down();
    world.begin("alice");
    world.want_default_theme();
    world.calm_down();
    assert_eq!((kind(&world), world.greeter.unwrap().showing), (DefaultTheme, Showing::Name));
    world.expect_a_way_on();
    // Once is enough.
    let id = world.greeter.unwrap().id;
    world.want_default_theme();
    world.calm_down();
    assert_eq!(world.greeter.unwrap().id, id);
    // For this login, and not for the next person.
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    assert_eq!(kind(&world), Graphical);

    // A session that starts has the last word.
    let mut world = World::new(rules(), false);
    start_a_session(&mut world);
    let id = world.greeter.unwrap().id;
    world.want_default_theme();
    assert_eq!((world.greeter.unwrap().id, world.workers[&id].0.clone()), (id, Doing::Greeter));
}

#[test]
fn only_what_the_configuration_names_is_done_with_the_computer() {
    let mut world = World::new(rules(), false);
    let id = world.greeter.unwrap().id;
    let mut does = |front, action| {
        world.seat.on(Event::Front(front), world.now);
        let actions = world.seat.on(Event::Greeter(id, FromGreeter::Power(action)), world.now);
        actions.contains(&Action::Power(action))
    };
    assert!(does(LOGIN_VT, PowerAction::Suspend));
    assert!(!does(LOGIN_VT, PowerAction::PowerOff));
    assert!(!does(TEXT_VT, PowerAction::Suspend), "nobody has pressed that");
}

#[test]
fn only_a_foreign_login_screen_brings_a_command() {
    for (kind, may) in [(Graphical, false), (Foreign, true), (Text, false)] {
        let mut world = World::with(kind, rules(), false, Plymouth::Gone);
        world.read_rules_again(rules());
        let id = world.greeter.unwrap().id;
        let begin = FromGreeter::BeginForeign { attempt: 1, user: "alice".into() };
        let actions = world.seat.on(Event::Greeter(id, begin), world.now);
        assert_eq!(actions.iter().any(|action| matches!(action, Action::StartLogin { .. })), may, "{actions:?}");
    }
    let mut world = World::with(Foreign, rules(), false, Plymouth::Gone);
    world.log_in("alice");
    world.expect_a_way_on();
    assert_eq!(world.desktops(), [(3, "alice")]);
    let saved = world.saved.unwrap();
    assert_eq!((saved.last_user.as_deref(), saved.last_session.len()), (Some("alice"), 0));
}

#[test]
fn the_login_screen_knows_who_is_logged_in() {
    let mut world = World::new(rules(), false);
    world.log_in("bob");
    world.come_to_front(LOGIN_VT);
    assert_eq!(world.logged_in, ["bob"]);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    assert_eq!(world.logged_in, ["alice", "bob"]);
    let id = world.worker(|doing| matches!(doing, Doing::Desktop { vt: 4, .. }));
    world.work(id, false);
    assert_eq!(world.logged_in, ["bob"]);
}

#[test]
fn a_login_screen_that_hangs_is_replaced() {
    let mut world = World::new(rules(), false);
    world.calm_down();
    let first = world.greeter.unwrap().id;
    world.freeze();
    world.pass(ANSWER_LIMIT);
    assert_eq!(world.workers[&first].0, Doing::Greeter, "it was not given the time to answer");
    world.pass(PING_EVERY);
    assert_eq!(world.workers[&first].0, Doing::Exiting);
    world.calm_down();
    assert_eq!(world.greeter.unwrap().kind, DefaultTheme);
    world.expect_a_way_on();
}

#[test]
fn a_login_screen_that_shows_nothing_is_replaced() {
    let mut world = World::new(rules(), false);
    let first = world.greeter.unwrap().id;
    // It may have to wait for the graphics card.
    world.pass(CARD_WAIT + Duration::from_secs(1));
    assert_eq!(world.workers[&first].0, Doing::Greeter);
    world.pass(ANSWER_LIMIT);
    assert_eq!(world.workers[&first].0, Doing::Exiting);
    world.calm_down();
    assert_eq!(world.greeter.unwrap().kind, DefaultTheme);
}

#[test]
fn in_the_background_nobody_asks_whether_the_login_screen_is_alive() {
    let idle_exit = Duration::from_secs(7200);
    let mut world = World::new(Rules { idle_exit, ..rules() }, false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.draw();
    world.come_to_front(3);
    world.freeze();
    let (first, hidden_since) = (world.greeter.unwrap().id, world.now);
    world.pass(Duration::from_secs(3600));
    assert_eq!(world.workers[&first].0, Doing::Greeter);
    assert_eq!(world.seat.deadline(), Some(hidden_since + idle_exit), "the daemon wakes up for nothing");
    world.come_to_front(LOGIN_VT);
    world.pass(ANSWER_LIMIT);
    assert_eq!(world.workers[&first].0, Doing::Exiting);
}

#[test]
fn a_login_screen_that_does_not_leave_is_killed() {
    let mut world = World::new(rules(), false);
    let id = start_a_session(&mut world);
    let first = world.greeter.unwrap().id;
    world.work(id, true);
    world.freeze();
    world.pass(SETTLING + ANSWER_LIMIT);
    assert_eq!(world.workers[&first].0, Doing::Exiting);
    world.calm_down();
    assert_eq!(world.desktops().len(), 1);
    // It has done its work before, so the next one is of the same kind.
    world.come_to_front(LOGIN_VT);
    assert_eq!(world.greeter.unwrap().kind, Graphical);
}

/// Types a password and lets the session open, up to the moment when its VT
/// is in front and it has drawn nothing yet. Returns its worker.
fn start_a_session(world: &mut World) -> WorkerId {
    world.calm_down();
    world.begin("alice");
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, true);
    world.work(id, true);
    world.say_goodbye();
    let vt = world.wanted.take().expect("the session is to come to the front");
    world.come_to_front(vt);
    assert!(matches!(world.workers[&id].0, Doing::Desktop { drawn: None, .. }));
    id
}

#[test]
fn the_login_screen_stays_until_the_session_has_drawn() {
    let mut world = World::new(rules(), false);
    let id = start_a_session(&mut world);
    let first = world.greeter.unwrap().id;
    // Far longer than a session has to last that can be seen.
    world.pass(START_TIMEOUT - Duration::from_secs(1));
    assert_eq!(world.greeter.unwrap().id, first);
    assert_eq!(world.workers[&first].0, Doing::Greeter);
    world.work(id, true);
    world.pass(SETTLING - Duration::from_millis(1));
    assert_eq!(world.workers[&first].0, Doing::Greeter, "it may still crash");
    world.pass(Duration::from_millis(1));
    assert_eq!(world.workers[&first].0, Doing::Exiting);
}

#[test]
fn a_session_that_ends_too_soon_is_explained() {
    for (draws_after, lasts, is_failure) in [(None, 1, true), (Some(4), 2, true), (Some(1), 3, false)] {
        let mut world = World::new(rules(), false);
        let id = start_a_session(&mut world);
        if let Some(seconds) = draws_after {
            world.pass(Duration::from_secs(seconds));
            world.work(id, true);
        }
        world.pass(Duration::from_secs(lasts));
        let seat = &mut world.seat;
        let vt = world.front;
        let mut actions = seat.on(Event::Worker(id, FromWorker::Ended { how: "exit status 1".into() }), world.now);
        assert!(actions.contains(&Action::Activate(LOGIN_VT)), "{actions:?}");
        actions = seat.on(Event::Front(LOGIN_VT), world.now);
        let release = Action::TellWorker(id, ToWorker::Release { explain: is_failure });
        assert!(actions.contains(&release), "after {draws_after:?} and {lasts} s on VT {vt}: {actions:?}");
        if is_failure {
            let actions = seat.on(Event::Worker(id, FromWorker::Log(vec!["why".into()])), world.now);
            let told = |action: &Action| matches!(action, Action::TellGreeter(ToGreeter::Failed { log, .. }) if log == &["why"]);
            assert!(actions.iter().any(told), "{actions:?}");
        }
    }
}

#[test]
fn a_session_that_shows_nothing_is_left_but_not_ended() {
    let mut world = World::new(rules(), false);
    start_a_session(&mut world);
    let (vt, greeter) = (world.front, world.greeter.unwrap().id);
    world.pass(START_TIMEOUT);
    assert_eq!(world.wanted.take(), Some(LOGIN_VT));
    world.come_to_front(LOGIN_VT);
    assert_eq!((world.greeter.unwrap().id, world.greeter.unwrap().showing), (greeter, Showing::Name));
    assert_eq!(world.desktops(), [(vt, "alice")]);
    // Logging in again leads back to it, whatever it shows by now.
    world.log_in("alice");
    assert_eq!((world.front, world.desktops()), (vt, vec![(vt, "alice")]));
    world.expect_a_way_on();

    // Somebody who has gone elsewhere stays there.
    let mut world = World::new(rules(), false);
    start_a_session(&mut world);
    world.come_to_front(TEXT_VT);
    world.pass(START_TIMEOUT);
    assert_eq!((world.wanted, world.greeter.unwrap().showing), (None, Showing::Name));

    // And who has set no limit waits.
    let mut world = World::new(Rules { start_timeout: None, ..rules() }, false);
    start_a_session(&mut world);
    world.pass(Duration::from_secs(3600));
    assert_eq!(world.wanted, None);
}

#[test]
fn a_login_screen_that_hangs_takes_nobody_away_from_a_session() {
    for start_timeout in [None, Some(START_TIMEOUT), Some(Duration::from_secs(1))] {
        let mut world = World::new(Rules { start_timeout, ..rules() }, false);
        let id = start_a_session(&mut world);
        world.freeze();
        // It misses this.
        world.work(id, true);
        world.pass(PING_EVERY + ANSWER_LIMIT);
        assert_eq!(world.wanted, None, "somebody who works was disturbed");
        world.calm_down();
        assert_eq!(world.desktops().len(), 1);
        let saved = world.saved.as_ref().expect("the session counts as working");
        assert_eq!(saved.last_user.as_deref(), Some("alice"));
        world.expect_a_way_on();
    }
}

#[test]
fn without_a_login_screen_the_session_starts_at_once() {
    let mut world = World::new(rules(), false);
    world.calm_down();
    world.begin("alice");
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, true);
    world.work(id, true);
    assert_eq!(world.wanted, None, "it has not said goodbye");
    world.end(world.greeter.unwrap().id);
    let vt = world.wanted.expect("nobody has to say goodbye any more");
    world.calm_down();
    assert_eq!((world.front, world.desktops()), (vt, vec![(vt, "alice")]));
    world.expect_a_way_on();
}

#[test]
fn the_splash_stays_until_there_is_another_picture() {
    let mut world = World::with(Graphical, rules(), true, Plymouth::Runs);
    assert!(world.greeter.is_none(), "the splash still has the screen");
    world.plymouth_answers();
    assert_eq!((world.greeter.is_some(), world.plymouth), (true, Plymouth::Holds));
    assert_eq!(world.splash_given, 1, "its pictures, for the theme's first frame");
    world.draw();
    assert_eq!(world.plymouth, Plymouth::Gone);

    // Without a login screen to draw, until the session has drawn.
    let mut world = World::with(Graphical, autologin(false), true, Plymouth::Runs);
    world.plymouth_answers();
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, true);
    world.work(id, true);
    world.draw();
    world.say_goodbye();
    let vt = world.wanted.take().unwrap();
    world.come_to_front(vt);
    assert_eq!((world.plymouth, world.greeter.unwrap().drawn), (Plymouth::Holds, false));
    world.work(id, true);
    assert_eq!(world.plymouth, Plymouth::Gone);
    world.calm_down();
    world.expect_a_way_on();

    // Or until the login screen says why there is no session.
    let mut world = World::with(Graphical, autologin(false), true, Plymouth::Runs);
    world.plymouth_answers();
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, false);
    assert_eq!(world.plymouth, Plymouth::Holds);
    world.draw();
    assert_eq!(world.plymouth, Plymouth::Gone);
}

#[test]
fn the_text_greeter_needs_the_screen_of_the_splash() {
    let mut world = World::with(Text, rules(), false, Plymouth::Runs);
    assert!(world.greeter.is_none());
    world.plymouth_answers();
    assert!(world.greeter.is_some());

    // Also if it takes over from the graphical one.
    let mut world = World::with(Graphical, rules(), false, Plymouth::Runs);
    world.plymouth_answers();
    for _ in 0..2 {
        assert_eq!(world.plymouth, Plymouth::Holds);
        world.end(world.greeter.unwrap().id);
    }
    assert!(world.greeter.is_none());
    world.plymouth_answers();
    assert_eq!(world.greeter.unwrap().kind, Text);
}

#[test]
fn a_splash_that_hangs_is_not_waited_for() {
    for (kind, is_killed) in [(Graphical, true), (Text, true), (Graphical, false), (Text, false)] {
        let mut world = World::with(kind, autologin(false), true, Plymouth::Runs);
        world.pass(SPLASH_LIMIT);
        assert_eq!((world.plymouth, world.greeter.is_some()), (Plymouth::Gone, false));
        assert!(world.workers.is_empty(), "nobody can stop that login");
        if is_killed {
            world.plymouth_answers();
        } else {
            world.pass(SPLASH_LIMIT);
        }
        assert_eq!((world.greeter.unwrap().kind, world.workers.len()), (kind, 2));
    }
}

#[test]
fn stopping_ends_the_splash() {
    let mut world = World::with(Graphical, rules(), false, Plymouth::Runs);
    world.plymouth_answers();
    world.may_leave = true;
    world.tell(Event::Stop);
    world.end(world.greeter.unwrap().id);
    assert_eq!((world.plymouth, &world.over), (Plymouth::Gone, &None), "nobody has waited for it");
    world.plymouth_answers();
    assert_eq!(world.over, Some(Action::Exit));
}

#[test]
fn a_login_screen_is_there_when_somebody_needs_it() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    assert_eq!((world.greeter, world.vt_is_held), (None, true));
    assert_eq!(world.seat.deadline(), None, "the daemon wakes up for nothing");

    // Somebody goes there.
    world.come_to_front(LOGIN_VT);
    assert_eq!(world.greeter.unwrap().kind, Graphical);
    // It is used, or stays for as long as it is seen.
    world.calm_down();
    world.pass(Duration::from_secs(3600));
    world.expect_a_way_on();
    // It does not go at once when somebody only has a look at their session.
    world.begin("bob");
    world.come_to_front(3);
    world.pass(IDLE_EXIT - Duration::from_millis(1));
    world.come_to_front(LOGIN_VT);
    assert!(matches!(world.greeter.unwrap().showing, Showing::Password(_)));
    // What is left there unfinished does not keep it.
    world.come_to_front(3);
    world.pass(IDLE_EXIT);
    world.calm_down();
    assert_eq!((world.greeter, world.workers.len()), (None, 1));

    // The last session ends, also if nobody sees it.
    world.come_to_front(TEXT_VT);
    let desktop = world.worker(|doing| matches!(doing, Doing::Desktop { .. }));
    world.work(desktop, false);
    assert!(world.greeter.is_some(), "whoever comes next has to wait");
    world.calm_down();
    world.pass(Duration::from_secs(3600));
    assert!(world.greeter.is_some(), "nobody is logged in");
    world.expect_a_way_on();
}

#[test]
fn a_login_screen_gets_ready_while_the_kernel_switches() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.log_out();
    assert_eq!((world.front, world.wanted), (3, Some(LOGIN_VT)));
    assert!(world.greeter.is_some());

    // The same with somebody else logged in.
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.log_in("bob");
    world.log_out();
    assert_eq!((world.front, world.wanted), (4, Some(LOGIN_VT)));
    assert!(world.greeter.is_some());
}

#[test]
fn the_next_daemon_goes_on_with_the_sessions() {
    let mut world = World::new(rules(), false);
    world.log_in("bob");
    world.come_to_front(LOGIN_VT);
    world.log_in("alice");
    world.restart();
    assert_eq!((world.greeter, world.vt_is_held), (None, true), "nobody needs a login screen");
    assert_eq!(world.seat.deadline(), None);
    world.come_to_front(LOGIN_VT);
    assert_eq!(world.logged_in, ["alice", "bob"]);
    // They are as good as its own.
    world.log_in("bob");
    assert_eq!((world.front, world.desktops().len()), (3, 2));
    world.log_out();
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.desktops()), (LOGIN_VT, vec![(4, "alice")]));
}

#[test]
fn the_next_daemon_finds_out_what_the_other_one_has_missed() {
    // A session has ended, and its VT is in front.
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    let id = world.worker(|doing| matches!(doing, Doing::Desktop { .. }));
    world.workers.get_mut(&id).unwrap().0 = Doing::Ended(3);
    world.restart();
    assert_eq!(world.wanted, Some(LOGIN_VT));
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.workers.len()), (LOGIN_VT, 1));

    // One was about to start.
    let mut world = World::new(rules(), false);
    world.calm_down();
    world.begin("alice");
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, true);
    world.work(id, true);
    world.say_goodbye();
    world.front = world.wanted.take().unwrap();
    world.restart();
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.desktops()), (LOGIN_VT, vec![]));

    // What was said to the other one counts for nothing.
    let mut seat = World::new(rules(), false).seat;
    let id = seat.take_back(Kept::Session);
    seat.on(Event::Worker(id, FromWorker::SessionOpen { id: None }), seat.now);
    assert_eq!(seat.stage(id), Some(Stage::Unknown));
}

#[test]
fn the_next_daemon_waits_for_the_last_login_screen() {
    let mut world = World::new(rules(), false);
    world.restart();
    let old = world.greeter.unwrap().id;
    assert_eq!(world.workers[&old].0, Doing::Exiting);
    world.end(old);
    world.plymouth_answers();
    assert_eq!(world.greeter.unwrap().kind, Graphical);
    // One that hangs is killed, and that is not the next one's fault.
    world.calm_down();
    world.freeze();
    world.restart();
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!(world.greeter.unwrap().kind, Graphical);
}

/// One that hangs while it closes its session does not say who it is.
#[test]
fn a_worker_that_says_nothing_is_nobody_who_is_logged_in() {
    let mut world = World::new(rules(), false);
    world.calm_down();
    world.begin("alice");
    let id = world.worker(|doing| matches!(doing, Doing::Asking(_)));
    world.work(id, true);
    world.work(id, true);
    world.say_goodbye();
    // Its VT did not come to the front, so it was told to go.
    world.wanted = None;
    world.workers.get_mut(&id).unwrap().0 = Doing::Exiting;
    world.restart();
    world.end(world.greeter.unwrap().id);
    world.plymouth_answers();
    world.draw();
    assert!(world.seat.workers.values().any(|worker| worker.stage == Stage::Unknown));
    world.come_to_front(5);
    world.pass(IDLE_EXIT * 2);
    assert_eq!(world.workers[&world.greeter.unwrap().id].0, Doing::Greeter, "it was told to leave");
}

#[test]
fn a_session_without_a_worker_is_missed_when_it_ends() {
    for is_restarted in [false, true] {
        let mut world = World::new(autologin(true), false);
        world.log_in("alice");
        let id = world.worker(|doing| matches!(doing, Doing::Desktop { .. }));
        world.end(id);
        if is_restarted {
            world.restart();
        }
        world.calm_down();
        world.expect_a_way_on();
        assert_eq!((world.front, world.greeter), (3, None), "the session goes on");
        // logind takes it for over, but Mrrp can still lead back to it.
        if !is_restarted {
            world.come_to_front(LOGIN_VT);
            world.log_in("alice");
            assert_eq!((world.front, world.desktops()), (3, vec![]));
        }
        world.end_orphan();
        assert_eq!(world.wanted, Some(LOGIN_VT));
        world.calm_down();
        world.expect_a_way_on();
        assert_eq!(world.desktops(), [(3, "alice")], "logged in again");
    }
}

#[test]
fn everybody_sees_their_own_sessions_and_root_sees_all() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.log_in("bob");
    let mut sees = |uid| {
        let Some(Answer::Status(status)) = world.ask(uid, Request::Status) else { panic!() };
        assert_eq!((status.front, status.login_vt), (4, LOGIN_VT));
        status.sessions.into_iter().map(|session| (session.user, session.id.unwrap())).collect::<Vec<_>>()
    };
    let (alice, bob) = (("alice".to_owned(), "s3".to_owned()), ("bob".to_owned(), "s4".to_owned()));
    assert_eq!(sees(1000), std::slice::from_ref(&alice));
    assert_eq!(sees(1002), []);
    assert_eq!(sees(0), [alice, bob]);
}

#[test]
fn only_the_owner_and_root_move_the_screen() {
    let mut world = World::new(rules(), false);
    world.log_in("alice");
    world.come_to_front(LOGIN_VT);
    world.log_in("bob");
    let refused = |answer| matches!(answer, Some(Answer::Refused(_)));
    let session = |id: &str| Request::Switch(Some(id.to_owned()));

    // Bob's session is in front, so it is his to leave.
    assert!(refused(world.ask(1000, Request::Switch(None))));
    assert_eq!(world.wanted, None);
    assert_eq!(world.ask(1001, Request::Switch(None)), Some(Answer::Done));
    assert_eq!(world.wanted, Some(LOGIN_VT));
    assert!(world.greeter.is_some());
    assert!(refused(world.ask(0, session("s3"))), "it is changing already");
    world.calm_down();
    assert_eq!(world.front, LOGIN_VT);

    // What is not theirs is not there, as far as they are told.
    let (Some(Answer::Refused(theirs)), Some(Answer::Refused(nobodys))) =
        (world.ask(1001, session("s3")), world.ask(1001, session("s5")))
    else {
        panic!()
    };
    assert_eq!(theirs.replace("s3", ""), nobodys.replace("s5", ""));
    assert_eq!(world.ask(1000, session("s3")), Some(Answer::Done));
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!((world.front, world.greeter), (3, None));
    assert_eq!(world.ask(0, session("s4")), Some(Answer::Done));
    world.calm_down();
    assert_eq!(world.front, 4);
    // It is there already.
    assert_eq!(world.ask(0, session("s4")), Some(Answer::Done));
    assert_eq!(world.wanted, None);

    // Nobody comes in between.
    let mut world = World::new(rules(), false);
    start_a_session(&mut world);
    assert!(refused(world.ask(0, Request::Switch(None))));
}

#[test]
fn only_root_reloads_and_restarts() {
    let mut world = World::new(rules(), false);
    let first = world.greeter.unwrap().id;
    for request in [Request::Reload, Request::RestartGreeter] {
        assert!(matches!(world.ask(1000, request), Some(Answer::Refused(_))));
    }
    assert_eq!(world.ask(0, Request::Reload), Some(Answer::Done));
    assert_eq!(world.workers[&first].0, Doing::Greeter);
    assert_eq!(world.ask(0, Request::RestartGreeter), Some(Answer::Done));
    assert_eq!(world.workers[&first].0, Doing::Exiting);
    world.calm_down();
    world.expect_a_way_on();
    assert_eq!(world.greeter.unwrap().kind, Graphical);
}

/// Something that may happen at any time.
#[derive(Debug, Clone)]
enum Surprise {
    Wait(u64),
    /// The kernel gets round to a switch, or forgets it.
    Switch,
    Forget,
    /// Somebody presses Ctrl+Alt and a function key.
    Go(u32),
    Work(usize, bool),
    Crash(usize),
    Begin(&'static str),
    Cancel,
    Goodbye,
    Freeze,
    Splash,
    Reload(bool, bool),
    DefaultTheme,
    Power(PowerAction),
    /// The daemon is killed.
    Restart,
    /// The last desktop without a worker ends.
    OrphanEnds,
    Ask(u32, Request),
}

fn request() -> impl Strategy<Value = Request> {
    prop_oneof![
        1 => Just(Request::Status),
        2 => prop_oneof![Just(None), Just(Some("s3".to_owned())), Just(Some("s4".to_owned()))].prop_map(Request::Switch),
        1 => Just(Request::Reload),
        1 => Just(Request::RestartGreeter),
        1 => Just(Request::LoginScreenFor { uid: 1000 }),
    ]
}

fn surprise() -> impl Strategy<Value = Surprise> {
    use Surprise::*;
    prop_oneof![
        4 => prop_oneof![Just(10), Just(60), Just(400), Just(1000), Just(3100), Just(11_000)].prop_map(Wait),
        6 => Just(Switch),
        1 => Just(Forget),
        2 => prop_oneof![Just(LOGIN_VT), Just(FOREIGN_VT), Just(3), Just(4), Just(TEXT_VT)].prop_map(Go),
        12 => (0usize..8, prop::bool::weighted(0.75)).prop_map(|(which, goes_well)| Work(which, goes_well)),
        1 => (0usize..8).prop_map(Crash),
        5 => prop_oneof![Just("alice"), Just("bob"), Just(FOREIGN_USER)].prop_map(Begin),
        1 => Just(Cancel),
        4 => Just(Goodbye),
        1 => Just(Freeze),
        1 => Just(Splash),
        1 => any::<(bool, bool)>().prop_map(|(reuse, again)| Reload(reuse, again)),
        1 => Just(DefaultTheme),
        1 => prop_oneof![Just(PowerAction::Suspend), Just(PowerAction::Restart)].prop_map(Power),
        1 => Just(Restart),
        1 => Just(OrphanEnds),
        2 => (prop_oneof![Just(0), Just(1000), Just(1001)], request()).prop_map(|(uid, request)| Ask(uid, request)),
    ]
}

impl World {
    fn surprise(&mut self, surprise: &Surprise) {
        let nth = |world: &Self, n: usize| world.workers.keys().copied().nth(n % world.workers.len().max(1));
        match *surprise {
            Surprise::Wait(ms) => self.pass(Duration::from_millis(ms)),
            Surprise::Switch => {
                if let Some(vt) = self.wanted.take() {
                    self.come_to_front(vt);
                }
            }
            Surprise::Forget => self.wanted = None,
            Surprise::Go(vt) => self.come_to_front(vt),
            Surprise::Work(n, goes_well) => {
                if let Some(id) = nth(self, n) {
                    self.work(id, goes_well);
                }
            }
            Surprise::Crash(n) => {
                if let Some(id) = nth(self, n) {
                    self.end(id);
                }
            }
            Surprise::Begin(user) => self.begin(user),
            Surprise::Cancel => self.cancel(),
            Surprise::Goodbye => self.say_goodbye(),
            Surprise::Freeze => self.freeze(),
            Surprise::Splash => self.plymouth_answers(),
            Surprise::DefaultTheme => self.want_default_theme(),
            Surprise::Power(action) => self.ask_for_power(action),
            Surprise::Reload(reuse, again) => {
                let methods = self.seat.rules.methods.clone();
                self.read_rules_again(Rules { reuse, methods, ..autologin(again) });
            }
            Surprise::Restart if self.over.is_none() => self.restart(),
            Surprise::Restart => {}
            Surprise::OrphanEnds => self.end_orphan(),
            Surprise::Ask(uid, ref request) => {
                let orphans = self.orphans.iter().map(|(_, vt, user)| (*vt, user.as_str()));
                let mut desktops = self.desktops().into_iter().chain(orphans);
                let owns_front = uid == 0 || desktops.any(|(vt, user)| vt == self.front && uid_of(user) == uid);
                let answer = self.ask(uid, request.clone());
                let is_done = answer == Some(Answer::Done);
                assert!(!is_done || uid == 0 || matches!(request, Request::Switch(_)), "{request:?} by {uid}");
                assert!(!is_done || owns_front || *request != Request::Switch(None), "{uid} took the screen");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// The checks are in [`World::perform`] and [`World::expect_a_way_on`].
    #[test]
    fn whatever_happens_there_is_a_way_on(
        at_boot: bool,
        has_splash: bool,
        is_foreign: bool,
        has_reader: bool,
        surprises in prop::collection::vec(surprise(), 0..120),
    ) {
        let plymouth = if has_splash { Plymouth::Runs } else { Plymouth::Gone };
        let kind = if is_foreign { Foreign } else { Graphical };
        let rules = if has_reader { with_fingerprint(autologin(true)) } else { autologin(true) };
        let mut world = World::with(kind, rules, at_boot, plymouth);
        for surprise in &surprises {
            world.surprise(surprise);
        }
        world.calm_down();
        world.expect_a_way_on();
    }
}
