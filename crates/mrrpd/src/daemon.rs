//! `mrrpd`: watches the seat, starts workers, and switches VTs.
//!
//! It is the process that never ends, so it loads no PAM module, looks up
//! no user and sees no password. Everything that can wait is an event in
//! one loop; nothing here blocks.
//!
//! What to do about an event is decided in [`mrrp_core::seat`]. This is the
//! part that has hands.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use mrrp_core::config::{Config, PowerAction};
use mrrp_core::control::{self, Answer, Request, Role, Status};
use mrrp_core::message::{FromGreeter, FromWorker, GreeterKind, Job, ToGreeter, ToWorker, VERSION};
use mrrp_core::seat::{Action, ClientId, Event, Kept, Rules, Seat, Start, WorkerId};
use mrrp_core::state::{self, State};
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending};
use mrrp_sys::signals::{self, Signals};
use mrrp_sys::socket::{Listener, Socket};
use mrrp_sys::vt::{ActiveVt, Vt};
use mrrp_sys::{During, log, service};

use crate::{ownership, splash};

/// Says that the daemon has been started since the computer was, also after
/// a crash or an update.
const STARTED: &str = "/run/mrrp/started";

/// Talks to the boot splash, if there is one.
const PLYMOUTH: &str = "/usr/bin/plymouth";

/// Ends the boot splash if it hangs, and the computer's day.
const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// The boot splash uses this VT.
const FIRST_VT: u32 = 1;

/// How many may be connected to the control socket at a time. The oldest has
/// to make room for the next one: whoever means it has asked by then.
const MOST_CLIENTS: usize = 16;

/// How much the login screen is heard at a time. It says far less, and one
/// that never stops must not keep the daemon from everything else.
const MOST_MESSAGES: usize = 16;

/// What systemd keeps for the next daemon goes by these names. It is the
/// number of its VT that follows the last one.
const SESSION: &str = "session";
const GREETER: &str = "greeter";
const DESKTOP: &str = "desktop-";

/// With `text`, the login screen is never the graphical one.
pub fn run(vt: u32, text: bool) -> io::Result<()> {
    let mut daemon = Daemon::new(vt, text)?;
    daemon.take_back()?;
    daemon.tell(Event::Time)?;
    service::notify("READY=1");
    let result = daemon.run();
    if let Err(e) = &result {
        log!("giving up: {e}");
    }
    daemon.let_go();
    result
}

struct Daemon {
    seat: Seat,
    console: Vt,
    active: ActiveVt,
    /// The VT in front, as last seen.
    front: u32,
    signals: Signals,
    poller: Poller,
    workers: BTreeMap<WorkerId, Worker>,
    /// What they have started, and what goes on without them.
    programs: BTreeMap<WorkerId, OwnedFd>,
    /// A login screen that has lost its worker, and how that has ended. It
    /// would fight with the next one over the VT, so it has to go first.
    stray_greeter: Option<(WorkerId, String)>,
    /// The login screen, by the worker that runs it.
    greeter: Option<(WorkerId, Channel<ToGreeter, FromGreeter>)>,
    /// The login screen's VT.
    vt: u32,
    /// The same. The kernel asks the daemon about it whenever no login screen
    /// has it.
    held: Option<Vt>,
    helpers: BTreeMap<u32, Helper>,
    last_helper: u32,
    /// The control socket.
    listener: Option<Listener>,
    clients: BTreeMap<ClientId, Client>,
    last_client: ClientId,
    /// Set when the seat wants to end.
    outcome: Option<io::Result<()>>,
}

struct Worker {
    /// None if the daemon before this one has started it.
    process: Option<Started>,
    /// Its number, as soon as that is known.
    id: Option<u32>,
    /// Gone when the worker has closed its end.
    channel: Option<Channel<ToWorker, FromWorker>>,
}

/// A process that this one has started.
struct Started {
    child: Child,
    /// Readable when it has ended.
    pidfd: OwnedFd,
}

