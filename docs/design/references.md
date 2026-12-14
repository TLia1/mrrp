# References

Statements about logind, the kernel's VT code, greetd, SDDM, GDM and Slint come from their source code: systemd 262, Linux 7.3.8, greetd (26 November 2026), SDDM (18 November 2026), GDM 51 and Slint 1.19.1. Crate versions are those that `Cargo.lock` had on 14 December 2026. The PAM files for Fedora and Debian follow those of GDM and SDDM there. Those for openSUSE, the part for SELinux and what real fingerprint readers do come from documentation only, and have not been tried.

| Crate | Version | Crate | Version |
| --- | --- | --- | --- |
| `slint`, `slint-interpreter` | 1.19.1 | `serde` | 1.0.230 |
| `drm` | 0.15.0 | `toml` | 1.2.3 |
| `x11rb` | 0.13.2 | `postcard` | 1.2.0 |
| `input` | 0.10.0 | `zeroize` | 1.9.2 |
| `xkbcommon` | 0.9.0 | `landlock` | 0.4.8 |
| `libseat` | 0.2.4 | `serde_json` | 1.0.157 |
| `udev` | 0.9.3 | `greetd_ipc` | 0.10.3 |
| `xcursor` | 0.3.12 | `zbus` | 5.19.0 |
| `winit` | 0.30.13 | `softbuffer` | 0.4.8 |
| `rustix` | 1.1.6 | `proptest` | 1.12.0 |
| `libc` | 0.2.191 | `image` | 0.25.10 |
| `anyhow` | 1.0.105 | `clap` | 4.6.10 |

**Specifications and manuals**

- [logind's D-Bus interface](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html) and [pam_systemd](https://www.freedesktop.org/software/systemd/man/latest/pam_systemd.html)
- [systemd's file descriptor store](https://systemd.io/FILE_DESCRIPTOR_STORE/) and [service options](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html)
- [Virtual terminal ioctls](https://man7.org/linux/man-pages/man2/ioctl_vt.2.html) and [console ioctls](https://man7.org/linux/man-pages/man2/ioctl_console.2.html)
- [PAM conversations](https://man7.org/linux/man-pages/man3/pam_conv.3.html) and [pam_fail_delay](https://man7.org/linux/man-pages/man3/pam_fail_delay.3.html)
- [Kernel mode setting](https://docs.kernel.org/gpu/drm-kms.html), [landlock](https://docs.kernel.org/userspace-api/landlock.html) and [seccomp](https://man7.org/linux/man-pages/man2/seccomp.2.html)
- [Desktop Entry specification](https://specifications.freedesktop.org/desktop-entry-spec/latest/)
- [QEMU's QMP reference](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html)

**Libraries**

- [Slint](https://github.com/slint-ui/slint): [language](https://docs.slint.dev/latest/docs/slint/), [platform API](https://docs.rs/slint/latest/slint/platform/), [interpreter](https://docs.rs/slint-interpreter/latest/slint_interpreter/)
- [drm-rs](https://github.com/Smithay/drm-rs), [input.rs](https://github.com/Smithay/input.rs), [xkbcommon-rs](https://github.com/rust-x-bindings/xkbcommon-rs), [libseat-rs](https://github.com/PolyMeilex/libseat-rs), [rust-landlock](https://github.com/landlock-lsm/rust-landlock)

**Prior art worth reading** (for ideas; mind the licences before copying)

- [greetd](https://git.sr.ht/~kennylevinsen/greetd): small and clear, the best first read; its protocol and [its greeters](https://wiki.archlinux.org/title/Greetd)
- [SDDM](https://github.com/sddm/sddm): themes, and how sessions get their environment
- [GDM](https://gitlab.gnome.org/GNOME/gdm): Plymouth handoff, several PAM methods at once, waiting for graphics
- [cosmic-greeter](https://github.com/pop-os/cosmic-greeter), [lemurs](https://github.com/coastalwhite/lemurs) and [ly](https://codeberg.org/fairyglade/ly)
- [Fedora's move to Plasma Login Manager](https://fedoraproject.org/wiki/Changes/PlasmaLoginManager)

**Security reviews** (by the openSUSE security team)

- [cosmic-greeter, CVE-2026-25704](https://security.opensuse.org/2026/04/16/cosmic-greeter.html)
- [plasma-login-manager, CVE-2026-25710](https://security.opensuse.org/2026/04/27/plasma-login-manager.html)
- [lightdm-kde-greeter, CVE-2025-62876](https://security.opensuse.org/2025/11/13/lightdm-kde-greeter-auth-helper.html)
