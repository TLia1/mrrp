# Roadmap

Nine milestones lead from an empty workspace to 1.0. Each one ends in something you can use, and its gate is the definition of done. You can log in with Mrrp from M1, and it replaces SDDM on the laptop at M7.

**Everything that can be built is there, up to M8.** The gates that are open need real computers and other people. [Milestones](milestones.md) has the steps of each one, and what to watch out for.

| Milestone | Scope | Gate |
| --- | --- | --- |
| M0 · Foundations | Workspace, CI, the test VM, VT functions | `cargo xtask vm --shell` gives a root prompt in under 10 s |
| M1 · First login | PAM, worker, daemon, text greeter, VT switching | Log in to Mango from a text prompt, in the VM and on a spare VT of the laptop |
| M2 · Configuration, users, sessions | `mrrp.toml`, session files, `mrrp-exec`, state machine, autologin | Nothing hard-coded is left; errors show line and column |
| M3 · Graphical greeter | KMS output, Slint platform, input, hotplug, built-in theme | First frame in under 400 ms on the laptop; survives suspend and unplugging a monitor |
| M4 · Handoff | Last frame held, failure path, Plymouth, gap monitor, fault injection | 100 logins in the VM without a gap; `stall` passes |
| M5 · Themes | Options, parts library, image preparation, sandbox, preview, bridge for other greeters | Changing the theme is one line; the Penumbra theme is ported |
| M6 · Small and permanent | Greeter on demand, descriptor store, control socket, memory tests | The memory budget holds; killing the daemon or a worker harms no running session |
| **M7 · Daily driver** (open) | Package, `mrrp doctor`, hardware checklist | **Mrrp is the laptop's only display manager for two weeks** |
| **M8 · Hardening and 1.0** (open) | seccomp, X11 sessions, fingerprint, D-Bus, translations, other distributions | **1.0 release; every machine in the test list passes the checklist** |

The handoff (M4) comes before themes (M5) on purpose. It is the hardest part, and the most expensive to change later.

## Risks

The largest risk is that everything about displays has only been tried in a VM. M3, M4 and M7 have their gates on the laptop for that reason, and all three are still open. The [checklist](../hardware.md) covers them.

| Risk | Effect | Mitigation |
| --- | --- | --- |
| Real GPUs behave differently from the VM's virtual one, above all NVIDIA's | Gaps, or a frozen picture during the handoff | Gates on the laptop in M3 and M4; text greeter; SDDM stays installed until M7 |
| Locking yourself out during development | No login | VM first, then a spare VT; text login after five failures; the boot parameter |
| Slint changes its language or its behaviour | Themes break with an update | Exact version, editions, golden images, the `api` number |
| The font collection function is marked unstable in Slint | A build error after an upgrade | One small module uses it |
| The CPU renderer limits themes | Some SDDM effects are missing | Prepared blurred images, the GPU renderer |
| PAM stacks differ between distributions | Logins or keyrings fail | One set of files per distribution, `mrrp doctor` |
| Large PAM or NSS modules, such as sssd | A worker above the budget | The budget applies to the default stack; `mrrp status` shows the real figure |
| The theme engine keeps growing | 1.0 never ships | The parts library is fixed for 1.0; new parts come after |
