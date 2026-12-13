//! `mrrpd worker`: one PAM transaction, one logind session, and the first
//! process in it. The order of the steps matters and is explained in
//! docs/DESIGN.md, "The session worker".

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_int};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use mrrp_core::config::{Config, Environment};
use mrrp_core::message::{Answer, FromWorker, GreeterKind, Job, Login, Prompt, Running, ToWorker, VERSION};
use mrrp_core::seat::SETTLING;
use mrrp_core::session::{self, DEFAULT_PATH, Kind, Locale, Session, SessionId};
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::pam::{self, Account, Question, Transaction};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending, Setup};
use mrrp_sys::signals::{self, Signals};
use mrrp_sys::socket::Socket;
use mrrp_sys::user::User;
use mrrp_sys::vt::{Display, Switching, Vt};
use mrrp_sys::{During, log};

/// The PAM services, each a file in `/etc/pam.d`.
const LOGIN_RULES: &str = "mrrp";
const AUTOLOGIN_RULES: &str = "mrrp-autologin";
const GREETER_RULES: &str = "mrrp-greeter";

/// Who the login screen runs as.
const GREETER_USER: &str = "mrrp";

/// The names of the two programs' output in the journal.
const SESSION_LOG: &str = "mrrp-session";
const GREETER_LOG: &str = "mrrp-greeter";

/// Builds the session's environment.
const LAUNCHER: &str = "mrrp-exec";

/// Draws the login screen.
const GRAPHICAL_GREETER: &str = "mrrp-greeter";

/// A program that is installed next to this one. If this one's file has been
/// replaced, that is where the new ones are, too.
fn neighbour(name: &str) -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(name))
}

/// How often a VT that logind resets at the same time is looked at.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// The longest line of a session's log that is shown, in bytes.
const LOG_LINE: usize = 300;

pub fn run() -> io::Result<()> {
    let daemon = Channel::from(process::inherited_socket()?);
    process::forbid_core_dumps().during("forbidding core dumps")?;
    let (release, acquire) = signals::for_vt();
    let wanted = [signals::CHILD, signals::TERMINATE, signals::HANG_UP, release, acquire];
    let signals = Signals::block(&wanted).during("blocking signals")?;
    signals::reset_in_children().during("preparing for children")?;

    let Some((ToWorker::Start { version, job }, socket)) = daemon.receive()? else {
        return Err(io::Error::other("the first message is not an order to start"));
    };
    if version != VERSION {
        return Err(io::Error::other(format!("the daemon speaks version {version}, this is version {VERSION}")));
    }
    let mut worker = Worker::new(daemon, signals, release, acquire)?;
    match (job, socket.map(Socket::from)) {
        (Job::Login(login), Some(socket)) => worker.login(&login, Some(socket.into())),
        (Job::Autologin(login), None) => worker.login(&login, None),
        (Job::Greeter { vt, kind }, Some(socket)) => worker.greeter(vt, kind, socket),
        (job, _) => Err(io::Error::other(format!("the socket is missing, or one too many: {job:?}"))),
    }
}

/// What woke the worker.
#[derive(Debug, PartialEq, Eq)]
enum Wake {
    Daemon(ToWorker),
    /// The daemon is gone. Said once.
    DaemonGone,
    Signal(c_int),
    /// The deadline has come.
    Time,
}

struct Worker {
    daemon: Channel<FromWorker, ToWorker>,
    daemon_gone: bool,
    signals: Signals,
    /// The kernel's questions about this process's VT.
    release: c_int,
    acquire: c_int,
    poller: Poller,
}

/// What the poller knows the two descriptors by.
const DAEMON: u64 = 0;
const SIGNALS: u64 = 1;

/// How PAM's modules get their answers while there is a greeter to ask.
type Greeter = Rc<RefCell<Channel<Prompt, Answer>>>;

impl Worker {
    fn new(
        daemon: Channel<FromWorker, ToWorker>,
        signals: Signals,
        release: c_int,
        acquire: c_int,
    ) -> io::Result<Self> {
        let poller = Poller::new()?;
        poller.add(&daemon, Interest::Read, DAEMON)?;
        poller.add(&signals, Interest::Read, SIGNALS)?;
        Ok(Self { daemon, daemon_gone: false, signals, release, acquire, poller })
    }

