//! Themes, good and bad. Nobody here can see which one is shown, so these go
//! by the journal, and by the one thing that counts: that the user gets in.

use std::fs;
use std::path::Path;

use anyhow::{Result, bail, ensure};

use crate::graphical::{count, greeter, is_gone, is_replaced, log_in, log_out, ready, start};
use crate::keyboard::{ALT, BACKSPACE, CTRL};
use crate::seat::{Seat, configure, configure_desktop, no_user_session, processes, run, wait_for, wait_longer};

const THEMES: &str = "/etc/mrrp/themes";
const MRRP_TOML: &str = "/etc/mrrp/mrrp.toml";

const WITH_DEFAULT_THEME: [&str; 2] = ["/share/bin/mrrp-greeter", "--default-theme"];

/// Enough to be a theme, with a place for what is wrong with it.
const THEME: &str = r#"
import { Mrrp, PowerAction } from "@mrrp";

export component Greeter inherits Window {
    background: #203040;
    forward-focus: keys;
    out property <int> number;

    // Each calls the one before twice, so the last one takes longer than
    // this computer will last, in no memory at all. Slint sees through it if
    // the first one does nothing.
    pure function f0(x: int) -> int { return Math.mod(x * 3 + 1, 1000); }
    FUNCTIONS

    keys := FocusScope {
        key-pressed(event) => {
            PRESSED
            return accept;
        }
    }
    Text { text: Mrrp.prompt + root.number; }
    init => { keys.focus(); INIT }
}
"#;

/// Another theme is one line, and Ctrl+Alt+Backspace gets rid of it.
pub fn themes() -> Result<()> {
    configure_desktop()?;
    configure(
        "[greeter]\ntheme = \"side-panel\"\n[theme_options]\naccent = \"#ff8000\"\nwallpaper = 3\nwalpaper = 1\n",
    )?;
    let seat = start()?;
    let first = greeter()?;
    ensure!(count("the theme is side-panel")? == 1, "it is not the theme from mrrp.toml");
    println!("ok: the theme from mrrp.toml");
    for place in ["mrrp.toml:5:13: error: ", "mrrp.toml:6:1: warning: "] {
        wait_for("the mistakes are in the journal", || Ok(count(place)? == 1))?;
    }
    println!("ok: options that it does not have, or not like that, are in the journal");

    let status = fs::read_to_string(format!("/proc/{first}/status"))?;
    ensure!(status.contains("NoNewPrivs:\t1"), "the login screen is not locked in:\n{status}");
    ensure!(status.contains("Seccomp:\t2"), "the login screen may make any system call:\n{status}");
    ensure!(count("sandbox")? == 0, "the sandbox is not complete");
    println!("ok: the login screen is in its sandbox");

    seat.keyboard.press(&[CTRL, ALT, BACKSPACE])?;
    let default = wait_for_default_theme()?;
    ensure!(processes(&WITH_DEFAULT_THEME)? == [default]);
    log_in(&seat)?;
    println!("ok: Ctrl+Alt+Backspace brings the default theme, and that lets the user in");
    wait_for("the login screen is gone", is_gone)?;
    log_out(&seat)?;
    wait_for("the next one has its theme", || Ok(count("the theme is side-panel")? == 2))?;
    ensure!(processes(&WITH_DEFAULT_THEME)?.is_empty(), "the next one has the default theme too");
    println!("ok: the next login screen has its theme again");

    let mrrp = |arguments: &[&str]| run("/share/bin/mrrp", &[&["theme"], arguments].concat());
    ensure!(mrrp(&["apply", "not-there"]).is_err(), "`mrrp theme apply` takes any theme");
    let before = fs::read_to_string(MRRP_TOML)?;
    mrrp(&["apply", "penumbra"])?;
    ensure!(fs::read_to_string(MRRP_TOML)? == before.replace("side-panel", "penumbra"), "it changes more than a name");
    let before = greeter()?;
    run("systemctl", &["restart", "mrrp.service"])?;
    wait_for("another login screen", || is_replaced(before))?;
    wait_for("it has the new theme", || Ok(count("the theme is penumbra")? == 1))?;
    wait_for("it is ready", journal_ends_ready)?;
    log_in(&seat)?;
    println!("ok: `mrrp theme apply` changes the theme, and nothing else");
    Ok(())
}

