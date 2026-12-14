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
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use mrrp_core::config::{Config, PowerAction};
use mrrp_core::message::{FromGreeter, FromWorker, GreeterKind, Job, ToGreeter, ToWorker, VERSION};
use mrrp_core::seat::{Action, Event, Rules, Seat, Start, WorkerId};
use mrrp_core::state::{self, State};
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending};
use mrrp_sys::signals::{self, Signals};
use mrrp_sys::socket::Socket;
use mrrp_sys::vt::{ActiveVt, Vt};
use mrrp_sys::{During, log};

use crate::ownership;

/// Says that the daemon has been started since the computer was, also after
/// a crash or an update.
const STARTED: &str = "/run/mrrp/started";

/// Talks to the boot splash, if there is one.
const PLYMOUTH: &str = "/usr/bin/plymouth";

/// Ends the boot splash if it hangs, and the computer's day.
const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// The boot splash uses this VT.
const FIRST_VT: u32 = 1;

/// With `text`, the login screen is never the graphical one.
pub fn run(vt: u32, text: bool) -> io::Result<()> {
    let mut daemon = Daemon::new(vt, text)?;
    daemon.tell(Event::Time)?;
    tell_systemd("READY=1");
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
    /// The login screen, by the worker that runs it.
    greeter: Option<(WorkerId, Channel<ToGreeter, FromGreeter>)>,
    /// The login screen's VT.
    vt: u32,
    /// The same. The kernel asks the daemon about it whenever no login screen
    /// has it.
    held: Option<Vt>,
    helpers: BTreeMap<u32, Helper>,
    last_helper: u32,
    /// Set when the seat wants to end.
    outcome: Option<io::Result<()>>,
}

struct Worker {
    process: Child,
    /// Readable when the process has ended.
    pidfd: OwnedFd,
    /// Gone when the worker has closed its end.
    channel: Option<Channel<ToWorker, FromWorker>>,
}

/// A program that does one thing and ends.
struct Helper {
    process: Child,
    pidfd: OwnedFd,
    what: String,
    answer: Option<Answer>,
}

/// What the seat wants to hear when a helper is done, by whether it has
/// worked.
type Answer = fn(bool) -> Event;

