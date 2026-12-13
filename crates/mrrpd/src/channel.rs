//! A socket that carries messages of one type each way.

use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use mrrp_core::message::{self, DeserializeOwned, Serialize};
use mrrp_sys::socket::{Incoming, Socket};

/// Sends `Out`, receives `In`.
pub struct Channel<Out, In> {
    socket: Socket,
    types: PhantomData<fn(Out) -> In>,
}

/// What [`Channel::try_receive`] found.
#[derive(Debug)]
pub enum Received<T> {
    /// A message, and the descriptor that came with it.
    Message(T, Option<OwnedFd>),
    Nothing,
    /// The other end is gone.
    Closed,
}

impl<Out: Serialize, In: DeserializeOwned> Channel<Out, In> {
    /// Never waits, see [`Socket::send`].
    pub fn send(&self, message: &Out) -> io::Result<()> {
        self.send_with(message, None)
    }

    pub fn send_with(&self, message: &Out, descriptor: Option<BorrowedFd<'_>>) -> io::Result<()> {
        let mut buffer = message::buffer();
        let bytes = message::encode(message, &mut buffer).map_err(io::Error::other)?;
        self.socket.send(bytes, descriptor)
    }

    pub fn try_receive(&self) -> io::Result<Received<In>> {
        let mut buffer = message::buffer();
        let incoming = self.socket.try_receive(&mut buffer[..])?;
        decoded(incoming, &buffer)
    }

    /// Waits for the next message. `None` when the other end is gone.
    pub fn receive(&self) -> io::Result<Option<(In, Option<OwnedFd>)>> {
        let mut buffer = message::buffer();
        let incoming = self.socket.receive(&mut buffer[..])?;
        match decoded(incoming, &buffer)? {
            Received::Message(message, descriptor) => Ok(Some((message, descriptor))),
            Received::Nothing | Received::Closed => Ok(None),
        }
    }
}

fn decoded<T: DeserializeOwned>(incoming: Incoming, buffer: &message::Buffer) -> io::Result<Received<T>> {
    match incoming {
        Incoming::Message(len, descriptor) => match message::decode(&buffer[..len]) {
            Ok(message) => Ok(Received::Message(message, descriptor)),
            Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e)),
        },
        Incoming::Nothing => Ok(Received::Nothing),
        Incoming::Closed => Ok(Received::Closed),
    }
}

impl<Out, In> From<Socket> for Channel<Out, In> {
    fn from(socket: Socket) -> Self {
        Self { socket, types: PhantomData }
    }
}

impl<Out, In> AsFd for Channel<Out, In> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl<Out, In> fmt::Debug for Channel<Out, In> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.socket.fmt(f)
    }
}
