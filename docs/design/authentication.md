# Authentication

PAM does all the checking, inside the worker, and Mrrp only carries its questions to the login screen and the answers back. Nothing assumes that the question is "Password:", so one-time codes, expired passwords and fingerprint messages need no special code.

*(VM)* and *(laptop)* say [where something was measured](README.md#where-the-numbers-come-from).

## The conversation

1. The greeter sends `Begin` as soon as a user is selected, not when a password has been typed.
2. The daemon starts a worker and gives both sides one end of a new socket.
3. The worker calls `pam_authenticate`. Each question arrives in the greeter as a `Prompt` and shows up in the theme as `Mrrp.prompt` and `Mrrp.prompt-secret`.
4. After success, the worker calls `pam_acct_mgmt`. If the password has expired, it calls `pam_chauthtok`, whose questions take the same route.
5. The worker reads `PAM_USER` back, because modules may change the name, and tells the daemon who logged in.

## Three rules that are easy to get wrong

Each was tested against Arch's default PAM stack *(VM)*.

| Rule | What happens otherwise |
| --- | --- |
| Cancel by killing the worker, never by returning an error from the conversation | The error counts as a failed attempt in `pam_faillock` and takes 2.5 s. Three cancelled prompts lock the account for 10 minutes. A killed worker leaves no record |
| Set `PAM_FAIL_DELAY` to a callback | A wrong password is reported after about 2 s, because libpam sleeps. With the callback the worker knows after 10 ms, and is told how long to wait |
| Keep the delay anyway | The login screen says "wrong password" at once, and the daemon starts no new attempt before the delay has passed |

`PAM_FAIL_DELAY` belongs to Linux-PAM. The callback receives the delay in microseconds, and the program that installs it becomes responsible for applying it.

## PAM files

Each distribution splits its rules into shared files in a way of its own, so each needs its own files: [`packaging/pam.d`](../../packaging/pam.d) is for Arch, and [below](#other-distributions) are three more. This is `/etc/pam.d/mrrp`, for Arch:

```text
#%PAM-1.0
auth        include     system-login
-auth       optional    pam_gnome_keyring.so
-auth       optional    pam_kwallet5.so
account     include     system-login
password    include     system-login
-password   optional    pam_gnome_keyring.so use_authtok
session     include     system-login
-session    optional    pam_gnome_keyring.so auto_start
-session    optional    pam_kwallet5.so auto_start
```

`/etc/pam.d/mrrp-greeter` logs the `mrrp` user in without a password, and only root can start it:

```text
#%PAM-1.0
auth        required    pam_permit.so
account     required    pam_permit.so
password    required    pam_deny.so
session     optional    pam_loginuid.so
session     required    pam_systemd.so class=user-light
```

- `system-login` already brings `pam_loginuid`, `pam_keyinit`, `pam_systemd` and `pam_env` on Arch. Packages ship these files, and Mrrp compiles none in.
- The `-` in front of a line means that a module that is not installed is skipped silently.
- `class=user-light` keeps logind from starting a `systemd --user` for the login screen (see [Memory](memory.md#the-greeters-hidden-companion)). It needs systemd 258; older systems use `class=greeter`. The worker must leave `XDG_SESSION_CLASS` unset here, because the variable wins over the file.
- `mrrp-fingerprint` is only used with [`users.beside_password`](#several-methods-at-once).
- `mrrp-autologin` replaces the password check with `pam_permit` but keeps `pam_nologin`, `pam_shells` and `pam_faillock preauth`. On an encrypted disk, `pam_systemd_loadkey.so` passes the disk's passphrase on, so that the keyring opens without a password if the two are the same.

Autologin happens once after the computer was started, and after each logout with `autologin.again`. A note in `/run/mrrp` tells a daemon that was restarted, or started after an update, that the first time is over. While the autologin is under way, the login screen says so, and Esc stops it. If it fails, for example because the password has expired, the login screen says why and asks for a name.

### Other distributions

| For | Shared files | Different from Arch |
| --- | --- | --- |
| Fedora: [`pam.d-fedora`](../../packaging/pam.d-fedora) | `password-auth`, `fingerprint-auth`, `postlogin`, by authselect | `substack` instead of `include`: the password is `sufficient` there, and would end the rules before the keyring hears of it. `pam_selinux.so` before and after `pam_loginuid.so` |
| Debian: [`pam.d-debian`](../../packaging/pam.d-debian) | `common-*`, by pam-auth-update | `@include`, which only Debian's libpam knows. The language comes from `/etc/default/locale` |
| openSUSE: [`pam.d-opensuse`](../../packaging/pam.d-opensuse) | `common-*`, by pam-config | The keyrings in `common-session` are for a few display managers by name, so Mrrp's files have them again |

- They follow what GDM and SDDM have there. For openSUSE, only its shared files could be read, in SUSE's security guide.
- `mrrp-greeter` asks for `class=greeter`, because Debian 13 and openSUSE Leap 16 have a systemd before 258. That costs a `systemd --user` for the login screen.
- Where the password's rules have `pam_fprintd.so` in them, everybody waits for a finger before they can type. With `users.beside_password`, take it out there: `mrrp doctor` says so, and the files for `mrrp-fingerprint` say how.
- The VM has logged in with all three *(VM)*, with stand-ins for the shared files and without SELinux, which Arch does not have. None has been tried on its own distribution yet. [Installing](../install.md#fedora-debian-and-opensuse) says how.

### The keyring at an autologin

Nobody types a password, so there is none to open the keyring with, and every program that wants a secret asks for it. On an encrypted disk, somebody has typed a passphrase a moment ago. systemd-cryptsetup leaves it in the keyring of the kernel, `pam_systemd_loadkey.so` takes it from there, and `pam_gnome_keyring.so` and `pam_kwallet5.so` try it. GNOME's was tried *(VM)*, KWallet's was not. It needs three things:

- **The passphrase of the disk is the password of the user**, or rather of their keyring. With another one the user is logged in all the same, and the keyring stays locked *(VM)*.
- **Somebody has typed it.** A disk that the TPM or a security key opens leaves no passphrase.
- **`KeyringMode=inherit` in the unit.** Otherwise systemd gives the service a keyring of its own, and the module finds nothing.

The kernel forgets the passphrase after a few minutes, so this is for the first login after a boot. `autologin.again` does not open the keyring later, but it may still be open then.

## The binding

`mrrp-sys` declares the 13 functions it needs and wraps them in one `Transaction` type. What the wrapper must get right:

- The array of replies is allocated with `calloc` and each answer with `malloc`, because PAM frees them.
- The conversation data must not move while the transaction lives, so it is boxed.
- A panic must not unwind into C. The callbacks are `extern "C"` functions, in which Rust turns a panic into an abort. That is also the right end for an attempt: a worker that is gone leaves no record in `pam_faillock`.
- Answers use `Zeroizing`, and the worker sets `PR_SET_DUMPABLE` to 0 before the first question, so a crash cannot write a password to disk.

## Several methods at once

A fingerprint reader blocks `pam_authenticate` until a finger arrives, so a password typed meanwhile would be ignored. GDM's answer is to run one transaction per method at the same time, each with its own PAM service. Mrrp does the same: each method is a worker of its own, the first one that PAM is content with opens the session, and the daemon kills the others.

`users.beside_password` in `mrrp.toml` lists the methods. `"fingerprint"` stands for the rules in `/etc/pam.d/mrrp-fingerprint`, and any other name works the same way with its own file. `greeter` and `autologin` are refused, because the rules of those two let anybody in.

- **The password is the main way in.** The attempt lasts as long as its worker does. What happens to another method never ends it, and never counts as a wrong password.
- **A method has nobody to ask.** What its modules say ("Place your finger on the reader") is shown where a theme shows messages. If a module asks a question, the worker gives up and says so in the journal.
- **A refusal has a price.** After a wrong finger, the method waits for PAM's delay, or for 1 s if PAM wants none. After three it is over until the next attempt, and a new attempt waits for the delay too, so starting over is no way around it.
- **A method that gives up within 5 s does not work here**: there is no reader, or the user has shown it no finger. It is not tried again for this attempt. One that gives up later has only waited long enough, and starts again.
- **Only for Mrrp's own graphical login screen.** The text login screen and greetd's greeters have no place for a second conversation.

Two things to know before turning it on:

- A finger opens no keyring. GNOME Keyring and KWallet are encrypted with the password, and nobody has typed one. The desktop asks for it when a program wants a secret.
- In `mrrp-fingerprint`, `pam_fprintd.so` must not have a `-` in front. PAM would skip the line if the module were missing, and the rest of the file lets everybody in. `mrrp doctor` says when the module is missing.

The test VM has no reader, so a script stands in for one there *(VM)*. Nobody has tried it with a real reader yet.