/// What cannot be shown at all is replaced at once, and the user told why.
pub fn broken() -> Result<()> {
    configure_desktop()?;
    write_theme("typo", &theme("", "let x = ;", ""))?;
    write_theme("empty", "export component Login inherits Window { }\n")?;
    let mut seat: Option<Seat> = None;
    for (name, why) in
        [("typo", "/etc/mrrp/themes/typo/theme.slint:17:21: error: "), ("empty", "Greeter"), ("not-there", "not-there")]
    {
        configure(&format!("[greeter]\ntheme = \"{name}\"\n"))?;
        let now = match seat.take() {
            None => start()?,
            Some(seat) => {
                let before = greeter()?;
                // Before the next one can have written anything.
                let ready = count("ready after ")?;
                run("systemctl", &["restart", "mrrp.service"])?;
                wait_for("another login screen", || is_replaced(before))?;
                wait_for("it is ready", || Ok(count("ready after ")? > ready))?;
                seat
            }
        };
        ensure!(count(why)? >= 1, "the journal does not say {why:?}");
        // It says so itself: no other process is needed.
        ensure!(processes(&WITH_DEFAULT_THEME)?.is_empty(), "the login screen has failed");
        log_in(&now)?;
        log_out(&now)?;
        println!("ok: {name}: the default theme instead, and the user gets in");
        seat = Some(now);
    }
    Ok(())
}

/// Themes that never end what they do: at once, and when somebody types.
pub fn frozen() -> Result<()> {
    configure_desktop()?;
    let functions: String = (1..60)
        .map(|n| format!("pure function f{n}(x: int) -> int {{ return f{0}(f{0}(x) + 1); }}\n", n - 1))
        .collect();
    let freeze = "root.number = f59(1);";
    write_theme("frozen", &theme(&functions, "", freeze))?;
    write_theme("freezes", &theme(&functions, freeze, ""))?;

    configure("[greeter]\ntheme = \"frozen\"\n")?;
    let seat = Seat::without_mrrp()?;
    run("systemctl", &["unset-environment", "MRRP_OPTIONS"])?;
    run("systemctl", &["start", "mrrp.service"])?;
    let took = wait_longer(LIMIT, "the default theme takes over", || Ok(!processes(&WITH_DEFAULT_THEME)?.is_empty()))?;
    ready()?;
    println!("ok: a theme that shows nothing is replaced after {:.1} s", took.as_secs_f32());
    log_in(&seat)?;
    log_out(&seat)?;
    println!("ok: the user gets in");

    configure("[greeter]\ntheme = \"freezes\"\n")?;
    let before = greeter()?;
    run("systemctl", &["restart", "mrrp.service"])?;
    wait_for("the other theme is there", || Ok(is_replaced(before)? && count("the theme is freezes")? == 1))?;
    wait_for("it is ready", journal_ends_ready)?;
    std::thread::sleep(crate::graphical::REACTION);
    let ready = count("ready after ")?;
    seat.keyboard.type_text("x")?;
    let took = wait_longer(LIMIT, "the default theme takes over", || Ok(!processes(&WITH_DEFAULT_THEME)?.is_empty()))?;
    wait_for("it is ready", || Ok(count("ready after ")? > ready))?;
    println!("ok: one that stops when somebody types is replaced after {:.1} s", took.as_secs_f32());
    log_in(&seat)?;
    println!("ok: the user gets in");
    Ok(())
}

/// The daemon notices within this: it asks every 5 s, and waits 10 s.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// A system without a single font of its own.
pub fn no_fonts() -> Result<()> {
    configure_desktop()?;
    for folder in ["/usr/share/fonts", "/usr/local/share"] {
        run("mount", &["-t", "tmpfs", "tmpfs", folder])?;
    }
    // It knows where they were.
    fs::remove_dir_all("/var/cache/fontconfig")?;
    let fonts = run("fc-list", &[])?;
    ensure!(fonts.is_empty(), "there are some left:\n{fonts}");
    let seat = start()?;
    let greeter = greeter()?;
    log_in(&seat)?;
    ensure!(count("the theme is default")? == 1 && self::greeter()? == greeter, "the greeter has been replaced");
    println!("ok: without fonts, the login screen has its own");
    Ok(())
}

