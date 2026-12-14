//! What the login screen draws with: graphics cards, monitors, fonts, and the
//! sandbox that it draws in.

use std::fs;
use std::path::Path;

use mrrp_core::cards::{BOOT_MARKS, STAND_INS};
use mrrp_core::config::{self, Config, Monitor};
use mrrp_core::seat::CARD_WAIT;
use mrrp_core::session::Locale;

use super::{Finding, ask, list};

const CARDS: &str = "/sys/class/drm";

/// `N` if the NVIDIA driver leaves the monitors to others.
const NVIDIA_MODESET: &str = "/sys/module/nvidia_drm/parameters/modeset";

const FC_LIST: &str = "/usr/bin/fc-list";

/// Where fontconfig keeps what it knows of the system's fonts.
const FONT_CACHE: &str = "/var/cache/fontconfig";

/// The kernel's security modules.
const SECURITY: &str = "/sys/kernel/security/lsm";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Card {
    /// `card0`
    name: String,
    driver: String,
    /// The one that the computer started with.
    is_boot: bool,
    /// `eDP-1`, and whether there is a monitor.
    connectors: Vec<(String, bool)>,
}

impl Card {
    fn is_stand_in(&self) -> bool {
        STAND_INS.contains(&self.driver.as_str())
    }

    fn describe(&self) -> String {
        let monitors: Vec<&str> =
            self.connectors.iter().filter(|(_, is_used)| *is_used).map(|(name, _)| name.as_str()).collect();
        let Self { name, driver, .. } = self;
        if monitors.is_empty() {
            format!("{name} ({driver})")
        } else {
            format!("{name} ({driver}) with {}", list(&monitors))
        }
    }
}

pub fn check(config: &Config) -> Vec<Finding> {
    let nvidia_is_off = fs::read_to_string(NVIDIA_MODESET).is_ok_and(|text| text.trim() == "N");
    let mut findings = judge_cards(&cards(Path::new(CARDS)), &config.display, nvidia_is_off);
    // What the login screen will see, whatever the kernel has.
    let can_draw = ask("/usr/bin/loginctl", &["show-seat", "seat0", "--property=CanGraphical", "--value"]);
    if can_draw.is_ok_and(|answer| answer.trim() == "no") {
        let advice = "The login screen will be text. `loginctl seat-status seat0` shows what there is";
        findings.push(Finding::error("logind knows no graphics card for this seat", advice));
    }
    findings.extend(fonts());
    findings.push(judge_security(fs::read_to_string(SECURITY).ok().as_deref()));
    findings
}

/// The graphics cards, with the sockets that monitors are plugged into.
fn cards(folder: &Path) -> Vec<Card> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries.filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.sort();
    let is_card = |name: &&String| {
        name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let read = |name: &String| {
        let card = folder.join(name);
        let driver = fs::canonicalize(card.join("device/driver")).ok();
        let driver = driver.and_then(|driver| Some(driver.file_name()?.to_str()?.to_owned()));
        let marks = |device: &Path| {
            BOOT_MARKS.iter().any(|mark| fs::read_to_string(device.join(mark)).is_ok_and(|text| text.trim() == "1"))
        };
        let connectors = names.iter().filter_map(|other| {
            let connector = other.strip_prefix(name.as_str())?.strip_prefix('-')?;
            let status = fs::read_to_string(folder.join(other).join("status")).unwrap_or_default();
            // Others have a screen that nobody can look at.
            (connector.split('-').next() != Some("Writeback"))
                .then(|| (connector.to_owned(), status.trim() == "connected"))
        });
        Card {
            name: name.clone(),
            driver: driver.unwrap_or_else(|| "no driver".to_owned()),
            is_boot: fs::canonicalize(&card).is_ok_and(|card| card.ancestors().any(marks)),
            connectors: connectors.collect(),
        }
    };
    names.iter().filter(is_card).map(read).collect()
}