impl Started {
    fn new(command: &mut Command) -> io::Result<Self> {
        let mut child = command.spawn()?;
        match process::pidfd(&child) {
            Ok(pidfd) => Ok(Self { child, pidfd }),
            Err(e) => {
                discard(&mut child);
                Err(e)
            }
        }
    }

    fn discard(&mut self) {
        discard(&mut self.child);
    }
}

/// Ends a process that nothing would tell the end of.
fn discard(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Somebody on the control socket.
struct Client {
    channel: Channel<Answer, Request>,
    uid: u32,
}

/// A program that does one thing and ends.
struct Helper {
    process: Started,
    what: String,
    report: Option<Report>,
}

/// What the seat wants to hear when a helper is done, by whether it has
/// worked.
type Report = fn(bool) -> Event;

/// What the poller has seen. In the order in which it is dealt with, see
/// [`Event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    ActiveVt,
    Worker(WorkerId),
    Greeter(WorkerId),
    Process(WorkerId),
    /// What a worker has started, and left behind.
    Program(WorkerId),
    Helper(u32),
    Signals,
    Listener,
    Client(ClientId),
}

impl Source {
    fn number(self) -> u64 {
        match self {
            Self::Signals => 0,
            Self::ActiveVt => 1,
            Self::Greeter(id) => u64::from(id) << 8 | 2,
            Self::Worker(id) => u64::from(id) << 8 | 3,
            Self::Process(id) => u64::from(id) << 8 | 4,
            Self::Helper(id) => u64::from(id) << 8 | 5,
            Self::Program(id) => u64::from(id) << 8 | 6,
            Self::Listener => 7,
            Self::Client(id) => u64::from(id) << 8 | 8,
        }
    }

    fn from_number(number: u64) -> Option<Self> {
        let id = u32::try_from(number >> 8).ok()?;
        Some(match number & 0xff {
            0 => Self::Signals,
            1 => Self::ActiveVt,
            2 => Self::Greeter(id),
            3 => Self::Worker(id),
            4 => Self::Process(id),
            5 => Self::Helper(id),
            6 => Self::Program(id),
            7 => Self::Listener,
            8 => Self::Client(id),
            _ => return None,
        })
    }
}

impl Daemon {
    fn new(vt: u32, text: bool) -> io::Result<Self> {
        let (release, acquire) = signals::for_vt();
        let wanted = [signals::TERMINATE, signals::INTERRUPT, signals::HANG_UP, release, acquire];
        let signals = Signals::block(&wanted).during("blocking signals")?;
        let console = Vt::console()?;
        let active = ActiveVt::open().during("watching the VTs")?;
        let poller = Poller::new()?;
        poller.add(&signals, Interest::Read, Source::Signals.number())?;
        poller.add(&active, Interest::Change, Source::ActiveVt.number())?;
        // The first look also arms the poller for the next change.
        let front = active.get()?;
        log!("login screen on VT {vt}, VT {front} is in front");
        let rules = read_rules();
        let remembered = State::load(Path::new(state::FILE));
        let start = Start { vt, front, text, at_boot: is_first_start(), splash: vt == FIRST_VT };
        let seat = Seat::new(start, rules, remembered, Instant::now());
        let listener = listen(&poller).inspect_err(|e| log!("listening at {}: {e}", control::SOCKET)).ok();
        Ok(Self {
            seat,
            console,
            active,
            front,
            signals,
            poller,
            workers: BTreeMap::new(),
            programs: BTreeMap::new(),
            stray_greeter: None,
            greeter: None,
            vt,
            held: None,
            helpers: BTreeMap::new(),
            last_helper: 0,
            listener,
            clients: BTreeMap::new(),
            last_client: 0,
            outcome: None,
        })
    }

