# Mrrp's documentation

## Using Mrrp

| To… | Read |
| --- | --- |
| Install Mrrp, try it without giving up SDDM, update it, or go back | [Installing](install.md) |
| Get back in when the login screen does not work, or find out what went wrong | [Troubleshooting](troubleshooting.md) |
| Change how it behaves: users, sessions, monitors, keyboard, autologin | [Configuration](configuration.md) |
| Look up a command, or a key on the login screen | [Commands and keys](commands.md) |
| Change how it looks, or write a theme | [Themes](themes.md) |
| Bring a theme over from SDDM | [Porting an SDDM theme](porting-sddm-themes.md) |
| Use tuigreet, Quickshell or another greetd greeter as the login screen | [Other greeter programs](other-greeters.md) |
| Check that Mrrp works on a certain computer | [Hardware tests](hardware.md) |

## Working on Mrrp

| To… | Read |
| --- | --- |
| Build it, run it in the virtual machine, and find your way around the code | [Development](development/README.md) |
| See what is tested and how, or look into the test VM | [Testing](development/testing.md) |
| Change what the packages install, or the systemd unit | [Packaging](development/packaging.md) |
| See what is done, what comes next and what could go wrong | [Roadmap](development/roadmap.md) |
| Read what each milestone took, and what to watch out for | [Milestones](development/milestones.md) |
| Review the part that runs as root | [Notes for a security review](development/review.md) |

## How it works, and why

| Part | What it explains |
| --- | --- |
| [Overview](design/README.md) | Goals, the key decisions with what was rejected, what the prototypes showed |
| [Architecture](design/architecture.md) | The processes, the messages between them, the seat's state machine, the way of a login |
| [Authentication](design/authentication.md) | PAM: the conversation, the PAM files, the binding |
| [Users and sessions](design/sessions.md) | Session files, the session's environment, the session worker |
| [The handoff](design/handoff.md) | From the login screen to the desktop without a gap, logout, the boot splash, VT rules |
| [Memory](design/memory.md) | The budget, what was measured, how it stays small |
| [Rendering](design/rendering.md) | Monitors, frames, CPU or GPU, images and fonts, how a theme is loaded |
| [Input](design/input.md) | The greeter's event loop, keyboard, pointer, accessibility |
| [Settings, state and control](design/state-and-control.md) | The configuration parser, what Mrrp remembers, the control socket |
| [Security](design/security.md) | The threat model, the greeter's sandbox, lessons from other display managers |
| [Robustness](design/robustness.md) | What happens when something fails, how a session outlives the daemon, the text greeter, logs |
| [References](design/references.md) | Versions, manuals, libraries, prior art, security reviews |

## Words used here

| Word | Meaning |
| --- | --- |
| Greeter | The program that draws the login screen |
| Daemon | `mrrpd`, the small root process that is always there |
| Worker | `mrrpd worker`, one for each session: it talks to PAM and starts the session |
| Session | What runs after a login: a desktop or a compositor, such as Plasma or Mango |
| VT | A virtual terminal, as reached with Ctrl+Alt+F1 to F12. The login screen has VT 1 |
| Handoff | The moment between the login screen and the desktop |
| M0 to M8 | The [milestones](development/roadmap.md) on the way to 1.0 |
