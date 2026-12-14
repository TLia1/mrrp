//! `mrrp log`: the last login, as a timeline. The journal has it all, but
//! spread over several programs and between the lines of everybody else.

use std::collections::VecDeque;
use std::fmt::Write;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use mrrp_sys::clock::Formatter;
use serde_json::Value;

const JOURNALCTL: &str = "/usr/bin/journalctl";

/// Who writes about a login. `mrrpd` is the daemon and its workers.
const MRRP: [&str; 3] = ["mrrpd", "mrrp-greeter", "mrrp-greetd"];

/// Who writes in a session: the desktop, and what it starts.
const SESSION: &str = "mrrp-session";

/// So many of the session's last lines are shown.
const LAST_LINES: &str = "50";

/// What `mrrpd` and its workers write when somebody has typed a password, and
/// when nobody has to. The time is counted from there.
const PASSWORD: &str = "PAM has an answer";
const AUTOLOGIN: [&str; 2] = ["logging ", " in without a password"];

/// Somebody was let in: to a new session, or back to one that runs.
const NEW: &str = " is logging in to ";
const BACK: &str = " returns to session ";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    /// Since the computer was started.
    monotonic: Duration,
    /// The time of day, since 1970.
    real: Duration,
    /// Who has written it.
    who: String,
    text: String,
}

pub fn show() -> Result<String, String> {
    let newest_first = mrrps_lines()?;
    let Some(login) = last_login(newest_first) else {
        return Err("the journal has no login since the computer was started. If there was one, \
                    this user may not read it: try `sudo mrrp log`"
            .to_owned());
    };
    let output = sessions_lines(&login)?;
    Ok(describe(&login, &output))
}

/// What Mrrp has written since the computer was started, the last line first.
/// Read only as far as it is wanted.
fn mrrps_lines() -> Result<impl Iterator<Item = Line>, String> {
    let mut command = Command::new(JOURNALCTL);
    command.args(["--boot", "--quiet", "--reverse", "--output=json"]);
    command.arg("--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_PID");
    command.args(MRRP.iter().flat_map(|name| ["--identifier", name]));
    let mut child = command.stdout(Stdio::piped()).spawn().map_err(|e| format!("{JOURNALCTL}: {e}"))?;
    let output = child.stdout.take().ok_or("journalctl has no output")?;
    // It ends when nobody reads any more, or this program does.
    Ok(BufReader::new(output).lines().map_while(Result::ok).filter_map(|line| parse(&line)))
}

