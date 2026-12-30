//! "Report a problem": one text file in the user's Downloads with what somebody
//! needs to look into it. Nothing is sent. Names, addresses, serial numbers and
//! keys are replaced before the file is written.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Lines taken from the end of each log.
const LOG_LINES: usize = 200;

/// What a command prints, or why it printed nothing.
fn output_of(program: &str, args: &[&str]) -> String {
    let mut command = Command::new(program);
    command.args(args);
    match crate::process_timeout::command_output_timeout(&mut command, COMMAND_TIMEOUT, program) {
        Ok(output) => {
            let out = String::from_utf8_lossy(&output.stdout);
            let err = String::from_utf8_lossy(&output.stderr);
            format!("{out}{err}").trim().to_string()
        }
        Err(err) => err,
    }
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// The newest logs of one kind. Their names start with the time.
fn newest_logs(dir: &Path, kind: &str) -> String {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.contains(kind)))
        .collect();
    files.sort();
    let text: String = files[files.len().saturating_sub(2)..]
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .collect();
    last_lines(&text, LOG_LINES)
}

fn replace_word(text: &str, word: &str, label: &str) -> String {
    let mut out = String::new();
    let mut done = 0;
    for (start, found) in text.match_indices(word) {
        let end = start + found.len();
        let inside = text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
            || text[end..].chars().next().is_some_and(char::is_alphanumeric);
        if inside {
            continue;
        }
        out.push_str(&text[done..start]);
        out.push_str(label);
        done = end;
    }
    out.push_str(&text[done..]);
    out
}

/// What a run of hex digits, dots and colons stands for, when it is private.
fn private_token(token: &str) -> Option<String> {
    let (host, port) = match token.split_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => (host, Some(port)),
        _ => (token, None),
    };
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        if address.is_loopback() || address.is_unspecified() {
            return None;
        }
        return Some(match port {
            Some(port) => format!("<address>:{port}"),
            None => "<address>".to_string(),
        });
    }
    if let Ok(address) = token.parse::<Ipv6Addr>() {
        return (!address.is_loopback() && !address.is_unspecified()).then(|| "<address>".to_string());
    }
    let hardware = token.split(':').count() == 6 && token.split(':').all(|part| part.len() == 2);
    if hardware {
        return Some("<address>".to_string());
    }
    (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())).then(|| "<key>".to_string())
}

/// Addresses and keys, wherever they stand on their own.
fn redact_tokens(text: &str) -> String {
    let part = |c: char| c.is_ascii_hexdigit() || c == '.' || c == ':';
    let joined = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(part) {
        out.push_str(&rest[..start]);
        let length = rest[start..].find(|c| !part(c)).unwrap_or(rest.len() - start);
        let run = &rest[start..start + length];
        // A full stop or colon after it belongs to the sentence.
        let token = if run.ends_with("::") { run } else { run.trim_end_matches(['.', ':']) };
        // Inside a word it is no address: `core::add` in a Rust path.
        let alone = !joined(out.chars().next_back()) && !joined(rest[start + length..].chars().next());
        match private_token(token).filter(|_| alone) {
            Some(label) => {
                out.push_str(&label);
                out.push_str(&run[token.len()..]);
            }
            None => out.push_str(run),
        }
        rest = &rest[start + length..];
    }
    out.push_str(rest);
    out
}

/// Serial numbers that the logs name themselves, also of devices that are gone.
fn logged_serials(text: &str) -> Vec<String> {
    ["serial=", "serial-"]
        .iter()
        .flat_map(|mark| text.split(mark).skip(1))
        .filter_map(|after| {
            let serial: String = after.chars().take_while(|c| c.is_alphanumeric()).collect();
            // Short ones are words like "serial-port".
            (serial.len() >= 6 && serial.chars().any(|c| c.is_ascii_digit())).then_some(serial)
        })
        .collect()
}

struct Private {
    home: String,
    user: String,
    host: String,
    serials: Vec<String>,
}

fn redact(text: &str, private: &Private) -> String {
    let mut out = text.to_string();
    if private.home.len() > 1 {
        out = out.replace(&private.home, "~");
    }
    let mut serials = private.serials.clone();
    serials.extend(logged_serials(&out));
    // The longest first, so that a serial inside an mDNS name goes with it.
    serials.sort_by_key(|serial| std::cmp::Reverse(serial.len()));
    for serial in serials.iter().filter(|serial| serial.len() >= 4) {
        out = replace_word(&out, serial, "<device>");
    }
    // An mDNS name of adb carries the serial of a device.
    let mut names = Vec::new();
    for (start, _) in out.match_indices("._adb") {
        let from = out[..start].rfind(|c: char| c.is_whitespace() || "='\",".contains(c)).map_or(0, |at| at + 1);
        if out[from..start].starts_with("adb-") {
            names.push(out[from..start].to_string());
        }
    }
    for name in names {
        out = out.replace(&name, "<device>");
    }
    for (word, label) in [(&private.user, "<user>"), (&private.host, "<computer>")] {
        if !word.is_empty() {
            out = replace_word(&out, word, label);
        }
    }
    redact_tokens(&out)
}