    /// Goes on with what the daemon before this one has left with systemd.
    fn take_back(&mut self) -> io::Result<()> {
        for (name, fd) in service::take_kept() {
            let vt = name.strip_prefix(DESKTOP).and_then(|vt| vt.parse().ok());
            let kept = match (name.as_str(), vt) {
                (SESSION, _) => Kept::Session,
                (GREETER, _) => Kept::Greeter,
                (_, Some(vt)) => Kept::Desktop { vt },
                _ => {
                    log!("not knowing what to do with {name:?}, which systemd has kept");
                    service::forget(&name);
                    continue;
                }
            };
            log!("taking back: {name}");
            let id = self.seat.take_back(kept);
            if let Kept::Desktop { .. } = kept {
                self.poller.add(&fd, Interest::Read, Source::Program(id).number())?;
                self.programs.insert(id, fd);
            } else {
                let channel: Channel<ToWorker, FromWorker> = Socket::from(fd).into();
                self.poller.add(&channel, Interest::Read, Source::Worker(id).number())?;
                self.workers.insert(id, Worker { process: None, id: None, channel: Some(channel) });
            }
        }
        Ok(())
    }

    fn run(&mut self) -> io::Result<()> {
        loop {
            if let Some(outcome) = self.outcome.take() {
                return outcome;
            }
            let ready = self.poller.wait(self.seat.deadline())?;
            let mut sources: Vec<Source> = ready.into_iter().filter_map(Source::from_number).collect();
            sources.sort_unstable();
            for source in sources {
                match source {
                    Source::ActiveVt => self.look_at_front()?,
                    Source::Worker(id) => self.hear_worker(id)?,
                    Source::Greeter(id) => self.hear_greeter(id)?,
                    Source::Process(id) => self.on_process(id)?,
                    Source::Program(id) => self.on_program(id)?,
                    Source::Helper(id) => self.on_helper(id)?,
                    Source::Signals => self.on_signal()?,
                    Source::Listener => self.accept()?,
                    Source::Client(id) => self.hear_client(id)?,
                }
            }
            self.tell(Event::Time)?;
        }
    }

    // The seat

    /// Tells the seat what has happened, and does what it wants done.
    fn tell(&mut self, event: Event) -> io::Result<()> {
        let mut answers = Vec::new();
        for action in self.seat.on(event, Instant::now()) {
            answers.extend(self.perform(action)?);
        }
        answers.into_iter().try_for_each(|answer| self.tell(answer))
    }

