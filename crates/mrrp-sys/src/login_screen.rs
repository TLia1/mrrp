//! What every login screen does first, whatever it looks like.

use std::io;

use mrrp_core::config::Config;
use mrrp_core::message::{FromGreeter, ToGreeter, VERSION};
use mrrp_core::offer::{Offer, Person};
use mrrp_core::session::{self, Locale};
use mrrp_core::state::State;

use crate::channel::Channel;
use crate::log;
use crate::user::User;

/// Waits for the daemon's greeting, and returns what it remembers. None if
/// the daemon has gone.
pub fn greeting(daemon: &Channel<FromGreeter, ToGreeter>) -> io::Result<Option<State>> {
    match daemon.receive()? {
        Some((ToGreeter::Hello { version: VERSION, remembered }, _)) => Ok(Some(remembered)),
        Some((ToGreeter::Hello { version, .. }, _)) => {
            Err(io::Error::other(format!("the daemon speaks version {version}, this is {VERSION}")))
        }
        Some(_) => Err(io::Error::other("the first message is no greeting")),
        None => Ok(None),
    }
}

/// Looks up who and what there is.
pub fn offer(config: &Config, remembered: State) -> Offer {
    let people = User::all().unwrap_or_else(|e| {
        log!("listing the users: {e}");
        Vec::new()
    });
    let people = people
        .into_iter()
        .filter(|user| config.users.includes(&user.name, user.uid, &user.shell))
        .map(|user| Person { name: user.name, full_name: user.full_name, home: user.home })
        .collect();
    let (installed, broken) = session::installed(&Locale::system());
    for (file, why) in broken {
        log!("{}: {why}", file.display());
    }
    Offer::new(config, remembered, people, installed)
}

/// What this computer is called.
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_owned()
}
