//! How a program asks the daemon for something, on its control socket
//! (docs/design/state-and-control.md, "Control socket").

use std::path::Path;
use std::time::{Duration, Instant};

use mrrp_core::control::{Answer, Request, SOCKET};

use crate::channel::{Channel, Received};
use crate::poller::{Interest, Poller};
use crate::socket::Socket;

/// Far longer than the daemon takes for anything.
const PATIENCE: Duration = Duration::from_secs(5);

/// Waits for the one answer. An error says why there is none.
pub fn ask(request: &Request) -> Result<Answer, String> {
    let answer = || {
        let channel: Channel<Request, Answer> = Socket::connect(Path::new(SOCKET))?.into();
        channel.send(request)?;
        let poller = Poller::new()?;
        poller.add(&channel, Interest::Read, 0)?;
        poller.wait(Some(Instant::now() + PATIENCE))?;
        channel.try_receive()
    };
    match answer() {
        Ok(Received::Message(answer, _)) => Ok(answer),
        Ok(Received::Nothing) => Err(format!("mrrpd has not answered for {} s", PATIENCE.as_secs())),
        Ok(Received::Closed) => Err("mrrpd has hung up".to_owned()),
        Err(e) => Err(format!("mrrpd cannot be reached: {SOCKET}: {e}")),
    }
}