    fn perform(&mut self, action: Action) -> io::Result<Option<Event>> {
        match action {
            Action::HoldVt => {
                if let Err(e) = self.hold_vt() {
                    log!("taking VT {}: {e}", self.vt);
                }
            }
            Action::HoldSplash => return Ok(self.ask_splash(&["deactivate"], Event::SplashHeld)),
            Action::GiveSplash => {
                for (message, file) in splash::frames() {
                    self.tell_greeter_with(&message, Some(file.as_fd()));
                }
            }
            Action::EndSplash { is_covered } => {
                let args: &[&str] = if is_covered { &["quit", "--retain-splash"] } else { &["quit"] };
                return Ok(self.ask_splash(args, |_| Event::SplashEnded));
            }
            Action::KillSplash => {
                let ended: Report = |_| Event::SplashEnded;
                let args = ["kill", "--signal=KILL", "plymouth-start.service"];
                if !self.run_helper(SYSTEMCTL, &args, Some(ended)) {
                    return Ok(Some(Event::SplashEnded));
                }
            }
            Action::StartGreeter(id, kind) => {
                if let Err(e) = self.start_greeter(id, kind) {
                    return Ok(Some(Event::Gone(id, e.to_string())));
                }
            }
            Action::StartLogin { worker, attempt: Some(attempt), login } => {
                let start = || -> io::Result<Socket> {
                    let (worker_end, greeter_end) = Socket::pair()?;
                    self.start_worker(worker, Job::Login(login), Some(worker_end))?;
                    Ok(greeter_end)
                };
                match { start }() {
                    Ok(socket) => self.tell_greeter(&ToGreeter::Conversation { attempt }, Some(socket)),
                    Err(e) => return Ok(Some(Event::Gone(worker, e.to_string()))),
                }
            }
            Action::StartLogin { worker, attempt: None, login } => {
                if let Err(e) = self.start_worker(worker, Job::Autologin(login), None) {
                    return Ok(Some(Event::Gone(worker, e.to_string())));
                }
            }
            Action::StartMethod { worker, attempt, method, login } => {
                let start = || -> io::Result<Socket> {
                    let (worker_end, greeter_end) = Socket::pair()?;
                    self.start_worker(worker, Job::Beside { method, login }, Some(worker_end))?;
                    Ok(greeter_end)
                };
                match { start }() {
                    Ok(socket) => self.tell_greeter(&ToGreeter::Beside { attempt }, Some(socket)),
                    Err(e) => return Ok(Some(Event::Gone(worker, e.to_string()))),
                }
            }
            Action::TellGreeter(message) => self.tell_greeter(&message, None),
            Action::TellWorker(id, message) => self.tell_worker(id, &message),
            Action::Kill(id) => {
                let process = self.workers.get_mut(&id).and_then(|worker| worker.process.as_mut());
                if let Some(Started { child, .. }) = process
                    && let Err(e) = child.kill()
                {
                    log!("killing worker {}: {e}", child.id());
                }
            }
            Action::Keep(id) => {
                let is_greeter = self.greeter.as_ref().is_some_and(|(greeter, _)| *greeter == id);
                if let Some(channel) = self.workers.get(&id).and_then(|worker| worker.channel.as_ref()) {
                    service::keep_socket(if is_greeter { GREETER } else { SESSION }, channel.as_fd());
                }
            }
            Action::KeepDesktop(id, vt) => {
                let Some(program) = self.programs.get(&id) else { return Ok(Some(Event::DesktopGone(id))) };
                self.poller.add(program, Interest::Read, Source::Program(id).number())?;
                service::keep_pidfd(&format!("{DESKTOP}{vt}"), program.as_fd());
            }
            Action::FindVt(id) => {
                return Ok(Some(Event::Vt(id, self.console.find_free().map_err(|e| e.to_string()))));
            }
            Action::Activate(vt) => {
                // The seat asks again if need be.
                if let Err(e) = self.console.activate(vt) {
                    log!("asking for VT {vt}: {e}");
                }
                // It may have been in front all along.
                let before = std::mem::replace(&mut self.front, self.active.get()?);
                if self.front == vt || self.front != before {
                    return Ok(Some(Event::Front(self.front)));
                }
            }
            Action::DescribeVt(vt) => log!("{}; in front: {}", describe_vt(vt), describe_vt(self.front)),
            Action::Unlock(session) => {
                self.run_helper("/usr/bin/loginctl", &["unlock-session", &session], None);
            }
            Action::Save(state) => {
                if let Err(e) = state.save(Path::new(state::FILE)) {
                    log!("writing {}: {e}", state::FILE);
                }
            }
            Action::Power(action) => {
                let verb = match action {
                    PowerAction::Suspend => "suspend",
                    PowerAction::Hibernate => "hibernate",
                    PowerAction::Restart => "reboot",
                    PowerAction::PowerOff => "poweroff",
                };
                self.run_helper(SYSTEMCTL, &[verb], None);
            }
            Action::ReadRules => return Ok(Some(Event::Rules(read_rules()))),
            Action::Answer(client, answer) => self.answer(client, &answer),
            Action::Report { client, status, workers } => {
                let status = self.add_processes(status, &workers);
                self.answer(client, &Answer::Status(status));
            }
            Action::Log(line) => log!("{line}"),
            Action::Exit => self.outcome = Some(Ok(())),
            Action::GiveUp(why) => self.outcome = Some(Err(io::Error::other(why))),
        }
        Ok(None)
    }

    /// Reads which VT is in front, which also arms the poller again. Done
    /// before anything else is told: what a session's end leads to depends
    /// on who sees it.
    fn look_at_front(&mut self) -> io::Result<()> {
        let front = self.active.get()?;
        if front != self.front {
            self.front = front;
            self.tell(Event::Front(front))?;
        }
        Ok(())
    }

