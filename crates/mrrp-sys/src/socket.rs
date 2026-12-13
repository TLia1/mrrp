//! Pairs of connected sockets that carry whole messages, and with a message
//! at most one descriptor. They have no name, so there is nothing on disk
//! to connect to.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair,
};

/// One end of a `SOCK_SEQPACKET` pair.
#[derive(Debug)]
pub struct Socket {
    fd: OwnedFd,
}

/// What [`Socket::try_receive`] found.
#[derive(Debug)]
pub enum Incoming {
    /// A message of this length, and the descriptor that came with it.
    Message(usize, Option<OwnedFd>),
    /// Nothing now, maybe later.
    Nothing,
    /// The other end is gone, and everything it sent has been read.
    Closed,
}

impl Socket {
    /// Two ends, both close-on-exec.
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        Ok((Self { fd: a }, Self { fd: b }))
    }

    /// Sends one message. Never waits: if the other end has stopped reading
    /// for so long that the buffer is full, that is an error.
    pub fn send(&self, message: &[u8], descriptor: Option<BorrowedFd<'_>>) -> io::Result<()> {
        // An empty one would look like the end of the connection.
        if message.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if let Some(fd) = descriptor.as_ref()
            && !control.push(SendAncillaryMessage::ScmRights(std::slice::from_ref(fd)))
        {
            return Err(io::Error::other("no room for the descriptor"));
        }
        let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
        sendmsg(&self.fd, &[IoSlice::new(message)], &mut control, flags)?;
        Ok(())
    }

    /// Takes the next message, without waiting for one. A message that does
    /// not fit in `buffer` is an error.
    pub fn try_receive(&self, buffer: &mut [u8]) -> io::Result<Incoming> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let flags = RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT;
        let message = match recvmsg(&self.fd, &mut [IoSliceMut::new(buffer)], &mut control, flags) {
            Ok(message) => message,
            Err(Errno::AGAIN | Errno::INTR) => return Ok(Incoming::Nothing),
            // The other end went away without reading everything.
            Err(Errno::CONNRESET) => return Ok(Incoming::Closed),
            Err(e) => return Err(e.into()),
        };
        let mut descriptor = None;
        for part in control.drain() {
            if let RecvAncillaryMessage::ScmRights(descriptors) = part {
                descriptor = descriptors.last();
            }
        }
        if message.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a message is too long"));
        }
        if message.bytes == 0 {
            return Ok(Incoming::Closed);
        }
        Ok(Incoming::Message(message.bytes, descriptor))
    }

    /// Waits for the next message. Never returns [`Incoming::Nothing`].
    pub fn receive(&self, buffer: &mut [u8]) -> io::Result<Incoming> {
        loop {
            crate::wait::until(&self.fd, PollFlags::IN, None)?;
            match self.try_receive(buffer)? {
                Incoming::Nothing => {}
                incoming => return Ok(incoming),
            }
        }
    }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl From<OwnedFd> for Socket {
    fn from(fd: OwnedFd) -> Self {
        Self { fd }
    }
}

impl From<Socket> for OwnedFd {
    fn from(socket: Socket) -> Self {
        socket.fd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_stay_whole_and_end() {
        let (a, b) = Socket::pair().unwrap();
        let mut buffer = [0; 16];
        assert!(matches!(b.try_receive(&mut buffer).unwrap(), Incoming::Nothing));
        a.send(b"one", None).unwrap();
        a.send(b"three", None).unwrap();
        drop(a);
        assert!(matches!(b.receive(&mut buffer).unwrap(), Incoming::Message(3, None)));
        assert!(matches!(b.receive(&mut buffer).unwrap(), Incoming::Message(5, None)));
        assert_eq!(&buffer[..5], b"three");
        assert!(matches!(b.receive(&mut buffer).unwrap(), Incoming::Closed));
        assert!(b.send(b"anyone?", None).is_err());
    }

    #[test]
    fn a_descriptor_travels_along() {
        let (a, b) = Socket::pair().unwrap();
        let (kept, sent) = Socket::pair().unwrap();
        a.send(b"take this", Some(sent.as_fd())).unwrap();
        drop(sent);
        let mut buffer = [0; 16];
        let Incoming::Message(9, Some(fd)) = b.receive(&mut buffer).unwrap() else { panic!("no descriptor") };
        let flags = rustix::io::fcntl_getfd(&fd).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        Socket::from(fd).send(b"hello", None).unwrap();
        assert!(matches!(kept.receive(&mut buffer).unwrap(), Incoming::Message(5, None)));
    }

    #[test]
    fn too_long_and_empty_are_errors() {
        let (a, b) = Socket::pair().unwrap();
        a.send(&[7; 17], None).unwrap();
        assert!(b.receive(&mut [0; 16]).is_err());
        assert!(a.send(b"", None).is_err());
    }

    #[test]
    fn a_full_buffer_does_not_block() {
        let (a, _b) = Socket::pair().unwrap();
        while a.send(&[0; 4096], None).is_ok() {}
    }
}
