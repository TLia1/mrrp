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

They are in [`packaging/pam.d`](../../packaging/pam.d). This is `/etc/pam.d/mrrp`, for Arch:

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

- `system-login` already brings `pam_loginuid`, `pam_keyinit`, `pam_systemd` and `pam_env` on Arch. Other distributions need their own files, so packages ship them and Mrrp compiles none in.
- The `-` in front of a line means that a module that is not installed is skipped silently.
- `class=user-light` keeps logind from starting a `systemd --user` for the login screen (see [Memory](memory.md#the-greeters-hidden-companion)). It needs systemd 258; older systems use `class=greeter`. The worker must leave `XDG_SESSION_CLASS` unset here, because the variable wins over the file.
- `mrrp-autologin` replaces the password check with `pam_permit` but keeps `pam_nologin`, `pam_shells` and `pam_faillock preauth`. On an encrypted disk, `pam_systemd_loadkey.so` passes the disk's passphrase on, so that the keyring opens without a password if the two are the same.

Autologin happens once after the computer was started, and after each logout with `autologin.again`. A note in `/run/mrrp` tells a daemon that was restarted, or started after an update, that the first time is over. While the autologin is under way, the login screen says so, and Esc stops it. If it fails, for example because the password has expired, the login screen says why and asks for a name.

## The binding

`mrrp-sys` declares the 13 functions it needs and wraps them in one `Transaction` type. What the wrapper must get right:

- The array of replies is allocated with `calloc` and each answer with `malloc`, because PAM frees them.
- The conversation data must not move while the transaction lives, so it is boxed.
- A panic must not unwind into C. The callbacks are `extern "C"` functions, in which Rust turns a panic into an abort. That is also the right end for an attempt: a worker that is gone leaves no record in `pam_faillock`.
- Answers use `Zeroizing`, and the worker sets `PR_SET_DUMPABLE` to 0 before the first question, so a crash cannot write a password to disk.

## Several methods at once

A fingerprint reader blocks `pam_authenticate` until a finger arrives, so a password typed meanwhile would be ignored. GDM's answer is to run one transaction per method at the same time, each with its own PAM service. Mrrp's design already fits: several workers for one greeter, the first to succeed opens the session, the others are killed. This comes with [M8](../development/milestones.md#m8--hardening-and-10).