    fn on_signal(&mut self) -> io::Result<()> {
        while let Some(signal) = self.signals.next(Some(Instant::now()))? {
            match signal {
                signals::HANG_UP => {
                    log!("reading the configuration again");
                    self.tell(Event::Rules(read_rules()))?;
                }
                signals::TERMINATE | signals::INTERRUPT => {
                    log!("stopping on signal {signal}; sessions go on");
                    self.tell(Event::Stop)?;
                }
                // The kernel's questions.
                _ => self.held.iter().for_each(|vt| ownership::answer(vt, signal)),
            }
        }
        Ok(())
    }

    // The login screen

    /// Takes its VT, until logind does that for the next one. Opened anew
    /// each time: the end of a login screen hangs up every descriptor.
    fn hold_vt(&mut self) -> io::Result<()> {
        let vt = Vt::open(self.vt)?;
        ownership::take(&vt)?;
        self.held = Some(vt);
        Ok(())
    }

    /// Leaves a console that can be seen, for whatever comes after this
    /// daemon. A login screen that is still there has the VT itself.
    fn let_go(&mut self) {
        if self.greeter.is_none() && self.held.take().is_some() {
            match Vt::open(self.vt) {
                Ok(vt) => ownership::give_back(&vt),
                Err(e) => log!("{e}"),
            }
        }
    }

    fn start_greeter(&mut self, id: WorkerId, kind: GreeterKind) -> io::Result<()> {
        let (ours, theirs) = Socket::pair()?;
        let channel: Channel<ToGreeter, FromGreeter> = ours.into();
        self.start_worker(id, Job::Greeter { vt: self.vt, kind }, Some(theirs))?;
        self.poller.add(&channel, Interest::Read, Source::Greeter(id).number())?;
        self.greeter = Some((id, channel));
        Ok(())
    }

    /// Without a login screen, or with one that does not listen, things go
    /// on: nothing here depends on it.
    fn tell_greeter(&self, message: &ToGreeter, socket: Option<Socket>) {
        self.tell_greeter_with(message, socket.as_ref().map(AsFd::as_fd));
    }

    /// The same with any descriptor, such as a file.
    fn tell_greeter_with(&self, message: &ToGreeter, descriptor: Option<BorrowedFd<'_>>) {
        if let Some((_, channel)) = &self.greeter
            && let Err(e) = channel.send_with(message, descriptor)
        {
            log!("telling the login screen: {e}");
        }
    }

    fn hear_greeter(&mut self, id: WorkerId) -> io::Result<()> {
        // The poller reports what is left.
        for _ in 0..MOST_MESSAGES {
            let Some((_, channel)) = self.greeter.as_ref().filter(|(greeter, _)| *greeter == id) else { return Ok(()) };
            let message = match channel.try_receive() {
                Ok(Received::Message(message, _)) => message,
                Ok(Received::Nothing) => return Ok(()),
                // Its worker reports the end.
                Ok(Received::Closed) => return self.poller.remove(channel),
                Err(e) => {
                    log!("the login screen sent nonsense and has to go: {e}");
                    self.poller.remove(channel)?;
                    if let Some(Started { child, .. }) = self.workers.get(&id).and_then(|w| w.process.as_ref()) {
                        process::terminate(child)?;
                    }
                    return Ok(());
                }
            };
            // A worker reports a wrong password here before the login screen
            // hears of it. If this asks for the next attempt, that report
            // has arrived, and the delay in it applies.
            let workers: Vec<WorkerId> = self.workers.keys().copied().collect();
            workers.into_iter().try_for_each(|id| self.hear_worker(id))?;
            self.tell(Event::Greeter(id, message))?;
        }
        Ok(())
    }

    // Workers

