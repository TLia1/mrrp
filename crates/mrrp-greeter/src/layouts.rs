//! Which keyboard layouts there are: those of `mrrp.toml`, or those that
//! `localectl` has set.

use std::fs;

use mrrp_core::config::Layouts;
use mrrp_core::etc;

const CONSOLE_FILE: &str = "/etc/vconsole.conf";

/// systemd's table from the keyboards of the console to those of XKB.
const CONSOLE_TABLE: &str = "/usr/share/systemd/kbd-model-map";

/// XKB has no room for more in one keymap.
const MOST: usize = 4;

/// What XKB is asked for. The layouts and their variants are separated by
/// commas.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Names {
    pub model: String,
    pub layout: String,
    pub variant: String,
    /// None: XKB's own.
    pub options: Option<String>,
}

impl Names {
    pub fn find(layouts: &Layouts) -> Self {
        let console = fs::read_to_string(CONSOLE_FILE).unwrap_or_default();
        let table = || fs::read_to_string(CONSOLE_TABLE).unwrap_or_default();
        Self::system(&console, table).with(layouts)
    }

    /// What `localectl` has set. Where it knows only the console's keyboard,
    /// `table` says what XKB calls that.
    fn system(console: &str, table: impl FnOnce() -> String) -> Self {
        let get = |name| etc::value(console, name).unwrap_or_default().to_owned();
        let names = Self {
            model: get("XKBMODEL"),
            layout: get("XKBLAYOUT"),
            variant: get("XKBVARIANT"),
            options: etc::value(console, "XKBOPTIONS").map(str::to_owned),
        };
        if !names.layout.is_empty() {
            return names;
        }
        etc::value(console, "KEYMAP").and_then(|keymap| Self::of_console(keymap, &table())).unwrap_or(names)
    }

    fn of_console(keymap: &str, table: &str) -> Option<Self> {
        let lines = table.lines().filter(|line| !line.starts_with('#'));
        let mut fields = lines.map(str::split_whitespace).find_map(|mut f| (f.next() == Some(keymap)).then_some(f))?;
        let mut field = || fields.next().filter(|text| *text != "-").unwrap_or_default().to_owned();
        let (layout, model, variant, options) = (field(), field(), field(), field());
        Some(Self { model, layout, variant, options: Some(options).filter(|options| !options.is_empty()) })
    }

    /// Those of `mrrp.toml` count more. The keyboard stays the same.
    fn with(self, layouts: &Layouts) -> Self {
        let Layouts::These(layouts) = layouts else { return self };
        let split = layouts.iter().map(|text| text.split_once(':').unwrap_or((text, "")));
        let (layout, variant): (Vec<&str>, Vec<&str>) = split.take(MOST).unzip();
        if layout.is_empty() {
            return self;
        }
        Self { layout: layout.join(","), variant: variant.join(","), ..self }
    }

    /// Each layout as `mrrp.toml` writes it, with its short name.
    pub fn list(&self) -> Vec<(String, String)> {
        let mut variants = self.variant.split(',').map(str::trim);
        let describe = |name: &str| match variants.next().unwrap_or_default() {
            "" => (name.to_owned(), name.to_owned()),
            variant => (format!("{name}:{variant}"), name.to_owned()),
        };
        let layout = if self.layout.is_empty() { "us" } else { &self.layout };
        layout.split(',').map(str::trim).take(MOST).map(describe).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "# consolelayout\txlayout\txmodel\txvariant\txoptions\tbcp47
de\t\tde\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\tde-DE,de
ru\t\tru,us\tpc105\t\t-\t\tterminate:ctrl_alt_bksp,grp:shifts_toggle\tru
us-acentos\tus\tpc105\t\tintl\t\t-\t-
";

    fn names(model: &str, layout: &str, variant: &str, options: Option<&str>) -> Names {
        Names {
            model: model.to_owned(),
            layout: layout.to_owned(),
            variant: variant.to_owned(),
            options: options.map(str::to_owned),
        }
    }

    fn system(console: &str) -> Names {
        Names::system(console, || TABLE.to_owned())
    }

    #[test]
    fn what_localectl_has_set() {
        let both = "KEYMAP=de\nXKBLAYOUT=fr,us\nXKBVARIANT=\"latin9,\"\nXKBOPTIONS=caps:swapescape\n";
        assert_eq!(system(both), names("", "fr,us", "latin9,", Some("caps:swapescape")));
        assert_eq!(system("KEYMAP=us-acentos"), names("pc105", "us", "intl", None));
        let ru = names("pc105", "ru,us", "", Some("terminate:ctrl_alt_bksp,grp:shifts_toggle"));
        assert_eq!(system("KEYMAP=ru\n"), ru);
        assert_eq!(system("KEYMAP=my-own"), Names::default());
        assert_eq!(system(""), Names::default());
    }

    #[test]
    fn what_mrrp_toml_says_counts_more() {
        let system = names("pc104", "de", "nodeadkeys", Some("compose:ralt"));
        let these = |layouts: &[&str]| Layouts::These(layouts.iter().map(|text| (*text).to_owned()).collect());
        assert_eq!(system.clone().with(&Layouts::System), system);
        assert_eq!(system.clone().with(&these(&[])), system);
        let wanted = names("pc104", "us,fr", ",latin9", Some("compose:ralt"));
        assert_eq!(system.clone().with(&these(&["us", "fr:latin9"])), wanted);
        assert_eq!(system.with(&these(&["us"; 9])).layout, "us,us,us,us");
    }

    #[test]
    fn each_has_a_name_to_show() {
        let pair = |id: &str, label: &str| (id.to_owned(), label.to_owned());
        assert_eq!(names("", "us, fr", ",latin9", None).list(), [pair("us", "us"), pair("fr:latin9", "fr")]);
        assert_eq!(Names::default().list(), [pair("us", "us")]);
    }
}
