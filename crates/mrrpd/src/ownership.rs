//! How the daemon and its workers own a VT on which nobody may see a text
//! console: the login screen's while there is none, and a session's before
//! and after its compositor has it (docs/design/handoff.md, "Rules").

use std::ffi::c_int;
use std::io;

use mrrp_sys::vt::{Display, Switching, Vt};
use mrrp_sys::{log, signals};

/// Takes a VT for this process, which has blocked the two signals of
/// [`signals::for_vt`], and passes them on to [`answer`].
pub fn take(vt: &Vt) -> io::Result<()> {
    let (release, acquire) = signals::for_vt();
    log!("VT {}: graphics mode, owned by process {}", vt.number(), std::process::id());
    vt.set_display(Display::Graphics)?;
    vt.set_switching(Switching::Process { release, acquire })
}

/// Lets the kernel switch whenever it asks. Other signals are ignored.
pub fn answer(vt: &Vt, signal: c_int) {
    let (release, acquire) = signals::for_vt();
    let result = if signal == release {
        vt.allow_switch()
    } else if signal == acquire {
        vt.acknowledge()
    } else {
        return;
    };
    // It may have changed its mind, or logind may own the VT by now.
    if let Err(e) = result {
        log!("VT {}: answering the kernel: {e}", vt.number());
    }
}

/// Leaves a VT as a text login would want to find it. While it is in front,
/// this makes the console flash up.
pub fn give_back(vt: &Vt) {
    log!("VT {}: text mode, the kernel switches", vt.number());
    let result = vt.reset_text().and(vt.set_display(Display::Text)).and(vt.set_switching(Switching::Auto));
    if let Err(e) = result {
        log!("giving VT {} back: {e}", vt.number());
    }
}

/// Graphics mode without an owner: the kernel ignores every switch.
pub fn is_stuck(vt: &Vt) -> bool {
    matches!((vt.display(), vt.switches_by_itself()), (Ok(Display::Graphics), Ok(true)))
}