    fn start_worker(&mut self, id: WorkerId, job: Job, socket: Option<Socket>) -> io::Result<()> {
        let (ours, theirs) = Socket::pair()?;
        let mut command = Command::new(process::THIS_PROGRAM);
        command.arg0("mrrpd").arg("worker").stdin(Stdio::null());
        service::hide_from(&mut command);
        process::pass_socket(&mut command, theirs)?;
        let mut process = Started::new(&mut command).during("starting a worker")?;
        drop(command);
        let channel: Channel<ToWorker, FromWorker> = ours.into();
        let set_up = || -> io::Result<()> {
            let start = ToWorker::Start { version: VERSION, job };
            channel.send_with(&start, socket.as_ref().map(AsFd::as_fd))?;
            self.poller.add(&channel, Interest::Read, Source::Worker(id).number())?;
            self.poller.add(&process.pidfd, Interest::Read, Source::Process(id).number())
        };
        if let Err(e) = set_up() {
            process.discard();
            return Err(e);
        }
        let process_id = Some(process.child.id());
        self.workers.insert(id, Worker { process: Some(process), id: process_id, channel: Some(channel) });
        Ok(())
    }

    fn tell_worker(&self, id: WorkerId, message: &ToWorker) {
        if let Some(channel) = self.workers.get(&id).and_then(|worker| worker.channel.as_ref())
            && let Err(e) = channel.send(message)
        {
            // If it is gone, its pidfd says so.
            log!("telling a worker: {e}");
        }
    }

    fn hear_worker(&mut self, id: WorkerId) -> io::Result<()> {
        loop {
            let Some(worker) = self.workers.get_mut(&id) else { return Ok(()) };
            let Some(channel) = &worker.channel else { return Ok(()) };
            match channel.try_receive() {
                Ok(Received::Message(message, program)) => {
                    if let FromWorker::Here(here) = &message {
                        worker.id = Some(here.process);
                    }
                    if let Some(program) = program {
                        self.programs.insert(id, program);
                    }
                    self.look_at_front()?;
                    self.tell(Event::Worker(id, message))?;
                }
                Ok(Received::Nothing) => return Ok(()),
                closed => {
                    if let Err(e) = closed {
                        log!("a worker sent nonsense: {e}");
                    }
                    self.poller.remove(channel)?;
                    worker.channel = None;
                    // There is no other sign from one that is nobody's child.
                    let is_gone = worker.process.is_none();
                    return if is_gone { self.on_worker_gone(id, "it has hung up".to_owned()) } else { Ok(()) };
                }
            }
        }
    }

    /// A process has ended: reap it at once. The kernel would go on asking a
    /// zombie before it switches away from its VT.
    fn on_process(&mut self, id: WorkerId) -> io::Result<()> {
        let process = self.workers.get_mut(&id).and_then(|worker| worker.process.as_mut());
        let Some(Started { child, pidfd }) = process else { return Ok(()) };
        let Some(status) = child.try_wait()? else { return Ok(()) };
        self.poller.remove(&*pidfd)?;
        // What it said before it ended.
        self.hear_worker(id)?;
        self.on_worker_gone(id, Ending(status).to_string())
    }

    fn on_worker_gone(&mut self, id: WorkerId, how: String) -> io::Result<()> {
        let Some(worker) = self.workers.remove(&id) else { return Ok(()) };
        if let Some(channel) = &worker.channel {
            self.poller.remove(channel)?;
        }
        if self.greeter.take_if(|(greeter, _)| *greeter == id).is_some()
            && let Some(program) = self.programs.get(&id).filter(|program| process::id_of(program).is_some())
        {
            log!("the login screen has lost its worker, killing it: {how}");
            self.poller.add(program, Interest::Read, Source::Program(id).number())?;
            process::kill(program)?;
            self.stray_greeter = Some((id, how));
            return Ok(());
        }
        self.say_gone(id, how)
    }

    /// The seat decides whether a desktop is left that has to be watched.
    fn say_gone(&mut self, id: WorkerId, how: String) -> io::Result<()> {
        self.look_at_front()?;
        self.tell(Event::Gone(id, how))?;
        if !self.seat.has_desktop(id) {
            self.programs.remove(&id);
        }
        Ok(())
    }