    /// Runs a user's login, from the first question to the logout. Without a
    /// greeter there is nobody to ask.
    fn login(&mut self, login: &Login, greeter: Option<Channel<Prompt, Answer>>) -> io::Result<()> {
        let rules = if greeter.is_some() { LOGIN_RULES } else { AUTOLOGIN_RULES };
        // Before the password: it would be typed for nothing.
        let session = match find_session(login.session.as_ref()) {
            Ok(session) => session,
            Err(e) => return self.fail(e),
        };
        if !process::has_pam_rules(rules) {
            return self.fail(format!("/etc/pam.d/{rules} is missing"));
        }
        let greeter = greeter.map(|greeter| Rc::new(RefCell::new(greeter)));
        let converse = greeter.as_ref().map_or_else(|| Box::new(|_: Question<'_>| None) as _, ask_through);
        let mut pam = match Transaction::start(rules, Some(&login.user), converse) {
            Ok(pam) => pam,
            Err(e) => return self.fail(e.to_string()),
        };
        let user = match authenticate(&mut pam, login.allow_root, greeter.is_some()) {
            Ok(user) => user,
            Err(refusal) => return self.refuse(&pam, login, &refusal, greeter.as_deref()),
        };
        // The password is no longer needed, and neither is who typed it.
        pam.end_conversation();
        drop(greeter);

        let running = running_session(&user);
        self.tell(&FromWorker::Accepted { user: user.name.clone(), session: session.id.clone(), running });
        let vt = loop {
            match self.wait(None)? {
                Wake::Daemon(ToWorker::OpenSession { vt }) => break vt,
                Wake::Daemon(ToWorker::Release) | Wake::DaemonGone => return Ok(()),
                _ => {}
            }
        };
        let vt = match self.prepare_vt(vt) {
            Ok(vt) => vt,
            Err(e) => return self.fail(format!("preparing VT {vt}: {e}")),
        };
        let seat = Seat { vt: &vt, kind: "wayland", class: Some("user"), desktop: Some(session.id.name()) };
        if let Err(e) = open_session(&mut pam, &user, &seat) {
            put_back(&vt);
            return self.fail(e);
        }
        self.tell(&FromWorker::SessionOpen);
        if !self.wait_for_go(&vt)? {
            log!("the session is closed again, it never came to the front");
            self.close(pam, &vt);
            return Ok(());
        }

        let started = (Instant::now(), SystemTime::now());
        let how = match start_session(&session, login, &user, &mut pam, &vt) {
            Ok(mut child) => {
                log!("{} runs as process {} on VT {}", session.id, child.id(), vt.number());
                process::release_memory();
                self.wait_for_end(&mut child, Some(&vt))?
            }
            Err(e) => format!("{LAUNCHER} did not start: {e}"),
        };
        log!("the session has ended: {how}");
        // First of all, so that the daemon can bring the login screen back.
        self.tell(&FromWorker::Ended { how });
        let short = started.0.elapsed() < SETTLING;
        let vt = self.hold_vt(vt.number())?;
        self.wait_for_release(&vt)?;
        self.close(pam, &vt);
        // Last: it takes longer than anyone should wait for the login screen.
        if short {
            self.tell(&FromWorker::Log(last_lines(user.uid, started.1)));
        }
        Ok(())
    }

    /// Runs the login screen in a session of its own.
    fn greeter(&mut self, vt: u32, kind: GreeterKind, socket: Socket) -> io::Result<()> {
        if !process::has_pam_rules(GREETER_RULES) {
            return self.fail(format!("/etc/pam.d/{GREETER_RULES} is missing"));
        }
        let Some(user) = User::by_name(GREETER_USER).during("looking up the login screen's user")? else {
            return self.fail(format!("there is no user called {GREETER_USER}"));
        };
        let vt = match prepare_greeter_vt(vt, kind) {
            Ok(vt) => vt,
            Err(e) => return self.fail(format!("preparing VT {vt}: {e}")),
        };
        let mut pam = match Transaction::start(GREETER_RULES, Some(&user.name), Box::new(|_| None)) {
            Ok(pam) => pam,
            Err(e) => return self.fail(e.to_string()),
        };
        // No class: the variable would win over the one in the PAM file.
        if let Err(e) = open_session(&mut pam, &user, &Seat { vt: &vt, kind: "tty", class: None, desktop: None }) {
            return self.fail(e);
        }

        let mut command = match kind {
            GreeterKind::Graphical => Command::new(neighbour(GRAPHICAL_GREETER)?),
            GreeterKind::Text => {
                let mut command = Command::new(process::THIS_PROGRAM);
                command.arg0("mrrpd").arg("text-greeter");
                command
            }
        };
        command.stdin(vt.try_clone()?).stdout(vt.try_clone()?).stderr(Stdio::null());
        set_environment(&mut command, &mut pam, &user, None);
        // There is no other way to the devices, and no need to look for one.
        command.env("LIBSEAT_BACKEND", "logind");
        process::pass_socket(&mut command, socket)?;
        let setup = Setup { user: &user, allow_root: false, terminal: &vt, log_name: GREETER_LOG, output_too: false };
        let how = match process::spawn_as(command, setup) {
            // Without this process's copy of the socket the daemon sees
            // when the greeter is gone. It went with the command.
            Ok(mut child) => self.wait_for_end(&mut child, None)?,
            Err(e) => format!("it did not start: {e}"),
        };
        self.tell(&FromWorker::Ended { how });
        if let Err(e) = pam.close_session() {
            log!("closing the login screen's session: {e}");
        }
        Ok(())
    }

    /// Reports a refused login: to the daemon first, which then already
    /// knows about the delay when the greeter asks for another attempt.
    fn refuse(
        &self,
        pam: &Transaction,
        login: &Login,
        refusal: &Refusal,
        greeter: Option<&RefCell<Channel<Prompt, Answer>>>,
    ) -> io::Result<()> {
        let Some(greeter) = greeter else {
            let why = match refusal {
                Refusal::Wrong => "PAM refuses it",
                Refusal::Because(reason) => reason,
            };
            return self.fail(format!("{} was not logged in automatically: {why}", login.user));
        };
        let retry_after_ms = u32::try_from(pam.fail_delay().as_millis()).unwrap_or(u32::MAX);
        self.tell(&FromWorker::Denied { retry_after_ms });
        let greeter = greeter.borrow();
        if let Refusal::Because(reason) = refusal {
            let _ = greeter.send(&Prompt::Error(reason.clone()));
        }
        let _ = greeter.send(&Prompt::Denied { retry_after_ms });
        Ok(())
    }

    /// Ends the attempt because of something other than the password.
    fn fail(&self, reason: String) -> io::Result<()> {
        log!("{reason}");
        self.tell(&FromWorker::Failed { reason });
        Ok(())
    }

    /// A daemon that is gone, or restarts, is no reason to end a session.
    fn tell(&self, message: &FromWorker) {
        if let Err(e) = self.daemon.send(message)
            && !self.daemon_gone
        {
            log!("telling the daemon: {e}");
        }
    }

    /// Takes a VT for a graphical session. Nothing is ever drawn on it as
    /// text, and the kernel asks this process before switching away.
    fn prepare_vt(&self, number: u32) -> io::Result<Vt> {
        let vt = Vt::open(number)?;
        vt.blank()?;
        self.own(&vt)?;
        Ok(vt)
    }

    fn own(&self, vt: &Vt) -> io::Result<()> {
        log!("VT {}: graphics mode, owned by the worker", vt.number());
        vt.set_display(Display::Graphics)?;
        vt.set_switching(Switching::Process { release: self.release, acquire: self.acquire })
    }

    /// Takes the VT back after its session has ended, until it is in the
    /// background. The kernel has hung up every descriptor of it.
    fn hold_vt(&self, number: u32) -> io::Result<Vt> {
        let vt = Vt::open(number)?;
        if let Err(e) = self.own(&vt) {
            log!("taking VT {number} back: {e}");
        }
        Ok(vt)
    }

    /// Waits until the VT is in front. False if that will not happen.
    fn wait_for_go(&mut self, vt: &Vt) -> io::Result<bool> {
        loop {
            match self.wait(None)? {
                Wake::Daemon(ToWorker::Go) => return Ok(true),
                Wake::Daemon(ToWorker::Release) | Wake::DaemonGone => return Ok(false),
                Wake::Signal(signals::TERMINATE | signals::HANG_UP) => return Ok(false),
                Wake::Signal(signal) => self.answer_kernel(vt, signal),
                _ => {}
            }
        }
    }

    /// Waits until the session's first process ends, and says how it did.
    /// `vt` is the VT that this process still answers for: until the
    /// compositor takes it over, and again if that gives it back.
    fn wait_for_end(&mut self, child: &mut Child, vt: Option<&Vt>) -> io::Result<String> {
        loop {
            // At once: a zombie that owned the VT would block every switch.
            if let Some(status) = child.try_wait()? {
                return Ok(Ending(status).to_string());
            }
            match self.wait(None)? {
                Wake::Signal(signals::TERMINATE | signals::HANG_UP) => process::terminate(child)?,
                Wake::Daemon(ToWorker::KillGreeter) => child.kill()?,
                Wake::Signal(signal) => {
                    if let Some(vt) = vt {
                        self.answer_kernel(vt, signal);
                    }
                }
                _ => {}
            }
        }
    }

    /// Answers for the VT of an ended session until it is in the background.
    fn wait_for_release(&mut self, vt: &Vt) -> io::Result<()> {
        while !self.daemon_gone {
            match self.wait(Some(Instant::now() + LOOK_AGAIN))? {
                Wake::Daemon(ToWorker::Release) | Wake::Signal(signals::TERMINATE | signals::HANG_UP) => return Ok(()),
                Wake::Signal(signal) => self.answer_kernel(vt, signal),
                // logind resets the VT at the same time. If the two take
                // turns, it can end up in graphics mode without an owner,
                // and the kernel would refuse every switch away from it.
                Wake::Time if is_stuck(vt) => {
                    log!("VT {} was left without an owner", vt.number());
                    let _ = self.own(vt);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Lets the kernel switch whenever it asks.
    fn answer_kernel(&self, vt: &Vt, signal: c_int) {
        let result = if signal == self.release {
            vt.allow_switch()
        } else if signal == self.acquire {
            vt.acknowledge()
        } else {
            return;
        };
        // It may have changed its mind, or logind may own the VT by now.
        if let Err(e) = result {
            log!("VT {}: answering the kernel: {e}", vt.number());
        }
    }

    fn close(&self, mut pam: Transaction, vt: &Vt) {
        put_back(vt);
        if let Err(e) = pam.close_session() {
            log!("closing the session: {e}");
        }
    }

    /// Waits for the next thing to happen.
    fn wait(&mut self, deadline: Option<Instant>) -> io::Result<Wake> {
        loop {
            let ready = self.poller.wait(deadline)?;
            if ready.is_empty() {
                return Ok(Wake::Time);
            }
            // The kernel waits for an answer, so its questions go first.
            if ready.contains(&SIGNALS)
                && let Some(signal) = self.signals.next(Some(Instant::now()))?
            {
                return Ok(Wake::Signal(signal));
            }
            if ready.contains(&DAEMON) {
                match self.daemon.try_receive() {
                    Ok(Received::Message(message, _)) => return Ok(Wake::Daemon(message)),
                    Ok(Received::Nothing) => {}
                    Ok(Received::Closed) | Err(_) => {
                        self.poller.remove(&self.daemon)?;
                        self.daemon_gone = true;
                        return Ok(Wake::DaemonGone);
                    }
                }
            }
        }
    }
}

/// Why a login was refused.
enum Refusal {
    /// Wrong name or password: no more than that is said.
    Wrong,
    Because(String),
}

impl From<pam::Error> for Refusal {
    fn from(e: pam::Error) -> Self {
        if e.is_rejection() { Self::Wrong } else { Self::Because(e.to_string()) }
    }
}

/// Looks up what to start: never what the greeter says, only what the file
/// of that name says.
fn find_session(id: Option<&SessionId>) -> Result<Session, String> {
    if let Some(id) = id {
        if id.kind() == Kind::X11 {
            return Err(format!("{id} is an X11 session, and Mrrp cannot start these yet"));
        }
        return session::find(id).map_err(|e| format!("the session {id} cannot be started: {e}"));
    }
    // Nobody has chosen one, so the first that the login screen would offer.
    let (config, _) = Config::load();
    let (sessions, _) = session::installed(&Locale::system());
    let session = sessions.into_iter().find(|session| config.sessions.includes(session));
    session.ok_or_else(|| "no session is installed".to_owned())
}

/// Asks for the password and checks the account. Returns who logged in,
/// which may be someone else than was typed.
fn authenticate(pam: &mut Transaction, allow_root: bool, can_ask: bool) -> Result<User, Refusal> {
    pam.authenticate()?;
    if pam.check_account()? == Account::PasswordExpired {
        if !can_ask {
            return Err(Refusal::Because("the password has expired".to_owned()));
        }
        pam.change_expired_password()?;
    }
    let name = pam.user()?;
    let user = User::by_name(&name).map_err(|e| Refusal::Because(format!("looking up {name}: {e}")))?;
    let user = user.ok_or(Refusal::Wrong)?;
    if user.uid == 0 && !allow_root {
        return Err(Refusal::Because("root cannot log in here".to_owned()));
    }
    Ok(user)
}

/// The graphical session that the user already has on this seat, whoever
/// has started it. Without logind's answer there is none.
fn running_session(user: &User) -> Option<Running> {
    let loginctl = |args: &[&str]| {
        let output = Command::new("/usr/bin/loginctl").args(args).stderr(Stdio::null()).output();
        match output {
            Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
            Err(e) => {
                log!("running loginctl: {e}");
                String::new()
            }
        }
    };
    // Fails if the user has none at all, which is the usual case.
    let sessions = loginctl(&["show-user", &user.uid.to_string(), "--property=Sessions", "--value"]);
    let sessions: Vec<&str> = sessions.split_whitespace().collect();
    if sessions.is_empty() {
        return None;
    }
    // Unlike systemctl, it takes only one property at a time.
    let mut args = vec!["show-session"];
    args.extend(["Id", "Class", "Type", "Seat", "State", "VTNr"].iter().flat_map(|name| ["--property", name]));
    args.extend(sessions);
    find_running(&loginctl(&args))
}

/// Finds it in what `loginctl show-session` prints: a paragraph for each.
fn find_running(text: &str) -> Option<Running> {
    text.split("\n\n").find_map(|paragraph| {
        let get = |name: &str| paragraph.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
        // One that is closing has lost its desktop, and only waits for a
        // process that stays behind.
        let alive = matches!(get("State"), Some("active" | "online"));
        let graphical = matches!(get("Type"), Some("wayland" | "x11"));
        // Not the login screen, and nothing that runs in the background.
        let a_persons = get("Class").is_some_and(|class| class.starts_with("user"));
        if !(alive && graphical && a_persons && get("Seat") == Some("seat0")) {
            return None;
        }
        let vt = get("VTNr")?.parse().ok().filter(|&vt| vt != 0)?;
        Some(Running { id: get("Id")?.to_owned(), vt })
    })
}

/// Passes PAM's questions on to the greeter.
///
/// When the greeter is gone, or the daemon kills this process, the attempt
/// must end without PAM noticing: an error from here would count as a wrong
/// password, and three of those lock the account.
fn ask_through(greeter: &Greeter) -> pam::Converse {
    let greeter = greeter.clone();
    Box::new(move |question| {
        let (prompt, wants_answer) = match question {
            Question::Secret(text) => (Prompt::Secret(text.to_owned()), true),
            Question::Visible(text) => (Prompt::Visible(text.to_owned()), true),
            Question::Info(text) => (Prompt::Info(text.to_owned()), false),
            Question::Error(text) => (Prompt::Error(text.to_owned()), false),
        };
        let greeter = greeter.borrow();
        let sent = greeter.send(&prompt);
        if !wants_answer {
            return None;
        }
        match sent.and_then(|()| greeter.receive()) {
            Ok(Some((Answer(secret), _))) => Some(secret.into_inner()),
            _ => process::exit_now(0),
        }
    })
}

/// What logind is told about a session.
struct Seat<'a> {
    vt: &'a Vt,
    /// `XDG_SESSION_TYPE`.
    kind: &'a str,
    class: Option<&'a str>,
    desktop: Option<&'a str>,
}

/// Opens the PAM session, and with it logind's.
fn open_session(pam: &mut Transaction, user: &User, seat: &Seat<'_>) -> Result<(), String> {
    let number = seat.vt.number();
    let mut describe = || -> Result<(), pam::Error> {
        // `pam_systemd` reads all of these.
        pam.set_terminal(&format!("tty{number}"))?;
        pam.set_variable("XDG_SEAT", "seat0")?;
        pam.set_variable("XDG_VTNR", &number.to_string())?;
        pam.set_variable("XDG_SESSION_TYPE", seat.kind)?;
        if let Some(class) = seat.class {
            pam.set_variable("XDG_SESSION_CLASS", class)?;
        }
        if let Some(desktop) = seat.desktop {
            pam.set_variable("XDG_SESSION_DESKTOP", desktop)?;
        }
        Ok(())
    };
    describe().map_err(|e| e.to_string())?;
    // Before the credentials: modules may add groups to these.
    process::take_groups(user).map_err(|e| format!("setting the groups of {}: {e}", user.name))?;
    pam.establish_credentials().map_err(|e| format!("setting the credentials of {}: {e}", user.name))?;
    let start = Instant::now();
    pam.open_session().map_err(|e| format!("opening a session for {}: {e}", user.name))?;
    log!("session of {} opened on VT {number} in {} ms", user.name, start.elapsed().as_millis());
    Ok(())
}

/// Starts the session by way of `mrrp-exec`, which runs as the user and
/// reads what only they may read.
fn start_session(session: &Session, login: &Login, user: &User, pam: &mut Transaction, vt: &Vt) -> io::Result<Child> {
    let mut command = Command::new(neighbour(LAUNCHER)?);
    match login.environment {
        Environment::LoginShell => {}
        Environment::Profile => drop(command.arg("profile")),
        Environment::Clean => drop(command.arg("session")),
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    set_environment(&mut command, pam, user, Some(session));
    command.env(session::VARIABLE, session.id.as_str());
    let allow_root = login.allow_root;
    process::spawn_as(command, Setup { user, allow_root, terminal: vt, log_name: SESSION_LOG, output_too: true })
}

/// The environment of a session is built from nothing: the daemon's own
/// does not belong in it.
fn set_environment(command: &mut Command, pam: &mut Transaction, user: &User, session: Option<&Session>) {
    let mut variables: BTreeMap<OsString, OsString> = BTreeMap::new();
    let mut set = |name: &str, value: &OsStr| variables.insert(name.into(), value.into());
    set("HOME", user.home.as_os_str());
    set("USER", user.name.as_ref());
    set("LOGNAME", user.name.as_ref());
    set("SHELL", user.shell.as_os_str());
    set("PATH", DEFAULT_PATH.as_ref());
    if let Some(session) = session {
        set("DESKTOP_SESSION", session.id.name().as_ref());
        // Semicolons in the file, colons here.
        if !session.desktop_names.is_empty() {
            set("XDG_CURRENT_DESKTOP", session.desktop_names.join(":").as_ref());
        }
    }
    // Last, so that `pam_env` has the final say.
    variables.extend(pam.variables());
    command.env_clear().envs(variables);
}

/// Takes a VT for a login screen. It may come from one that crashed, in any
/// state. The graphical one finds nothing on it that could flash up, and
/// logind puts it into graphics mode.
fn prepare_greeter_vt(number: u32, kind: GreeterKind) -> io::Result<Vt> {
    let vt = Vt::open(number)?;
    log!("VT {number}: text mode, the kernel switches");
    vt.set_display(Display::Text)?;
    vt.set_switching(Switching::Auto)?;
    match kind {
        GreeterKind::Graphical => vt.blank()?,
        GreeterKind::Text => vt.reset_text()?,
    }
    Ok(vt)
}

/// Leaves a VT as a text login would want to find it. Only in the
/// background: in front, the console would flash up.
fn put_back(vt: &Vt) {
    log!("VT {}: text mode, the kernel switches", vt.number());
    let result = vt.reset_text().and(vt.set_display(Display::Text)).and(vt.set_switching(Switching::Auto));
    if let Err(e) = result {
        log!("putting VT {} back: {e}", vt.number());
    }
}

/// Graphics mode without an owner: the kernel ignores every switch.
fn is_stuck(vt: &Vt) -> bool {
    matches!((vt.display(), vt.switches_by_itself()), (Ok(Display::Graphics), Ok(true)))
}

/// What the session has written to the journal, to show why it ended.
fn last_lines(uid: u32, since: SystemTime) -> Vec<String> {
    // Otherwise the last lines, the interesting ones, may still be on their way.
    let _ = Command::new("/usr/bin/journalctl").arg("--sync").stderr(Stdio::null()).status();
    let since = since.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let output = Command::new("/usr/bin/journalctl")
        .args(["--quiet", "--no-pager", "--output=cat", "--lines=5"])
        .args(["--identifier", SESSION_LOG])
        .arg(format!("--since=@{since}"))
        .arg(format!("_UID={uid}"))
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).lines().map(shortened).collect(),
        Err(e) => {
            log!("running journalctl: {e}");
            Vec::new()
        }
    }
}

/// So much of a line that five of them fit in a message.
fn shortened(line: &str) -> String {
    let end = (0..=LOG_LINE.min(line.len())).rev().find(|&at| line.is_char_boundary(at)).unwrap_or(0);
    line[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use mrrp_core::message;

    use super::*;

    /// What `loginctl show-session 1 2 4` prints.
    const SESSIONS: &str = "\
Id=1\nSeat=\nVTNr=0\nType=unspecified\nClass=manager\nState=active\n
Id=2\nSeat=seat0\nVTNr=3\nType=tty\nClass=user\nState=online\n
Id=4\nSeat=seat0\nVTNr=2\nType=wayland\nClass=user\nState=online\n";

    #[test]
    fn a_desktop_that_runs_is_found() {
        assert_eq!(find_running(SESSIONS), Some(Running { id: "4".into(), vt: 2 }));
        assert_eq!(find_running(&SESSIONS.replace("wayland", "x11")), Some(Running { id: "4".into(), vt: 2 }));
    }

    #[test]
    fn nothing_else_is_taken_for_one() {
        for (from, to) in [
            ("Type=wayland", "Type=tty"),
            ("VTNr=2\nType=wayland\nClass=user\nState=online", "VTNr=2\nType=wayland\nClass=user\nState=closing"),
            ("VTNr=2\nType=wayland\nClass=user", "VTNr=2\nType=wayland\nClass=greeter"),
            ("Seat=seat0\nVTNr=2", "Seat=seat1\nVTNr=2"),
            ("Seat=seat0\nVTNr=2", "Seat=seat0\nVTNr=0"),
        ] {
            let text = SESSIONS.replace(from, to);
            assert_ne!(text, SESSIONS, "{from}");
            assert_eq!(find_running(&text), None, "{to}");
        }
        assert_eq!(find_running(""), None);
    }

    #[test]
    fn the_longest_log_fits_in_a_message() {
        let line = shortened(&"ê".repeat(LOG_LINE));
        assert_eq!(line.len(), LOG_LINE);
        assert_eq!(shortened(&format!("a{line}")).len(), LOG_LINE - 1);
        assert_eq!(shortened("short"), "short");
        let mut buffer = message::buffer();
        assert!(message::encode(&FromWorker::Log(vec![line; 5]), &mut buffer).is_ok());
    }
}
