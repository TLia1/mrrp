//! The keyboard's tables. With a wrong layout, the right password is wrong.

use std::fs;
use std::path::Path;

use mrrp_core::config::Config;
use mrrp_core::layouts::Names;

use super::{Finding, list};

/// Where XKB looks for the layouts. The first is the administrator's.
const TABLES: [&str; 2] = ["/etc/xkb/symbols", "/usr/share/X11/xkb/symbols"];

/// What dead keys and Compose lead to, for each language. libX11 has it.
const SEQUENCES: &str = "/usr/share/X11/locale/compose.dir";

/// What the login screen uses if there is no such layout.
const FALLBACK: &str = "us";

pub fn check(config: &Config) -> Vec<Finding> {
    let read =
        |layout: &str| TABLES.iter().filter_map(|t| fs::read_to_string(Path::new(t).join(layout)).ok()).collect();
    judge(&Names::find(&config.input.layouts).list(), read, Path::new(SEQUENCES).exists())
}

/// `layouts` are as in `mrrp.toml`, each with its short name, and `read`
/// returns the tables of one.
fn judge(layouts: &[(String, String)], read: impl Fn(&str) -> Vec<String>, has_sequences: bool) -> Vec<Finding> {
    if read(FALLBACK).is_empty() {
        let text = format!("there are no keyboard layouts in {}", TABLES[1]);
        return vec![Finding::error(text, "Nothing can be typed without them. Install xkeyboard-config")];
    }
    let mut findings = Vec::new();
    for (layout, _) in layouts {
        let (name, variant) = layout.split_once(':').unwrap_or((layout, ""));
        let tables = read(name);
        if tables.is_empty() || !(variant.is_empty() || tables.iter().any(|table| has_variant(table, variant))) {
            let advice = format!("The login screen uses {FALLBACK} instead, and a password may come out wrong");
            findings.push(Finding::error(format!("there is no keyboard layout {layout}"), advice));
        }
    }
    if !has_sequences {
        let advice = "Passwords with letters such as ê cannot be typed. Install libx11";
        findings.push(Finding::warning(format!("dead keys and Compose do nothing without {SEQUENCES}"), advice));
    }
    if findings.is_empty() {
        let names: Vec<&str> = layouts.iter().map(|(layout, _)| layout.as_str()).collect();
        findings.push(Finding::good(format!("the keyboard: {}", list(&names))));
    }
    findings
}

/// `xkb_symbols "latin9" {`
fn has_variant(table: &str, variant: &str) -> bool {
    let names =
        table.split("xkb_symbols").skip(1).filter_map(|rest| rest.trim_start().strip_prefix('"')?.split('"').next());
    names.into_iter().any(|name| name == variant)
}

#[cfg(test)]
mod tests {
    use mrrp_core::config::Severity::{Error, Warning};

    use super::super::tests::complaints;
    use super::*;

    const FR: &str = "default partial alphanumeric_keys\nxkb_symbols \"basic\" {\n};\nxkb_symbols   \"latin9\" { };\n";

    fn judge_layouts(layouts: &[&str], has_sequences: bool) -> Vec<Finding> {
        let layouts: Vec<_> = layouts.iter().map(|name| ((*name).to_owned(), String::new())).collect();
        let read = |name: &str| match name {
            "us" => vec![String::new()],
            "fr" => vec![String::new(), FR.to_owned()],
            _ => Vec::new(),
        };
        judge(&layouts, read, has_sequences)
    }

    #[test]
    fn layouts_and_variants_have_to_exist() {
        assert_eq!(judge_layouts(&["fr:latin9", "us"], true), [Finding::good("the keyboard: fr:latin9 and us")]);
        let findings = judge_layouts(&["fr:latin", "frr", "fr"], true);
        let texts = ["there is no keyboard layout fr:latin", "there is no keyboard layout frr"];
        assert_eq!(complaints(&findings), texts.map(|text| (Error, text)));
    }

    #[test]
    fn dead_keys_need_a_table() {
        assert_eq!(judge_layouts(&["us"], false)[0].severity, Some(Warning));
    }

    #[test]
    fn without_any_layout_nothing_can_be_typed() {
        assert_eq!(judge(&[], |_| Vec::new(), true)[0].severity, Some(Error));
    }
}
