//! Telemetry file helpers (JSONL export).
//!
//! Opens a per-run telemetry file in `~/.local/share/wbeam/telemetry/`
//! (or `$XDG_DATA_HOME/wbeam/telemetry/`).  Each run appends one JSONL
//! record per `ClientMetricsRequest` received by the daemon.  Files are kept
//! for a week.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KEEP_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// Return the base telemetry directory for this user.
pub fn telemetry_dir() -> PathBuf {
    #[cfg(windows)]
    return crate::windows_user_data_dir().join("telemetry");

    #[cfg(not(windows))]
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        PathBuf::from(xdg).join("wbeam").join("telemetry")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("wbeam")
            .join("telemetry")
    } else {
        // Not /tmp, where another account could have made the folder.
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        runtime.unwrap_or_default().join("wbeam").join("telemetry")
    }
}

/// Create the JSONL telemetry file for `run_id`, and remove old ones.
///
/// The file is named `run_<date>T<time>Z_<run_id>.jsonl` inside
/// `telemetry_dir()`, and only this user can read it. Returns `None` if the
/// directory cannot be created or the file cannot be opened.
pub fn open_telemetry_file(run_id: u64) -> Option<File> {
    open_in(&telemetry_dir(), run_id, SystemTime::now())
}

fn open_in(dir: &Path, run_id: u64, now: SystemTime) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    remove_week_old(dir, now, is_run_file);
    let stamp = utc_stamp(now);
    let mut options = OpenOptions::new();
    options.append(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // Every device counts its own runs, so two can ask for the same name.
    for copy in 1..100 {
        let name = match copy {
            1 => format!("run_{stamp}_{run_id}.jsonl"),
            _ => format!("run_{stamp}_{run_id}_{copy}.jsonl"),
        };
        match options.open(dir.join(name)) {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            opened => return opened.ok(),
        }
    }
    None
}

/// Remove what was last written more than a week ago, of the files in `dir`
/// whose names are `ours`.
pub fn remove_week_old(dir: &Path, now: SystemTime, ours: fn(&str) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(ours);
        let old = entry.metadata().is_ok_and(|found| {
            found.is_file()
                && found.modified().is_ok_and(|modified| {
                    now.duration_since(modified).is_ok_and(|age| age > KEEP_FOR)
                })
        });
        if ours && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A name that `open_in` gives, or gave before it held the date.
fn is_run_file(name: &str) -> bool {
    let Some(middle) = name
        .strip_prefix("run_")
        .and_then(|rest| rest.strip_suffix(".jsonl"))
    else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let is_stamp = |text: &str| {
        text.strip_suffix('Z')
            .and_then(|text| text.split_once('T'))
            .is_some_and(|(date, time)| {
                date.len() == 8 && time.len() == 6 && digits(date) && digits(time)
            })
    };
    match middle.split('_').collect::<Vec<_>>().as_slice() {
        [run] => digits(run),
        [stamp, run] => is_stamp(stamp) && digits(run),
        [stamp, run, copy] => is_stamp(stamp) && digits(run) && digits(copy),
        _ => false,
    }
}

/// Such as `20261231`, in UTC.
pub fn utc_day(time: SystemTime) -> String {
    let mut stamp = utc_stamp(time);
    stamp.truncate(8);
    stamp
}

/// Such as `20261231T120005Z`. UTC, which needs no time zone database.
fn utc_stamp(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    // Howard Hinnant's "civil_from_days": years are counted from March.
    let days = seconds / 86_400 + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        seconds / 3_600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Append a single JSONL record to `file`, silently ignoring write errors.
pub fn append_telemetry_record(file: &mut File, record: &impl serde::Serialize) {
    if let Ok(json) = serde_json::to_string(record) {
        let _ = writeln!(file, "{json}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_dir_contains_wbeam() {
        let dir = telemetry_dir();
        #[cfg(not(windows))]
        assert!(dir.to_str().unwrap().contains("wbeam"));
        #[cfg(windows)]
        assert_eq!(dir, crate::windows_user_data_dir().join("telemetry"));
    }

    fn empty_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wbeam-telemetry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn a_run_file_is_named_by_date_and_time() {
        for (seconds, name) in [
            (0, "run_19700101T000000Z_3.jsonl"),
            (951_868_799, "run_20000229T235959Z_3.jsonl"),
            (1_798_718_405, "run_20261231T120005Z_3.jsonl"),
            (1_803_859_200, "run_20270301T000000Z_3.jsonl"),
        ] {
            // Its own directory: one of the later times would remove the others.
            let dir = empty_dir("names");
            open_in(&dir, 3, at(seconds)).unwrap();
            assert_eq!(names(&dir), [name]);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn runs_of_two_devices_never_share_a_file() {
        let dir = empty_dir("shared");
        // Every device counts its runs from 1.
        for text in ["first", "second"] {
            let mut file = open_in(&dir, 1, at(0)).unwrap();
            write!(file, "{text}").unwrap();
        }
        let contents: Vec<String> = names(&dir)
            .iter()
            .map(|name| std::fs::read_to_string(dir.join(name)).unwrap())
            .collect();
        assert_eq!(contents, ["first", "second"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_run_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = empty_dir("private");
        let file = open_in(&dir, 1, at(0)).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_our_files_older_than_a_week_are_removed() {
        const DAY: u64 = 24 * 3600;
        let dir = empty_dir("old");
        // The build drive can be exFAT, which cannot store mtimes before 1980.
        let now = 946_684_800 + 100 * DAY;
        let ours_old = [
            "run_7.jsonl",
            "run_19700101T000000Z_1.jsonl",
            "run_19700101T000000Z_1_2.jsonl",
        ];
        let ours_new = ["run_8.jsonl", "run_19700101T000000Z_9.jsonl"];
        let foreign = [
            "notes.jsonl",
            "run_.jsonl",
            "run_best.jsonl",
            "run_1.jsonl.bak",
            "run_1_2.jsonl",
            "run_19700101T000000Z_x.jsonl",
        ];
        for (group, age_days) in [(&ours_old[..], 8), (&ours_new[..], 6), (&foreign[..], 90)] {
            for name in group {
                let file = File::create(dir.join(name)).unwrap();
                file.set_modified(at(now - age_days * DAY)).unwrap();
            }
        }
        open_in(&dir, 1, at(now)).unwrap();
        let mut left: Vec<&str> = [&ours_new[..], &foreign[..]].concat();
        left.push("run_20000410T000000Z_1.jsonl");
        left.sort_unstable();
        assert_eq!(names(&dir), left);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