    /// A program has ended whose worker had ended before.
    fn on_program(&mut self, id: WorkerId) -> io::Result<()> {
        let Some(program) = self.programs.remove(&id) else { return Ok(()) };
        self.poller.remove(&program)?;
        if let Some((_, how)) = self.stray_greeter.take_if(|(greeter, _)| *greeter == id) {
            return self.say_gone(id, how);
        }
        self.look_at_front()?;
        self.tell(Event::DesktopGone(id))
    }

    // The control socket

    /// One at a time, so that nobody can keep the daemon busy with it. The
    /// next one is there when it looks again.
    fn accept(&mut self) -> io::Result<()> {
        let Some(listener) = &self.listener else { return Ok(()) };
        let (socket, uid) = match listener.accept() {
            Ok(Some(client)) => client,
            Ok(None) => return Ok(()),
            // It would say so again and again.
            Err(e) => {
                log!("not listening at {} any more: {e}", control::SOCKET);
                self.listener = None;
                return Ok(());
            }
        };
        if self.clients.len() >= MOST_CLIENTS {
            self.clients.pop_first();
        }
        self.last_client = self.last_client.wrapping_add(1);
        let channel: Channel<Answer, Request> = socket.into();
        self.poller.add(&channel, Interest::Read, Source::Client(self.last_client).number())?;
        self.clients.insert(self.last_client, Client { channel, uid });
        Ok(())
    }

    /// Everybody gets one answer.
    fn hear_client(&mut self, id: ClientId) -> io::Result<()> {
        let Some(Client { channel, uid }) = self.clients.get(&id) else { return Ok(()) };
        let uid = *uid;
        match channel.try_receive() {
            Ok(Received::Nothing) => return Ok(()),
            Ok(Received::Message(request, _)) => {
                self.look_at_front()?;
                let (uid, request) = match request {
                    Request::LoginScreenFor { uid: other } if other != 0 && is_front_end(uid) => {
                        (other, Request::Switch(None))
                    }
                    request => (uid, request),
                };
                self.tell(Event::Request(id, uid, request))?;
            }
            Ok(Received::Closed) => {}
            Err(e) => {
                log!("user {uid} asks for something that this version does not know: {e}");
                self.answer(id, &Answer::Refused("this version of mrrpd does not know that request".to_owned()));
            }
        }
        // Closing it also takes it out of the poller.
        self.clients.remove(&id);
        Ok(())
    }

    fn answer(&self, id: ClientId, answer: &Answer) {
        let Some(Client { channel, uid }) = self.clients.get(&id) else { return };
        if let Err(e) = channel.send(answer) {
            log!("answering user {uid}: {e}");
        }
    }

    fn add_processes(&self, mut status: Status, workers: &[(Role, WorkerId)]) -> Status {
        let of_workers = workers.iter().filter_map(|&(role, worker)| {
            let id = match role {
                Role::Greeter => process::id_of(self.programs.get(&worker)?),
                _ => self.workers.get(&worker)?.id,
            };
            Some((role, id?))
        });
        let all = std::iter::once((Role::Daemon, std::process::id())).chain(of_workers);
        // One that is gone by now is left out.
        let measure = |(role, id)| Some(control::Process { role, id, memory: process::memory_of(id).ok()? });
        status.processes = all.filter_map(measure).collect();
        status
    }

    // Helpers

    /// Tells the boot splash something. If it cannot be told, the answer is
    /// there at once.
    fn ask_splash(&mut self, args: &[&str], report: Report) -> Option<Event> {
        // Most computers have none.
        let is_told = Path::new(PLYMOUTH).exists() && self.run_helper(PLYMOUTH, args, Some(report));
        (!is_told).then(|| report(false))
    }