fn judge_cards(cards: &[Card], display: &config::Display, nvidia_is_off: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    if nvidia_is_off {
        let advice = "Add nvidia_drm.modeset=1 to the kernel's command line";
        findings.push(Finding::warning("the NVIDIA driver cannot show anything outside X", advice));
    }
    let usable: Vec<&Card> = cards.iter().filter(|card| !card.connectors.is_empty()).collect();
    if usable.is_empty() {
        let advice = "The login screen will be text. Is there `nomodeset` on the kernel's command line?";
        findings.push(Finding::error("no graphics card has a driver that can show a picture", advice));
        return findings;
    }
    if usable.iter().all(|card| card.is_stand_in()) {
        let text = "the graphics card has no driver of its own, only the firmware's picture";
        findings.push(Finding::warning(text, "The resolution may be wrong, and there is only one monitor"));
    } else if !usable.iter().any(|card| card.is_boot && !card.is_stand_in()) {
        let text = "no graphics card says that the computer has started with it";
        let advice = format!("The login screen waits {} s for it each time", CARD_WAIT.as_secs());
        findings.push(Finding::warning(text, advice));
    }
    let connectors = || usable.iter().flat_map(|card| &card.connectors);
    if !connectors().any(|(_, is_used)| *is_used) {
        findings.push(Finding::warning("there is no monitor", "The login screen waits for one"));
    }
    let primary = match &display.primary {
        Monitor::This(name) => Some(("display.primary", name)),
        Monitor::Auto => None,
    };
    for (key, name) in primary.into_iter().chain(display.outputs.keys().map(|name| ("display.output", name))) {
        if !connectors().any(|(connector, _)| connector == name) {
            let names: Vec<&str> = connectors().map(|(connector, _)| connector.as_str()).collect();
            let text = format!("{key}: this computer has no connector {name}");
            findings.push(Finding::warning(text, format!("It has {}", list(&names))));
        }
    }
    if findings.is_empty() {
        let usable: Vec<String> = usable.iter().map(|card| card.describe()).collect();
        findings.push(Finding::good(format!("graphics: {}", list(&usable))));
    }
    findings
}

fn fonts() -> Vec<Finding> {
    let language = Locale::name_for("LC_MESSAGES").and_then(|name| language(&name));
    let count = |pattern: &str| ask(FC_LIST, &[pattern, "family"]).map(|text| text.lines().count());
    let own = language.as_ref().map(|language| count(&format!(":lang={language}")).unwrap_or_default());
    let is_cached = fs::read_dir(FONT_CACHE).is_ok_and(|mut folder| {
        folder.any(|file| file.is_ok_and(|file| file.file_name().to_string_lossy().contains(".cache-")))
    });
    judge_fonts(count(":"), language.as_deref().zip(own), is_cached)
}

/// What fontconfig calls the language of a locale: `fr` for `fr_FR.UTF-8`.
/// Chinese is written in more than one way, so there the country matters.
fn language(locale: &str) -> Option<String> {
    let name = locale.split(['.', '@']).next()?;
    let language = name.split('_').next()?;
    match language {
        "" | "C" | "POSIX" => None,
        "zh" => Some(name.to_lowercase().replace('_', "-")),
        _ => Some(language.to_owned()),
    }
}

/// `all` is how many there are, and `own` how many for the system's language.
fn judge_fonts(all: Result<usize, String>, own: Option<(&str, usize)>, is_cached: bool) -> Vec<Finding> {
    let fallback = "The login screen has one of its own, with Latin, Greek and Cyrillic letters";
    let all = match all {
        Ok(0) => return vec![Finding::warning("no font is installed", fallback)],
        Ok(all) => all,
        Err(e) => return vec![Finding::warning(format!("fontconfig does not answer: {e}"), fallback)],
    };
    let mut findings = Vec::new();
    if let Some((language, 0)) = own {
        findings.push(Finding::warning(format!("no font is for the system's language, {language}"), fallback));
    }
    if !is_cached {
        let advice = "Each login screen has to look at every font first\nsudo fc-cache --system-only";
        findings.push(Finding::warning(format!("there is no list of the fonts in {FONT_CACHE}"), advice));
    }
    if findings.is_empty() {
        findings.push(Finding::good(format!("{all} fonts")));
    }
    findings
}

