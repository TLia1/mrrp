//! `mrrpd`: watches the seat, starts workers, and switches VTs.
//!
//! It is the process that never ends, so it loads no PAM module, looks up
//! no user and sees no password. Everything that can wait is an event in
//! one loop; nothing here blocks.
//!
//! The decisions move to `mrrp-core` with M2, as a pure function.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mrrp_core::message::{FromGreeter, FromWorker, Job, SessionId, ToGreeter, ToWorker, VERSION};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending};
use mrrp_sys::signals::{self, Signals};
use mrrp_sys::socket::Socket;
use mrrp_sys::vt::{ASK_AGAIN, ActiveVt, Vt};

use crate::During;
use crate::channel::{Channel, Received};

/// A session that ends sooner did not work, and the login screen says why.
pub const SETTLING: Duration = Duration::from_secs(3);

/// How long a VT switch may take, with all its repetitions.
const SWITCH_LIMIT: Duration = Duration::from_secs(3);

/// How long the login screen may take to say goodbye.
const FAREWELL_LIMIT: Duration = Duration::from_millis(400);

/// What a crashed worker costs: otherwise a crash would be a way around
/// PAM's delay.
const CRASH_DELAY: Duration = Duration::from_secs(2);

/// How long the login screen may take to close when the service stops.
const STOP_LIMIT: Duration = Duration::from_secs(2);

/// A login screen that lasts this long works.
const GREETER_WORKS: Duration = Duration::from_secs(10);

/// So many that do not, one after the other, and it is better to give up:
/// systemd tries again, and then starts a text login.
const GREETER_TRIES: u32 = 3;

pub fn run(vt: u32) -> io::Result<()> {
    let mut daemon = Daemon::new(vt)?;
    daemon.start_greeter()?;
    tell_systemd("READY=1");
    let result = daemon.run();
    if let Err(e) = &result {
        log!("giving up: {e}");
    }
    result
}

type WorkerId = u32;

struct Daemon {
    /// The login screen's VT.
    vt: u32,
    console: Vt,
    active: ActiveVt,
    /// The VT in front, as last seen.
    front: u32,
    signals: Signals,
    poller: Poller,
    workers: BTreeMap<WorkerId, Worker>,
    last_id: WorkerId,
    greeter: Option<Greeter>,
    greeter_failures: u32,
    /// When to start the next login screen, if there is none.
    greeter_due: Option<Instant>,
    /// An attempt that the login screen has asked for too early.
    postponed: Option<Attempt>,
    /// No attempt begins before this: PAM's delay after a wrong password.
    not_before: Instant,
    switch: Option<Switch>,
    /// Why a session ended at once, until its worker sends the log.
    failure: Option<(WorkerId, String)>,
    /// Set when the service stops: when to go at the latest.
    stopping: Option<Instant>,
}

struct Greeter {
    /// The worker that runs it.
    id: WorkerId,
    channel: Channel<ToGreeter, FromGreeter>,
    since: Instant,
    /// It has been told to exit.
    leaving: bool,
}

struct Attempt {
    number: u32,
    user: String,
    session: SessionId,
}

struct Worker {
    process: Child,
    /// Readable when the process has ended.
    pidfd: OwnedFd,
    /// Gone when the worker has closed its end.
    channel: Option<Channel<ToWorker, FromWorker>>,
    stage: Stage,
}

/// Where a worker is in its life.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// It runs the login screen.
    Greeter,
    /// PAM is asking questions.
    Authenticating { session: SessionId },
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
    Closing,
}

/// A VT switch that is asked for until it happens.
struct Switch {
    target: u32,
    /// The session that waits for it. None on the way to the login screen.
    session: Option<WorkerId>,
    began: Instant,
    ask_at: Instant,
}

/// What the poller has seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Signals,
    ActiveVt,
    Greeter(WorkerId),
    Worker(WorkerId),
    Process(WorkerId),
}

impl Source {
    fn number(self) -> u64 {
        match self {
            Self::Signals => 0,
            Self::ActiveVt => 1,
            Self::Greeter(id) => u64::from(id) << 8 | 2,
            Self::Worker(id) => u64::from(id) << 8 | 3,
            Self::Process(id) => u64::from(id) << 8 | 4,
        }
    }