    /// Runs a program that does something for the daemon, without waiting.
    /// Returns whether it runs.
    fn run_helper(&mut self, program: &str, args: &[&str], report: Option<Report>) -> bool {
        let what = format!("{program} {}", args.join(" "));
        let start = || -> io::Result<Helper> {
            let mut command = Command::new(program);
            command.args(args).stdin(Stdio::null());
            service::hide_from(&mut command);
            process::reset_signals(&mut command);
            Ok(Helper { process: Started::new(&mut command)?, what: what.clone(), report })
        };
        let id = self.last_helper.wrapping_add(1);
        let started = start().and_then(|mut helper| {
            let added = self.poller.add(&helper.process.pidfd, Interest::Read, Source::Helper(id).number());
            added.inspect_err(|_| helper.process.discard()).map(|()| helper)
        });
        match started {
            Ok(helper) => {
                self.last_helper = id;
                self.helpers.insert(id, helper);
                true
            }
            Err(e) => {
                log!("running {what}: {e}");
                false
            }
        }
    }

    fn on_helper(&mut self, id: u32) -> io::Result<()> {
        let Some(helper) = self.helpers.get_mut(&id) else { return Ok(()) };
        let Some(status) = helper.process.child.try_wait()? else { return Ok(()) };
        let report = helper.report;
        // Without a boot splash, there is nobody to tell anything.
        if !status.success() && report.is_none() {
            log!("{}: {}", helper.what, Ending(status));
        }
        self.poller.remove(&helper.process.pidfd)?;
        self.helpers.remove(&id);
        report.map_or(Ok(()), |report| self.tell(report(status.success())))
    }
}

fn listen(poller: &Poller) -> io::Result<Listener> {
    let path = Path::new(control::SOCKET);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let listener = Listener::bind(path)?;
    poller.add(&listener, Interest::Read, Source::Listener.number())?;
    Ok(listener)
}

/// Whether this is the user that `mrrp-dbus` runs as. What that says about who
/// asks is believed, but it can ask for no more than the login screen, and
/// not in the name of root.
fn is_front_end(uid: u32) -> bool {
    let owner = fs::symlink_metadata(control::FRONT_END).ok().filter(fs::Metadata::is_dir).map(|folder| folder.uid());
    uid != 0 && owner == Some(uid)
}

/// Reads the configuration and keeps the little of it that the daemon needs.
fn read_rules() -> Rules {
    let (config, problems) = Config::load();
    for problem in &problems {
        log!("{}", problem.in_full());
    }
    let rules = Rules::from(&config);
    drop((config, problems));
    process::release_memory();
    rules
}

/// Whether this is the first daemon since the computer was started. If that
/// cannot be found out, it is not: somebody may have logged out on purpose.
fn is_first_start() -> bool {
    let note = || {
        if let Some(folder) = Path::new(STARTED).parent() {
            fs::create_dir_all(folder)?;
        }
        OpenOptions::new().write(true).create_new(true).open(STARTED)
    };
    match note() {
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => {
            log!("creating {STARTED}: {e}");
            false
        }
    }
}

/// The state of a VT, for the journal.
fn describe_vt(number: u32) -> String {
    match Vt::open(number) {
        Ok(vt) => format!("VT {number} display {:?}, switches by itself {:?}", vt.display(), vt.switches_by_itself()),
        Err(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_survive_the_poller() {
        for source in [
            Source::Signals,
            Source::ActiveVt,
            Source::Greeter(1),
            Source::Worker(WorkerId::MAX),
            Source::Process(300),
            Source::Helper(7),
            Source::Program(2),
            Source::Listener,
            Source::Client(ClientId::MAX),
        ] {
            assert_eq!(Source::from_number(source.number()), Some(source));
        }
        assert_eq!(Source::from_number(255), None);
    }

    #[test]
    fn workers_are_heard_before_the_login_screen_and_before_they_are_buried() {
        let mut sources =
            [Source::Signals, Source::Process(1), Source::Greeter(1), Source::Worker(2), Source::ActiveVt];
        sources.sort_unstable();
        let order = [Source::ActiveVt, Source::Worker(2), Source::Greeter(1), Source::Process(1), Source::Signals];
        assert_eq!(sources, order);
    }
}
