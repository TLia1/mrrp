//! Runs a greeter written for greetd, and translates what it says
//! (docs/DESIGN.md, "Other greeter programs").
//!
//! The daemon starts it in place of `mrrp-greeter` if `mrrp.toml` has a
//! `greeter.command`. It owns the socket in `GREETD_SOCK`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use mrrp_core::config::Config;
use mrrp_core::message::{Answer, FromGreeter, Prompt, ToGreeter, Zeroizing};
use mrrp_greetd::bridge::{Bridge, Client, Effect};
use mrrp_greetd::protocol::{Inbox, encode};
use mrrp_sys::channel::{Channel, Received};
use mrrp_sys::poller::{Interest, Poller};
use mrrp_sys::process::{self, Ending};
use mrrp_sys::signals::{self, Signals};
use mrrp_sys::{During, log, login_screen};

/// How long the greeter may take to leave when it has done its work, and
/// then when it is asked to. The daemon waits longer.
const LEAVE_LIMIT: Duration = Duration::from_secs(2);

/// More than any greeter needs.
const MOST_CLIENTS: usize = 8;

// What the poller knows its descriptors by. All that are greater are clients.
const DAEMON: u64 = 0;
const LISTENER: u64 = 1;
const GREETER: u64 = 2;
const WORKER: u64 = 3;
const FIRST_CLIENT: u64 = 4;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let daemon: Channel<FromGreeter, ToGreeter> = process::inherited_socket()?.into();
    process::forbid_core_dumps().during("forbidding core dumps")?;
    // Ctrl+C on the console is meant for the greeter.
    let _signals = Signals::block(&[signals::INTERRUPT])?;
    if login_screen::greeting(&daemon)?.is_none() {
        return Ok(());
    }
    let (config, _) = Config::load();
    let command = config.greeter.command.ok_or_else(|| io::Error::other("there is no greeter.command any more"))?;

    let socket = SocketFile::in_runtime_folder()?;
    let listener = UnixListener::bind(&socket.0).during("making greetd's socket")?;
    listener.set_nonblocking(true)?;
    let greeter = start(&command, &socket)?;
    let pidfd = process::pidfd(&greeter)?;
    log!("{command:?} runs as process {}", greeter.id());

    let poller = Poller::new()?;
    poller.add(&daemon, Interest::Read, DAEMON)?;
    poller.add(&listener, Interest::Read, LISTENER)?;
    poller.add(&pidfd, Interest::Read, GREETER)?;
    // Nobody here can see what it shows.
    daemon.send(&FromGreeter::FirstFrame)?;
    let app = App {
        daemon,
        worker: None,
        poller,
        listener,
        clients: BTreeMap::new(),
        next_client: FIRST_CLIENT,
        bridge: Bridge::default(),
        greeter,
        leaving: None,
    };
    app.run()
}

/// Starts the greeter as the user and on the console that this process has.
fn start(command: &[String], socket: &SocketFile) -> io::Result<Child> {
    let [program, arguments @ ..] = command else { return Err(io::Error::other("greeter.command is empty")) };
    let mut greeter = Command::new(program);
    greeter.args(arguments).env("GREETD_SOCK", &socket.0);
    process::end_together(&mut greeter);
    process::reset_signals(&mut greeter);
    greeter.spawn().during(&format!("starting {program:?}"))
}

/// Where the greeter finds greetd's socket. Gone with this.
struct SocketFile(PathBuf);

impl SocketFile {
    /// Nobody but this user gets into that folder.
    fn in_runtime_folder() -> io::Result<Self> {
        let folder = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| io::Error::other("no XDG_RUNTIME_DIR"))?;
        let file = Self(PathBuf::from(folder).join("mrrp-greetd.sock"));
        // One that was killed has left it there.
        let _ = fs::remove_file(&file.0);
        Ok(file)
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A connection to the greeter.
struct Connection {
    stream: UnixStream,
    inbox: Inbox,
}

impl Connection {
    /// Reads what has arrived. False at the end of it.
    fn read(&mut self) -> io::Result<bool> {
        let mut buffer = Zeroizing::new([0; 4096]);
        let room = self.inbox.room().min(buffer.len());
        match self.stream.read(&mut buffer[..room]) {
            Ok(0) => Ok(false),
            Ok(length) => {
                self.inbox.push(&buffer[..length]);
                Ok(true)
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(true),
            Err(e) => Err(e),
        }
    }
}

struct App {
    daemon: Channel<FromGreeter, ToGreeter>,
    /// Whoever asks for the password.
    worker: Option<Channel<Answer, Prompt>>,
    poller: Poller,
    listener: UnixListener,
    clients: BTreeMap<Client, Connection>,
    next_client: Client,
    bridge: Bridge,
    greeter: Child,
    /// The greeter's work is done: when to do something about it if it is
    /// still there, and whether it has been asked to leave.
    leaving: Option<(Instant, bool)>,
}

impl App {
    fn run(mut self) -> io::Result<()> {
        loop {
            let ready = self.poller.wait(self.leaving.map(|(limit, _)| limit))?;
            // What it has said last comes before its end, and what the
            // worker has said before what the daemon says about that.
            if ready.contains(&WORKER) {
                self.hear_worker()?;
            }
            if ready.contains(&DAEMON) && !self.hear_daemon()? {
                return self.end_greeter();
            }
            if ready.contains(&LISTENER) {
                self.accept()?;
            }
            // In the order in which they have connected.
            let mut clients: Vec<Client> = ready.iter().copied().filter(|number| *number >= FIRST_CLIENT).collect();
            clients.sort_unstable();
            for client in clients {
                self.hear_client(client)?;
            }
            if ready.contains(&GREETER) && self.is_over()? {
                return Ok(());
            }
            self.hurry_greeter()?;
        }
    }

