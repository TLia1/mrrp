//! An X11 session: Mrrp starts the server, and this file has the desktop.

use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;

use anyhow::{Context, Result, bail, ensure};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ConnectionExt, CreateWindowAux, EventMask, GrabMode, ImageFormat, KeyButMask, ModMask, WindowClass,
};
use x11rb::rust_connection::{DefaultStream, RustConnection};

use crate::graphical::{REACTION, log_in_to, log_out, log_out_and_watch, start};
use crate::inside;
use crate::keyboard::{ALT, CTRL, F2, F3, M};
use crate::picture::{Monitor, X_SERVER, describe};
use crate::seat::{Seat, configure, install_sessions, no_user_session, processes, run as command, wait_for};

/// What the session's file starts.
pub const DESKTOP: &str = "x11-desktop";

/// What it has seen, for [`run`].
const SEEN: &str = "/home/tester/x11-seen";
const VISIBLE: &str = "the login screen: visible";

const SERVER: &str = "/usr/lib/Xorg";

pub fn run() -> Result<()> {
    let session =
        format!("[Desktop Entry]\nName=Probe\nExec=/share/bin/mrrp-scenarios {DESKTOP}\nDesktopNames=Probe\n");
    install_sessions(&[("x11:probe", &session)])?;
    configure("[sessions]\ndefault = \"x11:probe\"\n")?;
    // Each in its own way, as on a real computer.
    fs::write("/etc/xprofile", "export FROM_XPROFILE=yes\n")?;
    fs::create_dir_all("/etc/X11/xinit/xinitrc.d")?;
    crate::seat::write_script("/etc/X11/xinit/xinitrc.d/50-probe.sh", "export FROM_XINITRC_D=yes\n")?;

    let seat = start()?;
    let monitor = Monitor::start()?;
    let begin = log_in_to(X_SERVER, &seat, &monitor)?;
    let session = seat.desktop()?;
    inside::expect_ok()?;
    session.expect(&[("Type", "x11"), ("Class", "user"), ("Desktop", "probe"), ("Active", "yes")])?;
    ensure!(session.vt()? == 2, "it is on VT {}", session.vt()?);
    let scenes = monitor.since(begin)?;
    println!("{}", describe(&scenes, begin));
    monitor.expect_no_gap(begin)?;
    println!("ok: an X11 session, and no gap before it");

    let seen = fs::read_to_string(SEEN)?;
    let profile = "PATH=/usr/local/bin:/usr/bin:/share/bin";
    for expected in ["XDG_CURRENT_DESKTOP=Probe", "FROM_XPROFILE=yes", "FROM_XINITRC_D=yes", profile] {
        ensure!(seen.lines().any(|line| line == expected), "{expected} is not set in:\n{seen}");
    }
    println!("ok: it has read the files that X11 desktops expect");
    ensure!(seen.contains("a stranger: refused"), "anybody can use the display:\n{seen}");
    println!("ok: the display has a key");
    // The server copies the picture only with a graphics card that can draw
    // by itself, which the VM has not.
    println!("until the desktop draws, the login screen is {}", if seen.contains(VISIBLE) { "there" } else { "gone" });
    let server = server()?;
    ensure!(fs::metadata(format!("/proc/{server}"))?.uid() == 1000, "the X server runs as somebody else");
    println!("ok: the X server runs as the user");
    let launcher = crate::seat::parent(server)?;
    let memory = mrrp_sys::process::memory_of(launcher)?;
    println!("what starts it stays, with {} kB of its own", memory.private);

    seat.keyboard.press(&[CTRL, ALT, F3])?;
    seat.wait_for_front(3)?;
    seat.keyboard.press(&[CTRL, ALT, F2])?;
    seat.wait_for_front(2)?;
    monitor.wait_for(X_SERVER)?;
    // It opens the keyboard again.
    std::thread::sleep(REACTION);
    println!("ok: away to another VT, and back");

    log_out(&seat)?;
    expect_nothing_left()?;
    println!("ok: the session ends with its desktop");

    end_by(&seat, &monitor, || {
        let before = self::server()?;
        command("kill", &["-KILL", &before.to_string()]).map(drop)
    })?;
    println!("ok: it ends with its server");
    end_by(&seat, &monitor, || {
        let id = crate::seat::user_session()?.context("there is no session")?;
        command("loginctl", &["terminate-session", id.id()]).map(drop)
    })?;
    println!("ok: it ends when somebody ends it");
    log_in_to(X_SERVER, &seat, &monitor)?;
    seat.desktop()?;
    log_out_and_watch(&seat, &monitor)?;
    println!("ok: and the next one works");
    Ok(())
}

