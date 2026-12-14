//! Answers `org.freedesktop.DisplayManager` for desktops whose "Switch user"
//! looks for it there (docs/design/state-and-control.md, "D-Bus").
//!
//! The bus starts it when somebody asks. It runs as a user of its own, asks
//! the daemon for the login screen in the name of whoever has asked, and
//! ends when nobody has wanted anything for a while.

#![forbid(unsafe_code)]

use std::error::Error;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use mrrp_core::control::{Answer, Request, SEAT_PATH};
use mrrp_sys::control::ask;
use zbus::message::Header;
use zbus::zvariant::ObjectPath;
use zbus::{Connection, blocking, fdo, interface};

const NAME: &str = "org.freedesktop.DisplayManager";
const PATH: &str = "/org/freedesktop/DisplayManager";

/// How long it waits for somebody else who wants something.
const IDLE: Duration = Duration::from_secs(30);

/// Once the name is given back, the bus sends nobody here any more. Those
/// who came just before that are still answered.
const LAST_WORDS: Duration = Duration::from_millis(200);

/// When somebody has last wanted something.
#[derive(Debug, Clone)]
struct Clock(Arc<Mutex<Instant>>);

impl Clock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    fn touch(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn ends(&self) -> Instant {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) + IDLE
    }
}

/// What LightDM calls the display manager. Only what "Switch user" needs is
/// there: logind knows all about sessions, and tells whoever asks.
#[derive(Debug)]
struct Manager {
    clock: Clock,
}

#[interface(name = "org.freedesktop.DisplayManager")]
impl Manager {
    #[zbus(property(emits_changed_signal = "const"))]
    fn seats(&self) -> Vec<ObjectPath<'static>> {
        self.clock.touch();
        vec![ObjectPath::from_static_str_unchecked(SEAT_PATH)]
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn sessions(&self) -> Vec<ObjectPath<'static>> {
        self.clock.touch();
        Vec::new()
    }
}

#[derive(Debug)]
struct Seat {
    clock: Clock,
}

#[interface(name = "org.freedesktop.DisplayManager.Seat")]
impl Seat {
    async fn switch_to_greeter(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> fdo::Result<()> {
        self.clock.touch();
        show_login_screen(&header, bus).await
    }

    /// Whoever that is proves it at the login screen, which then goes to the
    /// session that they have, if they have one.
    async fn switch_to_user(
        &self,
        _user: &str,
        _session: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> fdo::Result<()> {
        self.clock.touch();
        show_login_screen(&header, bus).await
    }

    fn switch_to_guest(&self, _session: &str) -> fdo::Result<()> {
        self.clock.touch();
        Err(fdo::Error::NotSupported("Mrrp has no guest account".to_owned()))
    }

    fn lock(&self) -> fdo::Result<()> {
        self.clock.touch();
        Err(fdo::Error::NotSupported("ask logind for that, such as with `loginctl lock-session`".to_owned()))
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_switch(&self) -> bool {
        self.clock.touch();
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_guest_account(&self) -> bool {
        self.clock.touch();
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn sessions(&self) -> Vec<ObjectPath<'static>> {
        self.clock.touch();
        Vec::new()
    }
}

/// The daemon decides. It only has to know who asks, and the bus knows that.
async fn show_login_screen(header: &Header<'_>, bus: &Connection) -> fdo::Result<()> {
    let sender = header.sender().ok_or_else(|| fdo::Error::Failed("nobody has sent this".to_owned()))?;
    let uid = fdo::DBusProxy::new(bus).await?.get_connection_unix_user(sender.clone().into()).await?;
    if uid == 0 {
        // The daemon does not believe anybody who says so.
        return Err(fdo::Error::Failed("root has `mrrp switch` for that".to_owned()));
    }
    match ask(&Request::LoginScreenFor { uid }) {
        Ok(Answer::Done) => Ok(()),
        // Not `AccessDenied`: for that, sd-bus shows words of its own.
        Ok(Answer::Refused(why)) | Err(why) => Err(fdo::Error::Failed(why)),
        Ok(Answer::Status(_)) => Err(fdo::Error::Failed("mrrpd has answered something else".to_owned())),
    }
}

fn main() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mrrp-dbus: {e}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Result<(), Box<dyn Error>> {
    let clock = Clock::new();
    // The name comes last, so that whoever has waited for it finds the rest.
    let bus = blocking::connection::Builder::system()?
        .serve_at(PATH, Manager { clock: clock.clone() })?
        .serve_at(SEAT_PATH, Seat { clock: clock.clone() })?
        .name(NAME)?
        .build()?;
    loop {
        let rest = clock.ends().saturating_duration_since(Instant::now());
        if rest.is_zero() {
            break;
        }
        thread::sleep(rest);
    }
    bus.release_name(NAME)?;
    thread::sleep(LAST_WORDS);
    Ok(())
}