/// What the desktop has written from this login on.
fn sessions_lines(login: &[Line]) -> Result<String, String> {
    let Some(start) = login.first() else { return Ok(String::new()) };
    let mut command = Command::new(JOURNALCTL);
    command.args(["--boot", "--quiet", "--no-pager", "--output=cat", "--lines", LAST_LINES]);
    command.args(["--identifier", SESSION]);
    command.arg(format!("--since=@{}", start.real.as_secs()));
    let output = command.output().map_err(|e| format!("{JOURNALCTL}: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// One line of `journalctl --output=json`.
fn parse(json: &str) -> Option<Line> {
    let value: Value = serde_json::from_str(json).ok()?;
    let get = |name: &str| value.get(name)?.as_str();
    let time = |name: &str| Some(Duration::from_micros(get(name)?.parse().ok()?));
    let text = match value.get("MESSAGE")? {
        Value::String(text) => text.clone(),
        // What is not UTF-8, or has control characters in it.
        Value::Array(bytes) => {
            let bytes: Vec<u8> = bytes.iter().filter_map(|byte| byte.as_u64()?.try_into().ok()).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => return None,
    };
    Some(Line {
        monotonic: time("__MONOTONIC_TIMESTAMP")?,
        real: time("__REALTIME_TIMESTAMP")?,
        who: format!("{}[{}]", get("SYSLOG_IDENTIFIER")?, get("_PID")?),
        text: text.chars().filter(|c| !c.is_control()).collect(),
    })
}

/// The lines of the last login that let somebody in, from the password to
/// the point where nothing more is to be expected.
fn last_login(newest_first: impl Iterator<Item = Line>) -> Option<Vec<Line>> {
    let mut lines: VecDeque<Line> = VecDeque::new();
    let mut is_found = false;
    for line in newest_first {
        let is_start = is_start(&line.text);
        is_found |= line.text.contains(NEW) || line.text.contains(BACK);
        if is_start && !is_found {
            // A password that has led nowhere, or not yet.
            lines.clear();
            continue;
        }
        lines.push_front(line);
        if is_start {
            break;
        }
    }
    if !is_found {
        return None;
    }
    let is_back = lines.iter().any(|line| line.text.contains(BACK));
    let is_end = |text: &str| if is_back { is_shown(text) } else { is_settled(text) };
    let end = lines.iter().position(|line| is_end(&line.text)).map_or(lines.len(), |end| end + 1);
    lines.truncate(end);
    Some(lines.into())
}

fn is_start(text: &str) -> bool {
    text == PASSWORD || (text.starts_with(AUTOLOGIN[0]) && text.ends_with(AUTOLOGIN[1]))
}

/// A session works, or does not. It can only be the one of this login: one at
/// a time is on its way.
fn is_settled(text: &str) -> bool {
    let is_over = [" has ended", "going back; it goes on"].iter().any(|end| text.contains(end));
    text.starts_with("the session on VT ") && (text.ends_with(" works") || is_over)
}

fn is_shown(text: &str) -> bool {
    text.starts_with("VT ") && (text.contains(" came to the front") || text.contains(" did not come to the front"))
}

fn describe(login: &[Line], output: &str) -> String {
    let Some(start) = login.first() else { return String::new() };
    let day = Formatter::new(None)
        .map(|formatter| formatter.format("%A, %-d %B, %H:%M:%S", SystemTime::UNIX_EPOCH + start.real))
        .unwrap_or_default();
    let mut text = format!("The last login: {day}\n\n      ms\n");
    let width = login.iter().map(|line| line.who.len()).max().unwrap_or_default();
    for Line { monotonic, who, text: said, .. } in login {
        let since = monotonic.saturating_sub(start.monotonic).as_millis();
        let _ = writeln!(text, "{since:>8}  {who:<width$}  {said}");
    }
    match output.trim_end() {
        "" => text.push_str("\nThe session has written nothing.\n"),
        output => {
            let _ = writeln!(text, "\nWhat the session has written, up to {LAST_LINES} lines:\n\n{output}");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the order in which they were written.
    fn lines(texts: &[(u64, &str)]) -> Vec<Line> {
        let line = |&(ms, text): &(u64, &str)| Line {
            monotonic: Duration::from_millis(ms),
            real: Duration::from_secs(1_700_000_000) + Duration::from_millis(ms),
            who: "mrrpd[7]".to_owned(),
            text: text.to_owned(),
        };
        texts.iter().map(line).collect()
    }

    fn times_of_last_login(texts: &[(u64, &str)]) -> Option<Vec<u64>> {
        let login = last_login(lines(texts).into_iter().rev())?;
        Some(login.iter().map(|line| u64::try_from(line.monotonic.as_millis()).unwrap()).collect())
    }

    const LOGIN: [(u64, &str); 6] = [
        (10, PASSWORD),
        (20, "login refused, the next attempt waits 2000 ms"),
        (30, PASSWORD),
        (40, "alice is logging in to mango on VT 2"),
        (50, "the session on VT 2 has drawn its first frame after 700 ms"),
        (60, "the session on VT 2 works"),
    ];

    #[test]
    fn a_login_begins_with_the_password_and_ends_with_a_session_that_works() {
        assert_eq!(times_of_last_login(&LOGIN), Some(vec![30, 40, 50, 60]));
        assert_eq!(times_of_last_login(&LOGIN[..3]), None);
        assert_eq!(times_of_last_login(&LOGIN[..5]), Some(vec![30, 40, 50]), "it is only just starting");
        let mut later = LOGIN.to_vec();
        later.extend([(70, "VT 1 is in front"), (80, PASSWORD), (90, "login refused, the next attempt waits 2000 ms")]);
        assert_eq!(times_of_last_login(&later), Some(vec![30, 40, 50, 60]), "nobody was let in since");
        later.extend([(100, PASSWORD), (110, "alice returns to session 2 on VT 2"), (120, "VT 2 is in front")]);
        later.extend([(130, "VT 2 came to the front in 9 ms"), (140, "the login screen has ended: exit status 0")]);
        assert_eq!(times_of_last_login(&later), Some(vec![100, 110, 120, 130]));
    }

    #[test]
    fn nobody_types_a_password_for_an_autologin() {
        let mut login = LOGIN[2..].to_vec();
        login[0].1 = "logging alice in without a password";
        assert_eq!(times_of_last_login(&login), Some(vec![30, 40, 50, 60]));
    }

    #[test]
    fn the_journals_lines_are_read() {
        let json = r#"{"__REALTIME_TIMESTAMP":"1700000000000000","_PID":"7","MESSAGE":"VT 2 is in front",
            "SYSLOG_IDENTIFIER":"mrrpd","__MONOTONIC_TIMESTAMP":"4000","_BOOT_ID":"x"}"#;
        assert_eq!(
            parse(json),
            lines(&[(4, "VT 2 is in front")])
                .pop()
                .map(|line| Line { real: Duration::from_secs(1_700_000_000), ..line })
        );
        let bytes = json.replace("\"VT 2 is in front\"", "[86, 27, 84]");
        assert_eq!(parse(&bytes).unwrap().text, "VT");
        assert_eq!(parse(&json.replace("\"VT 2 is in front\"", "null")), None, "it is too long");
        assert_eq!(parse("-- No entries --"), None);
    }

    #[test]
    fn times_are_counted_from_the_password() {
        let text = describe(&lines(&LOGIN[2..]), "hello\n");
        assert!(text.contains("\n       0  mrrpd[7]  PAM has an answer\n      10  mrrpd[7]  alice is"), "{text}");
        assert!(text.ends_with(":\n\nhello\n"), "{text}");
        assert!(describe(&lines(&LOGIN[2..]), "").ends_with("nothing.\n"));
    }
}