    fn from_number(number: u64) -> Option<Self> {
        let id = WorkerId::try_from(number >> 8).ok()?;
        Some(match number & 0xff {
            0 => Self::Signals,
            1 => Self::ActiveVt,
            2 => Self::Greeter(id),
            3 => Self::Worker(id),
            4 => Self::Process(id),
            _ => return None,
        })
    }
}

impl Daemon {
    fn new(vt: u32) -> io::Result<Self> {
        let signals = Signals::block(&[signals::TERMINATE, signals::INTERRUPT]).during("blocking signals")?;
        let console = Vt::console()?;
        let active = ActiveVt::open().during("watching the VTs")?;
        let poller = Poller::new()?;
        poller.add(&signals, Interest::Read, Source::Signals.number())?;
        poller.add(&active, Interest::Change, Source::ActiveVt.number())?;
        // The first look also arms the poller for the next change.
        let front = active.get()?;
        log!("login screen on VT {vt}, VT {front} is in front");
        Ok(Self {
            vt,
            console,
            active,
            front,
            signals,
            poller,
            workers: BTreeMap::new(),
            last_id: 0,
            greeter: None,
            greeter_failures: 0,
            greeter_due: None,
            postponed: None,
            not_before: Instant::now(),
            switch: None,
            failure: None,
            stopping: None,
        })
    }

    fn run(&mut self) -> io::Result<()> {
        loop {
            self.on_time(Instant::now())?;
            if self.stopping.is_some_and(|limit| self.greeter.is_none() || Instant::now() >= limit) {
                return Ok(());
            }
            for number in self.poller.wait(self.next_deadline())? {
                match Source::from_number(number) {
                    Some(Source::Signals) => self.on_signal()?,
                    Some(Source::ActiveVt) => self.on_vt_change()?,
                    Some(Source::Greeter(id)) => self.on_greeter(id)?,
                    Some(Source::Worker(id)) => self.on_worker(id)?,
                    Some(Source::Process(id)) => self.on_process(id)?,
                    None => {}
                }
            }
        }
    }

    // Time

    fn next_deadline(&self) -> Option<Instant> {
        let stages = self.workers.values().filter_map(|worker| match worker.stage {
            Stage::Opening { open: true, farewell_by, .. } => Some(farewell_by),
            Stage::Settling { since, .. } => Some(since + SETTLING),
            _ => None,
        });
        stages
            .chain(self.switch.as_ref().map(|switch| switch.ask_at))
            .chain(self.postponed.as_ref().map(|_| self.not_before))
            .chain(self.greeter_due)
            .chain(self.stopping)
            .min()
    }