/// A theme that types the password by itself, if all that it can read is in
/// French: what it has translated, Mrrp's own text for it, and the question.
pub fn language() -> Result<()> {
    configure_desktop()?;
    let pressed = r#"
        if Mrrp.prompt == "Mot de passe" && @tr("Restart") == "Redémarrer" && @tr("Open sesame") == "Sésame" {
            Mrrp.submit("mrrp");
        }
    "#;
    write_theme("french", &theme("", pressed, ""))?;
    let folder = Path::new(THEMES).join("french/lang");
    fs::create_dir(&folder)?;
    fs::write(folder.join("fr.po"), "msgid \"Open sesame\"\nmsgstr \"Sésame\"\n")?;
    configure("[greeter]\ntheme = \"french\"\n")?;

    let seat = start()?;
    let first = greeter()?;
    std::thread::sleep(crate::graphical::REACTION);
    seat.keyboard.type_text("x")?;
    std::thread::sleep(2 * crate::graphical::REACTION);
    ensure!(greeter()? == first && no_user_session()?, "somebody speaks French here");
    fs::write("/etc/locale.conf", "LANG=fr_FR.UTF-8\n")?;
    run("systemctl", &["restart", "mrrp.service"])?;
    wait_for("another login screen", || is_replaced(first))?;
    wait_for("it is ready", journal_ends_ready)?;
    std::thread::sleep(crate::graphical::REACTION);
    seat.keyboard.type_text("x")?;
    seat.desktop()?;
    println!("ok: the login screen speaks the language of the system, and so does its theme");
    Ok(())
}

/// The computer does what `mrrp.toml` allows, and nothing else.
pub fn power() -> Result<()> {
    configure_desktop()?;
    let pressed = r#"
        if event.text == "r" { Mrrp.power(PowerAction.restart); }
        if event.text == "s" { Mrrp.power(PowerAction.suspend); }
    "#;
    write_theme("keys", &theme("", pressed, ""))?;
    configure("[greeter]\ntheme = \"keys\"\npower = [\"suspend\"]\n")?;
    let seat = start()?;
    std::thread::sleep(crate::graphical::REACTION);
    seat.keyboard.type_text("r")?;
    std::thread::sleep(crate::graphical::REACTION);
    ensure!(daemon_says("asks for this")? == 0, "somebody may restart the computer");
    println!("ok: what mrrp.toml does not allow has no effect");
    run("rtcwake", &["--mode", "no", "--seconds", "4"])?;
    seat.keyboard.type_text("s")?;
    wait_longer(LIMIT, "the computer has slept", || Ok(count("the computer has slept")? == 1))?;
    ensure!(daemon_says("asks for this: Suspend")? == 1);
    println!("ok: the login screen sends the computer to sleep");
    Ok(())
}

fn daemon_says(text: &str) -> Result<usize> {
    Ok(run("journalctl", &["--boot", "--output=cat", "--identifier=mrrpd"])?.matches(text).count())
}

/// Whether the last thing that a login screen has said is that it is there.
fn journal_ends_ready() -> Result<bool> {
    let journal = run("journalctl", &["--boot", "--output=cat", "--identifier=mrrp-greeter"])?;
    Ok(journal.lines().last().is_some_and(|line| line.contains("ready after ")))
}

fn wait_for_default_theme() -> Result<u32> {
    wait_for("the default theme is there", || Ok(count("the theme is default")? == 1 && journal_ends_ready()?))?;
    match processes(&WITH_DEFAULT_THEME)?[..] {
        [greeter] => Ok(greeter),
        ref others => bail!("not one login screen with the default theme, but these: {others:?}"),
    }
}

fn theme(functions: &str, pressed: &str, init: &str) -> String {
    THEME.replace("FUNCTIONS", functions).replace("PRESSED", pressed).replace("INIT", init)
}

/// Without a `theme.toml`: it does not need one.
fn write_theme(name: &str, text: &str) -> Result<()> {
    let folder = Path::new(THEMES).join(name);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("theme.slint"), text)?;
    Ok(())
}