fn downloads(home: &Path) -> PathBuf {
    let chosen = PathBuf::from(output_of("xdg-user-dir", &["DOWNLOAD"]));
    // Without the setting it answers with the home folder.
    if chosen.is_absolute() && chosen != home && chosen.is_dir() {
        chosen
    } else {
        home.join("Downloads")
    }
}

/// Everything about this computer that helps to understand a problem.
fn collect(details: &str) -> String {
    let root = crate::repo_root();
    let release = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let system = release.lines().find(|line| line.starts_with("PRETTY_NAME=")).unwrap_or("unknown");
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let probe_url = format!("http://127.0.0.1:{}/host-probe", crate::wbeam_control_port());
    let probe = crate::curl()
        .args(["-sS", "--max-time", "2", &probe_url])
        .output()
        .map(|out| String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
        .unwrap_or_else(|err| err.to_string());
    let status = crate::service::service_status_blocking();
    let logs = crate::session_log_dir();
    let sections = [
        ("panel", details.to_string()),
        ("program", format!("panel {}\nVERSION.txt {}", env!("CARGO_PKG_VERSION"), fs::read_to_string(root.join("VERSION.txt")).unwrap_or_else(|_| "none".into()).trim())),
        ("computer", format!("{system}\nkernel {}\ndesktop {}\nsession {}", output_of("uname", &["-r"]), env("XDG_CURRENT_DESKTOP"), env("XDG_SESSION_TYPE"))),
        ("adb", format!("{}\n{}", output_of("adb", &["version"]), output_of("adb", &["devices", "-l"]))),
        ("service", format!("installed={} active={} enabled={} {}", status.installed, status.active, status.enabled, status.summary)),
        ("desktop probe", probe),
        ("panel log", newest_logs(&logs, ".ui.")),
        ("connection log", newest_logs(&logs, ".connect.")),
        ("service log", output_of("journalctl", &["--user", "-u", "wbeam-daemon", "-n", "200", "--no-pager", "--no-hostname"])),
    ];
    sections.iter().map(|(title, body)| format!("== {title} ==\n{body}\n\n")).collect()
}

/// Writes the report and returns where it is. `hide` holds the serial numbers
/// and device names that the panel knows.
#[tauri::command]
pub(crate) async fn write_problem_report(details: String, hide: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let failed = |e: std::io::Error| format!("@report|{e}");
        let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| "@report|HOME is not set".to_string())?);
        let mut serials = hide;
        // The list of adb: a serial and a state in each line.
        serials.extend(
            output_of("adb", &["devices"]).lines().skip(1).filter_map(|line| line.split_once('\t')).map(|(serial, _)| serial.to_string()),
        );
        serials.extend(crate::adb::load_device_port_map().into_keys());
        let private = Private {
            home: home.display().to_string(),
            user: std::env::var("USER").unwrap_or_default(),
            host: output_of("hostname", &[]),
            serials,
        };
        let report = format!(
            "WayBeam problem report\nNothing was sent anywhere. Names, addresses and serial numbers are replaced.\n\n{}",
            collect(&details)
        );
        let folder = downloads(&home);
        fs::create_dir_all(&folder).map_err(failed)?;
        let path = folder.join(format!("waybeam-report-{}.txt", output_of("date", &["+%Y%m%d-%H%M%S"])));
        let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(failed)?;
        file.write_all(redact(&report, &private).as_bytes()).map_err(failed)?;
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| format!("report worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> Private {
        Private {
            home: "/home/somebody".into(),
            user: "somebody".into(),
            host: "somebox".into(),
            serials: vec!["TESTPAD1".into(), "adb-TESTPAD1-a._adb-tls-connect._tcp".into()],
        }
    }

    #[test]
    fn nothing_that_names_the_user_or_the_devices_is_left() {
        let log = "somebox wbeamd: user somebody in /home/somebody/.config\n\
            serial=TESTPAD1 session serial-TESTPAD1 token-TESTPAD1-5002 gone serial=OLDPAD22&port=1\n\
            adb connect 192.0.2.20:37123. peer 192.0.2.21, [fe80::1ff:fe23:4567]:5555 hw 02:00:5e:10:00:01\n\
            found adb-TESTPAD9-x._adb-tls-pairing._tcp and adb-TESTPAD1-a._adb-tls-connect._tcp\n\
            key=0123456789abcdef0123456789abcdef url serial=192.0.2.22%3A5555";
        let out = redact(log, &private());
        for secret in [
            "somebox", "somebody", "TESTPAD1", "OLDPAD22", "TESTPAD9", "192.0.2", "fe80", "02:00:5e", "0123456789abcdef",
        ] {
            assert!(!out.contains(secret), "{secret} in {out}");
        }
        assert!(out.contains("<address>:37123.") && out.contains("in ~/.config"), "{out}");
    }

    #[test]
    fn what_explains_a_problem_stays() {
        let log = "12:34:56 wbeamd_core::domain 127.0.0.1:5001 [::1] version 0.1.3 size 2560x1600 \
            USB serial-port somebodyelse added: ab::cd_ef";
        assert_eq!(redact(log, &private()), log);
    }
}