    /// False if the daemon is gone.
    fn hear_daemon(&mut self) -> io::Result<bool> {
        loop {
            match self.daemon.try_receive()? {
                Received::Message(ToGreeter::Conversation { attempt }, Some(socket)) => {
                    if self.bridge.expects(attempt) {
                        let worker = Channel::from(mrrp_sys::socket::Socket::from(socket));
                        self.poller.add(&worker, Interest::Read, WORKER)?;
                        self.worker = Some(worker);
                    }
                }
                Received::Message(message, _) => {
                    if let ToGreeter::Failed { reason, .. } = &message {
                        log!("{reason}");
                    }
                    let effects = self.bridge.daemon(message);
                    self.carry_out(effects)?;
                }
                Received::Nothing => return Ok(true),
                Received::Closed => return Ok(false),
            }
        }
    }

    fn hear_worker(&mut self) -> io::Result<()> {
        while let Some(worker) = &self.worker {
            match worker.try_receive() {
                Ok(Received::Message(prompt, _)) => {
                    let effects = self.bridge.prompt(prompt);
                    self.carry_out(effects)?;
                }
                Ok(Received::Nothing) => break,
                // Why it has ended is for the daemon to say.
                Ok(Received::Closed) | Err(_) => self.worker = None,
            }
        }
        Ok(())
    }

    fn accept(&mut self) -> io::Result<()> {
        let stream = match self.listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) => return Err(e).during("accepting a connection"),
        };
        if self.clients.len() >= MOST_CLIENTS {
            log!("the greeter has too many connections");
            return Ok(());
        }
        stream.set_nonblocking(true)?;
        self.poller.add(&stream, Interest::Read, self.next_client)?;
        self.clients.insert(self.next_client, Connection { stream, inbox: Inbox::default() });
        self.next_client += 1;
        Ok(())
    }

    fn hear_client(&mut self, client: Client) -> io::Result<()> {
        let Some(connection) = self.clients.get_mut(&client) else { return Ok(()) };
        let is_open = connection.read().unwrap_or(false);
        // A reply can fail, and then the client is gone as well.
        while let Some(connection) = self.clients.get_mut(&client) {
            match connection.inbox.next() {
                Ok(Some(request)) => {
                    let effects = self.bridge.request(client, request);
                    self.carry_out(effects)?;
                }
                Ok(None) if is_open => break,
                Ok(None) => self.forget(client),
                Err(e) => {
                    log!("the greeter says something strange: {e}");
                    self.forget(client);
                }
            }
        }
        Ok(())
    }

    fn forget(&mut self, client: Client) {
        self.clients.remove(&client);
        self.bridge.close(client);
    }

    fn carry_out(&mut self, effects: Vec<Effect>) -> io::Result<()> {
        for effect in effects {
            match effect {
                Effect::Reply(client, response) => {
                    let connection = self.clients.get_mut(&client);
                    // It fits into the socket, unless nobody reads there.
                    if connection.is_some_and(|it| it.stream.write_all(&encode(&response)).is_err()) {
                        self.forget(client);
                    }
                }
                Effect::Tell(message) => {
                    if matches!(message, FromGreeter::BeginForeign { .. } | FromGreeter::Cancel) {
                        self.worker = None;
                    }
                    self.daemon.send(&message)?;
                }
                Effect::Answer(text) => {
                    if let Some(worker) = &self.worker
                        && let Err(e) = worker.send(&Answer(text.into()))
                    {
                        log!("the answer does not arrive: {e}");
                    }
                }
                // Most leave by themselves when they hear that.
                Effect::Leave { has_been_told: true } => self.leaving = Some((Instant::now() + LEAVE_LIMIT, false)),
                Effect::Leave { has_been_told: false } => self.ask_to_leave()?,
            }
        }
        Ok(())
    }

    /// The greeter has ended. Whether that is all.
    fn is_over(&mut self) -> io::Result<bool> {
        let ending = Ending(self.greeter.wait()?);
        if self.leaving.is_some() {
            return Ok(true);
        }
        if !self.bridge.is_starting() {
            return Err(io::Error::other(format!("the greeter has ended: {ending}")));
        }
        // It has not waited for the answer. The daemon does not need to know.
        log!("the greeter has left early: {ending}");
        loop {
            match self.daemon.receive()? {
                None | Some((ToGreeter::Exit, _)) => return Ok(true),
                Some((ToGreeter::Failed { reason, .. }, _)) => return Err(io::Error::other(reason)),
                Some((message, _)) => {
                    let effects = self.bridge.daemon(message);
                    self.carry_out(effects)?;
                }
            }
        }
    }

    fn ask_to_leave(&mut self) -> io::Result<()> {
        self.leaving = Some((Instant::now() + LEAVE_LIMIT, true));
        process::terminate(&self.greeter)
    }

    /// What to do when it has had enough time.
    fn hurry_greeter(&mut self) -> io::Result<()> {
        match self.leaving {
            Some((limit, false)) if Instant::now() >= limit => self.ask_to_leave(),
            Some((limit, true)) if Instant::now() >= limit => {
                log!("the greeter does not leave, killing it");
                self.leaving = Some((Instant::now() + LEAVE_LIMIT, true));
                self.greeter.kill()
            }
            _ => Ok(()),
        }
    }

    /// Nobody needs it any more.
    fn end_greeter(&mut self) -> io::Result<()> {
        self.greeter.kill()?;
        self.greeter.wait().map(|_| ())
    }
}
