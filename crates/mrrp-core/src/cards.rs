//! How the kernel describes graphics cards in `/sys`, for the login screen
//! that chooses among them and for `mrrp doctor`.

/// The drivers for a picture that the firmware has set up. They vanish when
/// the real one loads.
pub const STAND_INS: [&str; 4] = ["simple-framebuffer", "efi-framebuffer", "vesa-framebuffer", "of-display"];

/// One of these files has a 1 in it for the card that the computer started
/// with. It belongs to the card or to a device further up.
pub const BOOT_MARKS: [&str; 2] = ["boot_display", "boot_vga"];