/// What the poller has seen. In the order in which it is dealt with, see
/// [`Event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    ActiveVt,
    Worker(WorkerId),
    Greeter(WorkerId),
    Process(WorkerId),
    Helper(u32),
    Signals,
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
        Ok(Self {
            seat,
            console,
            active,
            front,
            signals,
            poller,
            workers: BTreeMap::new(),
            greeter: None,
            vt,
            held: None,
            helpers: BTreeMap::new(),
            last_helper: 0,
            outcome: None,
        })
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
                    Source::Helper(id) => self.on_helper(id)?,
                    Source::Signals => self.on_signal()?,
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
            Action::EndSplash { is_covered } => {
                let args: &[&str] = if is_covered { &["quit", "--retain-splash"] } else { &["quit"] };
                return Ok(self.ask_splash(args, |_| Event::SplashEnded));
            }
            Action::KillSplash => {
                let ended: Answer = |_| Event::SplashEnded;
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
            Action::TellGreeter(message) => self.tell_greeter(&message, None),
            Action::TellWorker(id, message) => self.tell_worker(id, &message),
            Action::Kill(id) => {
                if let Some(worker) = self.workers.get_mut(&id)
                    && let Err(e) = worker.process.kill()
                {
                    log!("killing worker {}: {e}", worker.process.id());
                }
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
        if let Some((_, channel)) = &self.greeter
            && let Err(e) = channel.send_with(message, socket.as_ref().map(AsFd::as_fd))
        {
            log!("telling the login screen: {e}");
        }
    }

    fn hear_greeter(&mut self, id: WorkerId) -> io::Result<()> {
        loop {
            let Some((_, channel)) = self.greeter.as_ref().filter(|(greeter, _)| *greeter == id) else { return Ok(()) };
            let message = match channel.try_receive() {
                Ok(Received::Message(message, _)) => message,
                Ok(Received::Nothing) => return Ok(()),
                // Its worker reports the end.
                Ok(Received::Closed) => return self.poller.remove(channel),
                Err(e) => {
                    log!("the login screen sent nonsense and has to go: {e}");
                    self.poller.remove(channel)?;
                    if let Some(worker) = self.workers.get(&id) {
                        process::terminate(&worker.process)?;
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
    }

    // Workers

    fn start_worker(&mut self, id: WorkerId, job: Job, socket: Option<Socket>) -> io::Result<()> {
        let (ours, theirs) = Socket::pair()?;
        let mut command = Command::new(process::THIS_PROGRAM);
        command.arg0("mrrpd").arg("worker").stdin(Stdio::null());
        command.env_remove("NOTIFY_SOCKET");
        process::pass_socket(&mut command, theirs)?;
        let process = command.spawn().during("starting a worker")?;
        drop(command);
        let pidfd = process::pidfd(&process)?;
        let channel: Channel<ToWorker, FromWorker> = ours.into();
        channel.send_with(&ToWorker::Start { version: VERSION, job }, socket.as_ref().map(AsFd::as_fd))?;

        self.poller.add(&channel, Interest::Read, Source::Worker(id).number())?;
        self.poller.add(&pidfd, Interest::Read, Source::Process(id).number())?;
        self.workers.insert(id, Worker { process, pidfd, channel: Some(channel) });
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
                Ok(Received::Message(message, _)) => {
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
                    return Ok(());
                }
            }
        }
    }

    /// A process has ended: reap it at once. The kernel would go on asking a
    /// zombie before it switches away from its VT.
    fn on_process(&mut self, id: WorkerId) -> io::Result<()> {
        let Some(worker) = self.workers.get_mut(&id) else { return Ok(()) };
        let Some(status) = worker.process.try_wait()? else { return Ok(()) };
        // What it said before it ended.
        self.hear_worker(id)?;
        let Some(worker) = self.workers.remove(&id) else { return Ok(()) };
        if let Some(channel) = &worker.channel {
            self.poller.remove(channel)?;
        }
        self.poller.remove(&worker.pidfd)?;
        self.greeter.take_if(|(greeter, _)| *greeter == id);
        self.look_at_front()?;
        self.tell(Event::Gone(id, Ending(status).to_string()))
    }

    // Helpers

    /// Tells the boot splash something. If it cannot be told, the answer is
    /// there at once.
    fn ask_splash(&mut self, args: &[&str], answer: Answer) -> Option<Event> {
        // Most computers have none.
        let is_told = Path::new(PLYMOUTH).exists() && self.run_helper(PLYMOUTH, args, Some(answer));
        (!is_told).then(|| answer(false))
    }

    /// Runs a program that does something for the daemon, without waiting.
    /// Returns whether it runs.
    fn run_helper(&mut self, program: &str, args: &[&str], answer: Option<Answer>) -> bool {
        let what = format!("{program} {}", args.join(" "));
        let start = || -> io::Result<Helper> {
            let mut command = Command::new(program);
            command.args(args).stdin(Stdio::null()).env_remove("NOTIFY_SOCKET");
            process::reset_signals(&mut command);
            let process = command.spawn()?;
            let pidfd = process::pidfd(&process)?;
            Ok(Helper { process, pidfd, what: what.clone(), answer })
        };
        let id = self.last_helper.wrapping_add(1);
        let started = start().and_then(|helper| {
            self.poller.add(&helper.pidfd, Interest::Read, Source::Helper(id).number())?;
            Ok(helper)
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
        let Some(status) = helper.process.try_wait()? else { return Ok(()) };
        let answer = helper.answer;
        // Without a boot splash, there is nobody to tell anything.
        if !status.success() && answer.is_none() {
            log!("{}: {}", helper.what, Ending(status));
        }
        self.poller.remove(&helper.pidfd)?;
        self.helpers.remove(&id);
        answer.map_or(Ok(()), |answer| self.tell(answer(status.success())))
    }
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
        for source in [
            Source::Signals,
            Source::ActiveVt,
            Source::Greeter(1),
            Source::Worker(WorkerId::MAX),
            Source::Process(300),
            Source::Helper(7),
        ] {
            assert_eq!(Source::from_number(source.number()), Some(source));
        }
        assert_eq!(Source::from_number(9), None);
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
