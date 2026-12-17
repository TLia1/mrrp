# Packaging

The package is called `mrrp` and installs:

| Path | Contents |
| --- | --- |
| `/usr/bin/mrrp` | The command |
| `/usr/lib/mrrp/` | `mrrpd`, `mrrp-exec`, `mrrp-greeter`, `mrrp-greetd`, `mrrp-dbus`, and `mrrp.toml` with every setting |
| `/usr/share/mrrp/themes/` | Bundled themes |
| `/usr/lib/systemd/system/` | `mrrp.service`, the unit, and `mrrp-dbus.service`, which the bus starts when somebody asks |
| `/usr/share/dbus-1/` | What the bus has to know: `system.d/mrrp.conf` and `system-services/org.freedesktop.DisplayManager.service` |
| `/usr/lib/sysusers.d/mrrp.conf` | The users `mrrp`, for the login screen, and `mrrp-dbus` |
| `/usr/lib/tmpfiles.d/mrrp.conf` | `d /var/cache/mrrp 0700 mrrp mrrp 30d`: prepared images that nobody has used for a month go |
| `/usr/share/man/` | `mrrp(1)`, `mrrp.toml(5)`, `mrrp-theme(5)`, `mrrpd(8)`, and `mrrp-preview(1)` with that program. Tests compare them with the commands, options and settings there are |
| `/etc/pam.d/` | `mrrp`, `mrrp-greeter`, `mrrp-autologin`, `mrrp-fingerprint`. [Each distribution](../design/authentication.md#other-distributions) has its own |

`mrrp-preview` is a separate package, because it needs a desktop's libraries. On Arch, the dependencies are `pam`, `systemd`, `seatd` (for libseat), `libinput`, `libxkbcommon` and `fontconfig`.

## The package for Arch

[`packaging/PKGBUILD`](../../packaging/PKGBUILD) makes both for Arch, as `mrrp-git` and `mrrp-preview-git`. The list of files is in `xtask/src/dist.rs` and nowhere else: `cargo xtask dist` lays them out, the PKGBUILD packs the result, and the `package` scenario installs the same in the VM. `MRRP_SOURCE` names another repository than the one on GitHub.

- systemd's pacman hooks create the user and the folder for pictures, and make the unit known. The install script fills the font cache.
- Nothing enables or restarts the service. After an update, the old daemon goes on until somebody restarts it, and `pacman` and `mrrp doctor` say so.
- What an administrator has changed in `/etc/pam.d` stays: the files are in `backup=()`.

## For other distributions

`cargo xtask dist --for fedora` (or `debian`, `opensuse`) lays out the same files with the PAM files for that one, and a package can take them from there. What is left to its packager: the users and folders, which systemd's own macros or hooks create from the two files in `/usr/lib`, the font cache, the [policy for SELinux](../install.md#selinux), and openSUSE's wish to have PAM files in `/usr/lib/pam.d`, where `mrrp doctor` finds them too.

## Releases

Pushing a tag such as `v1.0.0` runs [`release.yml`](../../.github/workflows/release.yml): all of CI, then a check that the tag is the workspace's version, then `cargo xtask dist` once for Arch and once for each of the others. The release on GitHub gets `mrrp-VERSION-x86_64-DISTRIBUTION.tar.gz` for each, `mrrp-preview-VERSION-x86_64.tar.gz`, and `SHA256SUMS`. Each tarball holds the files as they are installed, from `/`. They are built on Ubuntu 24.04, so they need its glibc (2.39) or a newer one.

After changing the version in `Cargo.toml`, run `cargo update --workspace`, and `cargo update -p mrrp-core` in `fuzz/`, so the lock files have it too: CI builds with `--locked`.

## The unit

This is [`packaging/mrrp.service`](../../packaging/mrrp.service):

```ini
[Unit]
Description=Mrrp display manager
After=systemd-user-sessions.service systemd-logind.service
# Mrrp ends the boot splash itself, when the login screen has been drawn.
Conflicts=getty@tty1.service plymouth-quit.service
After=getty@tty1.service plymouth-quit.service plymouth-start.service
# Never leave a machine without a way in, or with a splash in front of it.
OnFailure=getty@tty1.service plymouth-quit.service
StartLimitIntervalSec=30
StartLimitBurst=5

[Service]
Type=notify
ExecStart=/usr/lib/mrrp/mrrpd
# Reads the configuration again. Sessions, and a login screen in use, stay.
ExecReload=/usr/bin/kill -HUP $MAINPID
Restart=always
RestartSec=0
# Restart without passing through "failed", so OnFailure= fires only when Mrrp gives up.
RestartMode=direct
KillMode=mixed
# Mrrp leaves its ends of the sessions' sockets with systemd, also while it is
# stopped, so that the next one can go on with them.
FileDescriptorStoreMax=64
FileDescriptorStorePreserve=yes
# For pam_systemd_loadkey and autologin on encrypted disks.
KeyringMode=inherit
StateDirectory=mrrp
# Says that an autologin has had its turn, so it lasts until the computer is
# switched off.
RuntimeDirectory=mrrp
RuntimeDirectoryPreserve=yes
# No NoNewPrivileges=, ProtectSystem=, PrivateTmp= or SystemCallFilter= here:
# every session is forked from this service and would inherit them.

[Install]
Alias=display-manager.service
```

[Why the service itself is not sandboxed](../design/security.md#why-the-service-itself-is-not-sandboxed) and [How a session outlives the daemon](../design/robustness.md#how-a-session-outlives-the-daemon) explain the less usual lines.