/// One more session, with another end.
fn end_by(seat: &Seat, monitor: &Monitor, end: impl Fn() -> Result<()>) -> Result<()> {
    log_in_to(X_SERVER, seat, monitor)?;
    seat.desktop()?;
    end()?;
    wait_for("the session is over", no_user_session)?;
    seat.wait_for_front(crate::seat::LOGIN_VT)?;
    monitor.wait_for(crate::picture::GREETER)?;
    expect_nothing_left()?;
    fs::remove_file(inside::REPORT)?;
    Ok(())
}

fn server() -> Result<u32> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")?.flatten() {
        let Some(id) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
        if fs::read_link(entry.path().join("exe")).is_ok_and(|exe| exe == std::path::Path::new(SERVER)) {
            found.push(id);
        }
    }
    match found[..] {
        [one] => Ok(one),
        _ => bail!("not one X server, but these: {found:?}"),
    }
}

fn expect_nothing_left() -> Result<()> {
    wait_for("the X server is gone", || Ok(server().is_err()))?;
    ensure!(processes(&["/share/bin/mrrp-scenarios", DESKTOP])?.is_empty(), "the desktop is still there");
    let keys = fs::read_dir("/run/user/1000")
        .map(|files| files.flatten().filter(|file| file.file_name().to_string_lossy().contains("xauthority")).count());
    ensure!(keys.unwrap_or(0) == 0, "its key is still there");
    Ok(())
}

/// The desktop: one window over all of the screen. Super+M ends it, as it
/// does with the other one.
pub fn desktop() -> Result<()> {
    let mut seen = File::create(SEEN)?;
    for (name, value) in std::env::vars() {
        writeln!(seen, "{name}={value}")?;
    }
    let (connection, screen) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen];
    let root = screen.root;

    let display = std::env::var("DISPLAY")?;
    let number = display.trim_start_matches(':');
    let (stranger, _) = DefaultStream::from_unix_stream(UnixStream::connect(format!("/tmp/.X11-unix/X{number}"))?)?;
    let stranger = RustConnection::connect_to_stream_with_auth_info(stranger, 0, Vec::new(), Vec::new());
    writeln!(seen, "a stranger: {}", if stranger.is_err() { "refused" } else { "let in" })?;

    // Nothing has been drawn yet, so this is what was there before.
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let picture = connection.get_image(ImageFormat::Z_PIXMAP, root, 0, 0, width, height, u32::MAX)?.reply()?;
    let visible = picture.data.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] != [0, 0, 0]);
    writeln!(seen, "{}", if visible { VISIBLE } else { "the login screen: gone" })?;

    let window = connection.generate_id()?;
    let settings = CreateWindowAux::new().background_pixel(0x0030_6050).event_mask(EventMask::EXPOSURE);
    let (class, visual) = (WindowClass::INPUT_OUTPUT, screen.root_visual);
    connection.create_window(screen.root_depth, window, root, 0, 0, width, height, 0, class, visual, &settings)?;
    connection.map_window(window)?;
    // Evdev's numbers, and 8 more.
    let key = u8::try_from(M)? + 8;
    connection.grab_key(false, root, ModMask::M4, key, GrabMode::ASYNC, GrabMode::ASYNC)?;
    connection.flush()?;
    let mut reported = false;
    loop {
        match connection.wait_for_event()? {
            Event::Expose(_) if !reported => {
                reported = true;
                inside::run()?;
            }
            Event::KeyPress(press) if press.detail == key && press.state.contains(KeyButMask::MOD4) => return Ok(()),
            _ => {}
        }
    }
}
