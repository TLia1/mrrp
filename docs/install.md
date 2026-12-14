# Installing

Mrrp can be tried [in a virtual machine](development/README.md#running-it), then on a spare VT next to the display manager you have, and only then take its place. So far it has only been tried in a virtual machine, so keep SDDM installed for as long as you are not sure, and read [how to get back in](troubleshooting.md#getting-back-in) before you need it.

- [Trying it on a spare VT](#trying-it-on-a-spare-vt)
- [Making it the default](#making-it-the-default)
- [Updating](#updating)
- [Fedora, Debian and openSUSE](#fedora-debian-and-opensuse)
- [Going back to SDDM](#going-back-to-sddm)

You need Linux with systemd 254 or later. There is a package for Arch only. For others, there are PAM files and [a way to install it without a package](#fedora-debian-and-opensuse), which nobody has tried yet.

All commands are for a copy of this repository, in its folder.

## Trying it on a spare VT

This starts the development build as a system service with its login screen on VT 8. The display manager that is running stays as it is.

1. Build the programs:

    ```bash
    cargo build --release --package mrrpd --package mrrp-greeter
    ```

2. Copy them to a place that every user can read. `mrrp-exec` runs as the user who logs in, so it cannot stay in a home folder that is closed to others:

    ```bash
    sudo install -D -t /usr/local/lib/mrrp target/release/mrrpd target/release/mrrp-exec target/release/mrrp-greeter
    ```

3. Install the PAM files:

    ```bash
    sudo install -m644 -t /etc/pam.d packaging/pam.d/mrrp packaging/pam.d/mrrp-greeter packaging/pam.d/mrrp-autologin
    ```

4. Create the `mrrp` user and its folder:

    ```bash
    sudo systemd-sysusers "$PWD/packaging/sysusers.d/mrrp.conf" && sudo systemd-tmpfiles --create "$PWD/packaging/tmpfiles.d/mrrp.conf"
    ```

5. Create a second user to log in as. Your own user already has a session, so Mrrp would only switch back to it:

    ```bash
    sudo useradd --create-home mrrptest && sudo passwd mrrptest
    ```

6. Start it:

    ```bash
    sudo systemd-run --unit=mrrp-dev --service-type=notify --property=KeyringMode=inherit --property=FileDescriptorStoreMax=64 /usr/local/lib/mrrp/mrrpd --vt 8
    ```

Ctrl+Alt+F8 shows the login screen. With `--vt`, the daemon leaves VT 1 and the boot splash alone. With `--text` as well, it shows the text greeter.

This is what the greeter says, with the time of its first frame:

```bash
journalctl --boot --identifier=mrrpd --identifier=mrrp-greeter
```

And this ends it:

```bash
sudo systemctl stop mrrp-dev
```

[Hardware tests](hardware.md#on-a-spare-vt) has more to try before you go on.

## Making it the default

1. If you have tried it on a spare VT, remove what that has left. pacman does not replace files that it has not installed:

    ```bash
    sudo systemctl stop mrrp-dev
    ```

    ```bash
    sudo rm -r /usr/local/lib/mrrp /etc/pam.d/mrrp /etc/pam.d/mrrp-greeter /etc/pam.d/mrrp-autologin
    ```

2. Build and install the packages `mrrp-git` and, for those who write themes, `mrrp-preview-git`:

    ```bash
    install -Dm644 -t target/package packaging/PKGBUILD packaging/mrrp.install
    ```

    ```bash
    makepkg --dir target/package --syncdeps --install
    ```

    That builds what is on GitHub. To build what is committed in this folder, use this instead of the second command:

    ```bash
    env MRRP_SOURCE="git+file://$PWD" makepkg --dir target/package --syncdeps --install
    ```

3. Keep your settings from SDDM. `mrrp import-sddm` alone shows [what they become](configuration.md#coming-from-sddm):

    ```bash
    mrrp import-sddm | sudo install -Dm644 /dev/stdin /etc/mrrp/mrrp.toml
    ```

4. Let Mrrp look at the computer. Go on only if this finds no error. A warning that SDDM starts with the computer is right at this point:

    ```bash
    mrrp doctor
    ```

5. Switch. Both units provide `display-manager.service`, so only one can be enabled:

    ```bash
    sudo systemctl disable sddm.service
    ```

    ```bash
    sudo systemctl enable mrrp.service
    ```

The change takes effect at the next boot. Then go through the [checklist](hardware.md#testing-a-machine).

## Updating

Nothing restarts Mrrp by itself after an update of the package. This starts the new version, and sessions go on:

```bash
sudo systemctl restart mrrp.service
```

Do it soon: a new login screen may not understand the old daemon, and then only the text greeter is left. If the libraries that Mrrp was built with have been replaced by later versions, build the package again. `mrrp doctor` finds both.

## Fedora, Debian and openSUSE

**Nobody has done this yet.** The [PAM files](design/authentication.md#pam-files) for the three have logged users in in the test VM, next to copies of what each distribution has in its shared files, and that is all. Try it in a virtual machine with the real distribution first, and keep a root shell open.

1. Install the [libraries that Mrrp is built with](development/README.md#what-you-need).

2. Build it, and lay it out with the PAM files for `fedora`, `debian` or `opensuse`:

    ```bash
    cargo xtask dist --for fedora
    ```

3. Copy it to the system. Nothing there has these names already:

    ```bash
    sudo cp --recursive --no-preserve=ownership target/dist/mrrp/etc target/dist/mrrp/usr /
    ```

4. Create Mrrp's users and folders, as a package would:

    ```bash
    sudo systemd-sysusers mrrp.conf && sudo systemd-tmpfiles --create mrrp.conf && sudo systemctl daemon-reload
    ```

5. With [SELinux](#selinux), install Mrrp's part of the policy.

6. Go on with [step 3 above](#making-it-the-default). These two decide in another way which display manager starts, so use `enable --force` there: Debian with `/etc/X11/default-display-manager`, and openSUSE with `/etc/sysconfig/displaymanager`.

`mrrp doctor` follows the PAM files through what they include, and says if a module is missing or if systemd is too old for something in them.

### SELinux

Fedora uses it, and so do new installations of openSUSE. A display manager has to run in the domain `xdm_t`, and to start sessions in the domain of the user. The second is what `pam_selinux.so` in the PAM files is for, and the first needs [two files](../packaging/selinux/mrrp.fc) that say what Mrrp's programs are. They need the package `selinux-policy-devel`:

```bash
install -Dm644 -t target/selinux packaging/selinux/mrrp.te packaging/selinux/mrrp.fc && make -C target/selinux -f /usr/share/selinux/devel/Makefile mrrp.pp
```

```bash
sudo semodule --install target/selinux/mrrp.pp
```

```bash
sudo restorecon -RFv /usr/lib/mrrp /var/lib/mrrp /var/cache/mrrp /run/mrrp
```

For the first attempt, `sudo setenforce 0` until the next boot lets everything pass and still writes down what would have been refused. After a login, a logout, a user switch and an unlocked keyring, these three say whether it is right:

```bash
ps -eo label,user,args | grep -E 'mrrp|xdm_t' | grep -v grep
```

```bash
id --context
```

```bash
sudo ausearch --message avc --start boot --interpret
```

The daemon, its workers and the login screen belong in `xdm_t`. `id`, in a terminal of the desktop, must say the same as after a login with another display manager, usually `unconfined_t`. The last one must not name Mrrp.

## Going back to SDDM

```bash
sudo systemctl disable mrrp.service && sudo systemctl enable sddm.service && systemctl reboot
```

If you cannot log in to type that, see [Getting back in](troubleshooting.md#getting-back-in).