/// `modules` has commas between the names.
fn judge_security(modules: Option<&str>) -> Finding {
    match modules {
        Some(modules) if modules.trim().split(',').any(|name| name == "landlock") => {
            Finding::good("a sandbox for themes")
        }
        Some(_) => {
            let advice = "Add landlock to lsm= on the kernel's command line, and use only themes that you trust";
            Finding::warning("the kernel has no landlock, so there is no sandbox for themes", advice)
        }
        None => Finding::warning(format!("{SECURITY} cannot be read"), "It says whether there is a sandbox for themes"),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use mrrp_core::config::Severity::{Error, Warning};
    use mrrp_core::config::{Display, Output};

    use super::super::tests::complaints;
    use super::*;

    fn card(name: &str, driver: &str, is_boot: bool, connectors: &[(&str, bool)]) -> Card {
        let connectors = connectors.iter().map(|(name, is_used)| ((*name).to_owned(), *is_used)).collect();
        Card { name: name.to_owned(), driver: driver.to_owned(), is_boot, connectors }
    }

    fn laptop() -> [Card; 2] {
        [
            card("card0", "nvidia", false, &[("HDMI-A-1", false)]),
            card("card1", "i915", true, &[("DP-1", false), ("eDP-1", true)]),
        ]
    }

    #[test]
    fn cards_are_found_in_sys() {
        let folder = std::env::temp_dir().join(format!("mrrp-cli-cards-{}", std::process::id()));
        let (class, pci) = (folder.join("class"), folder.join("devices/pci"));
        for new in
            ["drivers/i915", "class", "devices/pci/drm/card1/card1-eDP-1", "devices/pci/drm/card1/card1-Writeback-1"]
        {
            fs::create_dir_all(folder.join(new)).unwrap();
        }
        symlink("../../drivers/i915", pci.join("driver")).unwrap();
        symlink("../..", pci.join("drm/card1/device")).unwrap();
        fs::write(pci.join("boot_vga"), "1\n").unwrap();
        fs::write(pci.join("drm/card1/card1-eDP-1/status"), "connected\n").unwrap();
        symlink("../devices/pci/drm/card1", class.join("card1")).unwrap();
        for connector in ["card1-eDP-1", "card1-Writeback-1"] {
            symlink(format!("../devices/pci/drm/card1/{connector}"), class.join(connector)).unwrap();
        }
        fs::write(class.join("version"), "").unwrap();
        assert_eq!(cards(&class), [card("card1", "i915", true, &[("eDP-1", true)])]);
        assert_eq!(cards(&folder.join("none")), []);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_laptop_with_two_cards_is_fine() {
        let good = Finding::good("graphics: card0 (nvidia) and card1 (i915) with eDP-1");
        assert_eq!(judge_cards(&laptop(), &Display::default(), false), [good]);
    }

    #[test]
    fn without_a_driver_there_is_only_text() {
        let judge = |cards: &[Card], nvidia_is_off| judge_cards(cards, &Display::default(), nvidia_is_off);
        assert_eq!(judge(&[], false)[0].severity, Some(Error));
        let nvidia = [card("card0", "nvidia", true, &[])];
        assert_eq!(judge(&nvidia, true).iter().map(|f| f.severity).collect::<Vec<_>>(), [Some(Warning), Some(Error)]);
        let firmware = [card("card0", "simple-framebuffer", true, &[("Unknown-1", true)])];
        assert!(judge(&firmware, false)[0].text.contains("only the firmware's picture"));
    }

    #[test]
    fn a_card_that_is_waited_for_in_vain_is_named() {
        let mut cards = laptop();
        cards[1].is_boot = false;
        let findings = judge_cards(&cards, &Display::default(), false);
        assert_eq!(complaints(&findings), [(Warning, "no graphics card says that the computer has started with it")]);
        assert_eq!(findings[0].advice, "The login screen waits 10 s for it each time");
    }

    #[test]
    fn monitors_in_the_configuration_have_to_be_possible() {
        let mut display = Display { primary: Monitor::This("eDP-2".to_owned()), ..Display::default() };
        display.outputs.insert("HDMI-A-1".to_owned(), Output::default());
        let findings = judge_cards(&laptop(), &display, false);
        assert_eq!(complaints(&findings), [(Warning, "display.primary: this computer has no connector eDP-2")]);
        assert_eq!(findings[0].advice, "It has HDMI-A-1, DP-1 and eDP-1");
    }

    #[test]
    fn fonts_for_the_language_and_a_list_of_them() {
        assert_eq!(language("fr_FR.UTF-8").as_deref(), Some("fr"));
        assert_eq!(language("zh_CN.UTF-8").as_deref(), Some("zh-cn"));
        assert_eq!(language("sr_RS@latin").as_deref(), Some("sr"));
        assert_eq!(language("C.UTF-8"), None);
        assert_eq!(judge_fonts(Ok(9), Some(("fr", 3)), true), [Finding::good("9 fonts")]);
        assert_eq!(judge_fonts(Ok(0), Some(("fr", 0)), false).len(), 1);
        let findings = judge_fonts(Ok(9), Some(("ja", 0)), false);
        let texts =
            ["no font is for the system's language, ja", "there is no list of the fonts in /var/cache/fontconfig"];
        assert_eq!(complaints(&findings), texts.map(|text| (Warning, text)));
        assert_eq!(judge_fonts(Err("gone".to_owned()), None, true)[0].severity, Some(Warning));
    }

    #[test]
    fn the_sandbox_needs_landlock() {
        assert_eq!(judge_security(Some("capability,landlock,yama\n")).severity, None);
        assert_eq!(judge_security(Some("capability,yama\n")).severity, Some(Warning));
        assert_eq!(judge_security(None).severity, Some(Warning));
    }
}
