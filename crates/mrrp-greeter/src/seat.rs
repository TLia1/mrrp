//! The seat: whose turn it is to use the screen and the keyboard, and the
//! devices themselves. All of it comes from logind, through libseat, so the
//! greeter needs no rights of its own.

// libseat hands out plain numbers for its descriptors.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use input::{Libinput, LibinputInterface};
use libseat::SeatEvent;
use mrrp_sys::log;
use rustix::fs::OFlags;
use rustix::io::Errno;

#[derive(Clone)]
pub struct Seat {
    seat: Rc<RefCell<libseat::Seat>>,
    /// Filled while libseat works, whatever it was asked to do.
    changes: Rc<RefCell<VecDeque<SeatEvent>>>,
    /// The input devices that stopped working while they were open.
    dead: Rc<RefCell<Vec<PathBuf>>>,
}

impl Seat {
    /// Takes the seat of this process's session.
    pub fn open() -> io::Result<Self> {
        let changes = Rc::new(RefCell::new(VecDeque::new()));
        let queue = changes.clone();
        let seat = libseat::Seat::open(move |_, event| queue.borrow_mut().push_back(event))?;
        Ok(Self { seat: Rc::new(RefCell::new(seat)), changes, dead: Rc::default() })
    }

    /// Whether the devices are ours or someone else's from now on. None if
    /// nothing has changed. To be asked before every sleep: libseat may have
    /// read the news while it was doing something else, and then its
    /// descriptor stays silent.
    pub fn change(&self) -> io::Result<Option<SeatEvent>> {
        if self.changes.borrow().is_empty() {
            self.seat.borrow_mut().dispatch(0)?;
        }
        Ok(self.changes.borrow_mut().pop_front())
    }

    /// Whether an input device has stopped working. It has been unplugged, or
    /// see [`Self::was_robbed`].
    pub fn has_dead_devices(&self) -> bool {
        !self.dead.borrow().is_empty()
    }

    /// Whether logind has taken an input device that is still there. It does
    /// so when the VT changes, but if the VT changes back at once, libseat
    /// does not hear of it: logind announces only what is different in the
    /// end. Forgets the dead devices.
    pub fn was_robbed(&self) -> bool {
        self.dead.take().iter().any(|node| node.exists())
    }

    /// Agrees to [`SeatEvent::Disable`]. The VT does not change before that.
    pub fn give_up(&self) -> io::Result<()> {
        Ok(self.seat.borrow_mut().disable()?)
    }

    pub fn switch_vt(&self, vt: i32) -> io::Result<()> {
        Ok(self.seat.borrow_mut().switch_session(vt)?)
    }

    /// Such as `seat0`.
    pub fn name(&self) -> String {
        self.seat.borrow_mut().name().to_owned()
    }

    /// A descriptor that becomes readable when there is something to
    /// [`Self::change`]. It stays the same.
    pub fn with_fd<T>(&self, use_it: impl FnOnce(BorrowedFd<'_>) -> io::Result<T>) -> io::Result<T> {
        use_it(self.seat.borrow_mut().get_fd()?)
    }

    pub fn open_device(&self, node: &Path) -> io::Result<Device> {
        let (fd, id) = self.take(node)?;
        Ok(Device { fd, id: Some(id), seat: self.clone() })
    }

    fn take(&self, node: &Path) -> io::Result<(OwnedFd, libseat::Device)> {
        let id = self.seat.borrow_mut().open_device(&node)?;
        let number = id.as_fd().as_raw_fd();
        // SAFETY: libseat has just opened it for the caller, who has to close
        // it. `libseat::Device` does not.
        let fd = unsafe { OwnedFd::from_raw_fd(number) };
        Ok((fd, id))
    }

    fn give_back(&self, id: libseat::Device) {
        // Fails if the device is gone, or the seat is someone else's. logind
        // takes it back by itself then.
        let _ = self.seat.borrow_mut().close_device(id);
    }

    /// All input devices of the seat, also those that come later.
    pub fn input(&self) -> io::Result<Libinput> {
        let name = self.name();
        let mut input = Libinput::new_with_udev(InputDevices { seat: self.clone(), open: Vec::new() });
        input.udev_assign_seat(&name).map_err(|()| io::Error::other("libinput found no udev"))?;
        Ok(input)
    }
}

impl fmt::Debug for Seat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Seat")
    }
}

/// An open device. Closing it tells logind.
#[derive(Debug)]
pub struct Device {
    fd: OwnedFd,
    id: Option<libseat::Device>,
    seat: Seat,
}

impl AsFd for Device {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.seat.give_back(id);
        }
    }
}

/// How libinput opens and closes its devices.
struct InputDevices {
    seat: Seat,
    open: Vec<(RawFd, libseat::Device, PathBuf)>,
}

impl LibinputInterface for InputDevices {
    fn open_restricted(&mut self, node: &Path, flags: i32) -> Result<OwnedFd, i32> {
        let number = |e: io::Error| -e.raw_os_error().unwrap_or(Errno::IO.raw_os_error());
        let (fd, id) = self.seat.take(node).map_err(|e| {
            log!("{} cannot be used: {e}", node.display());
            number(e)
        })?;
        self.open.push((fd.as_raw_fd(), id, node.to_owned()));
        let flags = OFlags::from_bits_retain(flags.cast_unsigned()) & OFlags::NONBLOCK;
        rustix::fs::fcntl_setfl(&fd, flags).map_err(|e| number(e.into()))?;
        Ok(fd)
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        if let Some(index) = self.open.iter().position(|(number, ..)| *number == fd.as_raw_fd()) {
            let (_, id, node) = self.open.swap_remove(index);
            // Reading nothing takes no event away, but says this.
            if rustix::io::read(&fd, &mut [0_u8; 0]) == Err(Errno::NODEV) {
                self.seat.dead.borrow_mut().push(node);
            }
            self.seat.give_back(id);
        }
    }
}