    fn on_time(&mut self, now: Instant) -> io::Result<()> {
        if self.greeter_due.is_some_and(|due| now >= due) {
            self.start_greeter()?;
        }
        if now >= self.not_before
            && let Some(attempt) = self.postponed.take()
        {
            self.begin(attempt)?;
        }
        if self.switch.as_ref().is_some_and(|switch| now >= switch.ask_at) {
            self.ask_for_switch(now)?;
        }
        let ids: Vec<WorkerId> = self.workers.keys().copied().collect();
        for id in ids {
            match self.stage(id) {
                Some(Stage::Opening { open: true, farewell_by, .. }) if now >= farewell_by => {
                    log!("the login screen takes too long to say goodbye, going on without it");
                    self.show_session(id)?;
                }
                Some(Stage::Settling { vt, since }) if now >= since + SETTLING => {
                    self.set_stage(id, Stage::Running { vt });
                    self.dismiss_greeter();
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn on_signal(&mut self) -> io::Result<()> {
        while let Some(signal) = self.signals.next(Some(Instant::now()))? {
            log!("stopping on signal {signal}; sessions go on");
            self.stopping = Some(Instant::now() + STOP_LIMIT);
            self.greeter_due = None;
            self.abandon_attempt();
            self.dismiss_greeter();
        }
        Ok(())
    }

    // The login screen

    fn start_greeter(&mut self) -> io::Result<()> {
        self.greeter_due = None;
        let (ours, theirs) = Socket::pair()?;
        let channel: Channel<ToGreeter, FromGreeter> = ours.into();
        // It is read when the greeter is there.
        channel.send(&ToGreeter::Hello { version: VERSION })?;
        let id = self.start_worker(Stage::Greeter, Job::Greeter { vt: self.vt }, theirs)?;
        self.poller.add(&channel, Interest::Read, Source::Greeter(id).number())?;
        self.greeter = Some(Greeter { id, channel, since: Instant::now(), leaving: false });
        Ok(())
    }

    /// Ends the login screen: its work is done. A new one follows, which
    /// knows nothing of what was typed into this one.
    fn dismiss_greeter(&mut self) {
        self.tell_greeter(&ToGreeter::Exit);
        if let Some(greeter) = &mut self.greeter {
            greeter.leaving = true;
        }
    }

    /// Its worker has exited, and so has its session with logind.
    fn greeter_gone(&mut self, greeter: &Greeter) -> io::Result<()> {
        self.abandon_attempt();
        if self.stopping.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        if greeter.leaving || greeter.since.elapsed() >= GREETER_WORKS {
            self.greeter_failures = 0;
        }
        if greeter.leaving {
            self.greeter_due = Some(now);
            return Ok(());
        }
        self.greeter_failures += 1;
        if self.greeter_failures >= GREETER_TRIES {
            return Err(io::Error::other(format!("the login screen has failed {GREETER_TRIES} times in a row")));
        }
        log!("the login screen ended by itself, starting it again");
        self.greeter_due = Some(now + Duration::from_millis(200) * self.greeter_failures);
        Ok(())
    }

    fn tell_greeter(&self, message: &ToGreeter) {
        self.tell_greeter_with(message, None);
    }

    /// Without a login screen, or with one that does not listen, things go
    /// on: nothing here depends on it.
    fn tell_greeter_with(&self, message: &ToGreeter, socket: Option<Socket>) {
        if let Some(greeter) = &self.greeter
            && let Err(e) = greeter.channel.send_with(message, socket.as_ref().map(AsFd::as_fd))
        {
            log!("telling the login screen: {e}");
        }
    }

    fn on_greeter(&mut self, id: WorkerId) -> io::Result<()> {
        loop {
            let Some(greeter) = self.greeter.as_ref().filter(|greeter| greeter.id == id) else { return Ok(()) };
            let message = match greeter.channel.try_receive() {
                Ok(Received::Message(message, _)) => message,
                Ok(Received::Nothing) => return Ok(()),
                // Its worker reports the end.
                Ok(Received::Closed) => return self.poller.remove(&greeter.channel),
                Err(e) => {
                    log!("the login screen sent nonsense and has to go: {e}");
                    self.poller.remove(&greeter.channel)?;
                    if let Some(worker) = self.workers.get(&id) {
                        process::terminate(&worker.process)?;
                    }
                    return Ok(());
                }
            };
            match message {
                FromGreeter::FirstFrame => {
                    log!("the login screen is ready after {} ms", greeter.since.elapsed().as_millis());
                }
                FromGreeter::Begin { attempt, user, session } => {
                    self.on_begin(Attempt { number: attempt, user, session })?;
                }
                FromGreeter::Cancel => {
                    self.abandon_attempt();
                }
                FromGreeter::FarewellShown => self.on_farewell()?,
            }
        }
    }

    // Attempts to log in

    /// The worker of the login that is under way: one at a time.
    fn attempt(&self) -> Option<WorkerId> {
        self.workers.iter().find_map(|(&id, worker)| match worker.stage {
            Stage::Authenticating { .. } | Stage::Opening { .. } | Stage::Switching { .. } | Stage::Settling { .. } => {
                Some(id)
            }
            _ => None,
        })
    }

    fn on_begin(&mut self, attempt: Attempt) -> io::Result<()> {
        // The worker reports a wrong password here before the login screen
        // hears of it. If this is the next attempt, that report has arrived,
        // and the delay in it applies.
        if let Some(id) = self.attempt() {
            self.on_worker(id)?;
        }
        self.abandon_attempt();
        if self.attempt().is_some() {
            log!("a session is starting, not beginning another login");
        } else if self.stopping.is_none() {
            // As soon as the delay has passed, see `on_time`.
            self.postponed = Some(attempt);
        }
        Ok(())
    }

    fn begin(&mut self, attempt: Attempt) -> io::Result<()> {
        let Attempt { number, user, session } = attempt;
        let (worker_end, greeter_end) = Socket::pair()?;
        let stage = Stage::Authenticating { session: session.clone() };
        self.start_worker(stage, Job::Login { user, session }, worker_end)?;
        self.tell_greeter_with(&ToGreeter::Conversation { attempt: number }, Some(greeter_end));
        Ok(())
    }

    /// Ends the attempt, if PAM has not accepted it yet. Killing the worker
    /// is the only way that leaves no trace in `pam_faillock`.
    fn abandon_attempt(&mut self) {
        self.postponed = None;
        if let Some(id) = self.attempt()
            && let Some(worker) = self.workers.get_mut(&id)
            && matches!(worker.stage, Stage::Authenticating { .. })
        {
            worker.stage = Stage::Closing;
            if let Err(e) = worker.process.kill() {
                log!("killing worker {}: {e}", worker.process.id());
            }
        }
    }

    // Workers

    fn start_worker(&mut self, stage: Stage, job: Job, socket: Socket) -> io::Result<WorkerId> {
        let (ours, theirs) = Socket::pair()?;
        let mut command = Command::new(process::THIS_PROGRAM);
        command.arg0("mrrpd").arg("worker").stdin(Stdio::null());
        command.env_remove("NOTIFY_SOCKET");
        process::pass_socket(&mut command, theirs)?;
        let process = command.spawn().during("starting a worker")?;
        drop(command);
        let pidfd = process::pidfd(&process)?;
        let channel: Channel<ToWorker, FromWorker> = ours.into();
        channel.send_with(&ToWorker::Start { version: VERSION, job }, Some(socket.as_fd()))?;

        self.last_id += 1;
        let id = self.last_id;
        self.poller.add(&channel, Interest::Read, Source::Worker(id).number())?;
        self.poller.add(&pidfd, Interest::Read, Source::Process(id).number())?;
        self.workers.insert(id, Worker { process, pidfd, channel: Some(channel), stage });
        Ok(id)
    }

    fn stage(&self, id: WorkerId) -> Option<Stage> {
        self.workers.get(&id).map(|worker| worker.stage.clone())
    }

    fn set_stage(&mut self, id: WorkerId, stage: Stage) {
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.stage = stage;
        }
    }

    fn tell_worker(&self, id: WorkerId, message: &ToWorker) {
        if let Some(channel) = self.workers.get(&id).and_then(|worker| worker.channel.as_ref())
            && let Err(e) = channel.send(message)
        {
            // If it is gone, its pidfd says so.
            log!("telling a worker: {e}");
        }
    }

    fn on_worker(&mut self, id: WorkerId) -> io::Result<()> {
        loop {
            let Some(worker) = self.workers.get_mut(&id) else { return Ok(()) };
            let Some(channel) = &worker.channel else { return Ok(()) };
            match channel.try_receive() {
                Ok(Received::Message(message, _)) => self.on_worker_message(id, message)?,
                Ok(Received::Nothing) => return Ok(()),
                closed => {
                    if let Err(e) = closed {
                        log!("a worker sent nonsense: {e}");
                    }
                    self.poller.remove(channel)?;
                    worker.channel = None;
                    return Ok(());
                }
            }
        }
    }

    fn on_worker_message(&mut self, id: WorkerId, message: FromWorker) -> io::Result<()> {
        let Some(stage) = self.stage(id) else { return Ok(()) };
        match (message, stage) {
            (FromWorker::Denied { retry_after_ms }, Stage::Authenticating { .. }) => {
                log!("login refused, the next attempt waits {retry_after_ms} ms");
                self.not_before = Instant::now() + Duration::from_millis(retry_after_ms.into());
                self.set_stage(id, Stage::Closing);
            }
            (FromWorker::Accepted { user }, Stage::Authenticating { session }) => {
                let vt = match self.console.find_free() {
                    Ok(vt) => vt,
                    Err(e) => {
                        log!("finding a VT for {user}: {e}");
                        self.tell_worker(id, &ToWorker::Release);
                        self.set_stage(id, Stage::Closing);
                        self.tell_failure(format!("There is no room for another session: {e}"));
                        return Ok(());
                    }
                };
                log!("{user} is logging in to {session} on VT {vt}");
                self.tell_greeter(&ToGreeter::Starting { session: session.to_string() });
                self.tell_worker(id, &ToWorker::OpenSession { vt });
                let farewell_by = Instant::now() + FAREWELL_LIMIT;
                self.set_stage(id, Stage::Opening { vt, open: false, farewell: self.greeter.is_none(), farewell_by });
            }
            (FromWorker::SessionOpen, Stage::Opening { vt, farewell, farewell_by, .. }) => {
                self.set_stage(id, Stage::Opening { vt, open: true, farewell, farewell_by });
                if farewell {
                    self.show_session(id)?;
                }
            }
            (FromWorker::Ended { how }, Stage::Greeter) => log!("the login screen has ended: {how}"),
            (FromWorker::Failed { reason }, Stage::Greeter) => log!("the login screen did not start: {reason}"),
            (FromWorker::Failed { reason }, Stage::Authenticating { .. } | Stage::Opening { .. }) => {
                self.tell_greeter(&ToGreeter::Failed { reason, log: Vec::new() });
                self.set_stage(id, Stage::Closing);
            }
            (FromWorker::Ended { how }, Stage::Settling { vt, since }) => {
                let lived = since.elapsed();
                log!("the session on VT {vt} has ended after {} ms: {how}", lived.as_millis());
                self.failure = Some((id, format!("The session ended after {:.1} s: {how}", lived.as_secs_f32())));
                self.session_ended(id, vt)?;
            }
            (FromWorker::Ended { how }, Stage::Running { vt }) => {
                log!("the session on VT {vt} has ended: {how}");
                self.session_ended(id, vt)?;
            }
            (FromWorker::Log(log), _) => self.report_failure(id, log),
            // From a worker that was abandoned a moment ago.
            (_, Stage::Closing) => {}
            (message, stage) => log!("a worker said {message:?} while {stage:?}"),
        }
        Ok(())
    }

    /// A process has ended: reap it at once. The kernel would go on asking a
    /// zombie before it switches away from its VT.
    fn on_process(&mut self, id: WorkerId) -> io::Result<()> {
        let Some(worker) = self.workers.get_mut(&id) else { return Ok(()) };
        let Some(status) = worker.process.try_wait()? else { return Ok(()) };
        // What it said before it ended.
        self.on_worker(id)?;
        let Some(worker) = self.workers.remove(&id) else { return Ok(()) };
        if let Some(channel) = &worker.channel {
            self.poller.remove(channel)?;
        }
        self.poller.remove(&worker.pidfd)?;
        let how = Ending(status);
        match worker.stage {
            Stage::Greeter => {
                if let Some(greeter) = self.greeter.take_if(|greeter| greeter.id == id) {
                    self.greeter_gone(&greeter)?;
                }
            }
            Stage::Authenticating { .. } => {
                log!("a worker ended in the middle of a login: {how}");
                self.not_before = Instant::now() + CRASH_DELAY;
                self.tell_failure(format!("The login process ended unexpectedly: {how}"));
            }
            Stage::Opening { vt, .. } | Stage::Switching { vt } => {
                log!("a worker ended while it opened a session: {how}");
                self.tell_failure(format!("The session was not started: {how}"));
                self.return_from(vt)?;
            }
            Stage::Settling { vt, .. } => {
                log!("the worker of the session on VT {vt} has ended: {how}; the session goes on");
                self.dismiss_greeter();
            }
            Stage::Running { vt } => {
                log!("the worker of the session on VT {vt} has ended: {how}; the session goes on");
            }
            Stage::Ended { vt } => self.return_from(vt)?,
            Stage::Closing => {}
        }
        // If it has not sent a log, there is none.
        self.report_failure(id, Vec::new());
        Ok(())
    }

    fn report_failure(&mut self, id: WorkerId, log: Vec<String>) {
        if let Some((_, reason)) = self.failure.take_if(|(worker, _)| *worker == id) {
            self.tell_greeter(&ToGreeter::Failed { reason, log });
        }
    }

    fn tell_failure(&self, reason: String) {
        self.tell_greeter(&ToGreeter::Failed { reason, log: Vec::new() });
    }

    // From the login screen to a session and back

    fn on_farewell(&mut self) -> io::Result<()> {
        let Some(id) = self.attempt() else { return Ok(()) };
        if let Some(Stage::Opening { vt, open, farewell_by, .. }) = self.stage(id) {
            self.set_stage(id, Stage::Opening { vt, open, farewell: true, farewell_by });
            if open {
                self.show_session(id)?;
            }
        }
        Ok(())
    }

    /// Brings a session's VT to the front. The session starts when it is there.
    fn show_session(&mut self, id: WorkerId) -> io::Result<()> {
        if let Some(Stage::Opening { vt, .. }) = self.stage(id) {
            self.set_stage(id, Stage::Switching { vt });
            self.switch_to(vt, Some(id))?;
        }
        Ok(())
    }

    fn session_ended(&mut self, id: WorkerId, vt: u32) -> io::Result<()> {
        self.set_stage(id, Stage::Ended { vt });
        self.look_at_front()?;
        if self.front == vt {
            self.switch_to(self.vt, None)
        } else {
            // Nobody is looking, so nothing has to change in front of them.
            self.release_background_vts();
            Ok(())
        }
    }

    /// Shows the login screen if `vt`, where nothing is left, is in front.
    fn return_from(&mut self, vt: u32) -> io::Result<()> {
        if self.switch.as_ref().is_some_and(|switch| switch.target == vt) {
            self.switch = None;
        }
        self.look_at_front()?;
        if self.front == vt { self.switch_to(self.vt, None) } else { Ok(()) }
    }

    fn switch_to(&mut self, target: u32, session: Option<WorkerId>) -> io::Result<()> {
        let now = Instant::now();
        self.switch = Some(Switch { target, session, began: now, ask_at: now });
        self.ask_for_switch(now)?;
        // It may have been in front all along.
        self.on_vt_change()
    }

    /// Asks the kernel, which forgets a request now and then, until the VT
    /// is in front.
    fn ask_for_switch(&mut self, now: Instant) -> io::Result<()> {
        let Some(switch) = &mut self.switch else { return Ok(()) };
        if now < switch.began + SWITCH_LIMIT {
            switch.ask_at = now + ASK_AGAIN;
            return self.console.activate(switch.target).during("asking for a VT switch");
        }
        let Some(switch) = self.switch.take() else { return Ok(()) };
        log!("VT {} did not come to the front: {}", switch.target, self.describe_vts(switch.target));
        match switch.session {
            Some(id) => {
                self.tell_worker(id, &ToWorker::Release);
                self.set_stage(id, Stage::Closing);
                self.tell_failure("The screen did not change to the new session.".to_owned());
            }
            // The kernel waits for an owner that does not answer, or refuses.
            // In text mode and without one it has no reason to.
            None => self.release_ended_sessions(),
        }
        Ok(())
    }

    /// The state of the VT that should have come to the front and of the one
    /// that still is, for the journal.
    fn describe_vts(&self, target: u32) -> String {
        let describe = |number: u32| match Vt::open(number) {
            Ok(vt) => {
                format!("VT {number} display {:?}, switches by itself {:?}", vt.display(), vt.switches_by_itself())
            }
            Err(e) => e.to_string(),
        };
        format!("{}; in front: {}", describe(target), describe(self.front))
    }

    /// Reads which VT is in front, which also arms the poller again.
    fn look_at_front(&mut self) -> io::Result<()> {
        let front = self.active.get()?;
        if front != self.front {
            log!("VT {front} is in front");
            self.front = front;
        }
        Ok(())
    }

    fn on_vt_change(&mut self) -> io::Result<()> {
        self.look_at_front()?;
        if let Some(switch) = self.switch.take_if(|switch| switch.target == self.front) {
            log!("VT {} came to the front in {} ms", switch.target, switch.began.elapsed().as_millis());
            if let Some(id) = switch.session {
                self.tell_worker(id, &ToWorker::Go);
                self.set_stage(id, Stage::Settling { vt: switch.target, since: Instant::now() });
            }
        }
        self.release_background_vts();
        Ok(())
    }

    /// The VTs of ended sessions can be put back once nobody sees it.
    fn release_background_vts(&mut self) {
        let front = self.front;
        self.release(|vt| vt != front);
    }

    fn release_ended_sessions(&mut self) {
        self.release(|_| true);
    }

    fn release(&mut self, which: impl Fn(u32) -> bool) {
        let ended: Vec<WorkerId> = self
            .workers
            .iter()
            .filter(|(_, worker)| matches!(worker.stage, Stage::Ended { vt } if which(vt)))
            .map(|(&id, _)| id)
            .collect();
        for id in ended {
            self.tell_worker(id, &ToWorker::Release);
            self.set_stage(id, Stage::Closing);
        }
    }
}

/// `sd_notify(3)`. Does nothing when systemd has not started this program.
fn tell_systemd(state: &str) {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
    let sent = UnixDatagram::unbound().and_then(|socket| socket.send_to(state.as_bytes(), path));
    if let Err(e) = sent {
        log!("telling systemd {state}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_survive_the_poller() {
        for source in
            [Source::Signals, Source::ActiveVt, Source::Greeter(1), Source::Worker(WorkerId::MAX), Source::Process(300)]
        {
            assert_eq!(Source::from_number(source.number()), Some(source));
        }
        assert_eq!(Source::from_number(9), None);
    }
}
