//! Files for the device, pushed with adb into its Download folder.
//!
//! One queue for each device. A file never takes the place of one that is there,
//! and it needs no running picture.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri_plugin_dialog::DialogExt;

use crate::process_timeout::command_output_timeout;

const DOWNLOADS: &str = "/sdcard/Download";
const SHELL_TIMEOUT: Duration = Duration::from_secs(8);
const PROGRESS_EVERY: Duration = Duration::from_millis(700);
/// Device file systems take 255 bytes; this leaves room for " (999)".
const NAME_BYTES: usize = 240;

#[derive(Debug, Serialize, Clone, Default)]
pub(crate) struct Transfer {
    running: bool,
    /// The name on the device of the file on its way.
    name: String,
    /// Missing where the device can't say how much has arrived.
    percent: Option<u8>,
    done: usize,
    total: usize,
    arrived: Vec<String>,
    error: String,
}

#[derive(Default)]
struct Job {
    queue: VecDeque<PathBuf>,
    cancelled: bool,
    transfer: Transfer,
}

fn jobs() -> MutexGuard<'static, HashMap<String, Job>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    JOBS.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_job<T>(serial: &str, work: impl FnOnce(&mut Job) -> T) -> T {
    work(jobs().entry(serial.to_string()).or_default())
}

/// One word for the shell on the device, whatever the name contains.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The name without what the device's shared storage refuses, and short enough.
fn device_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let (stem, extension) = split_name(&clean);
    let mut keep = stem.len().min(NAME_BYTES.saturating_sub(extension.len()));
    while !stem.is_char_boundary(keep) {
        keep -= 1;
    }
    format!("{}{extension}", &stem[..keep])
}

/// "photo" and ".jpg". A dot in front starts no extension.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 16 => name.split_at(dot),
        _ => (name, ""),
    }
}

fn free_name(name: &str, mut taken: impl FnMut(&str) -> Result<bool, String>) -> Result<String, String> {
    let (stem, extension) = split_name(name);
    let mut candidate = name.to_string();
    for number in 2..1000 {
        if !taken(&candidate)? {
            return Ok(candidate);
        }
        candidate = format!("{stem} ({number}){extension}");
    }
    Err("@files-failed|too many files of that name".to_string())
}

/// What a failure of adb means for the user.
fn plain(message: &str) -> String {
    let low = message.to_ascii_lowercase();
    if low.contains("no space left") {
        "@files-space".to_string()
    } else if low.contains("not found") && low.contains("device") || low.contains("offline") || low.contains("unauthorized") {
        "@device-not-ready".to_string()
    } else if low.contains("permission denied") || low.contains("operation not permitted") {
        "@files-refused".to_string()
    } else {
        format!("@files-failed|{}", message.lines().last().unwrap_or_default())
    }
}

fn shell(adb: &Path, serial: &str, line: &str) -> Result<String, String> {
    let mut command = Command::new(adb);
    command.args(["-s", serial, "shell", line]);
    let output = command_output_timeout(&mut command, SHELL_TIMEOUT, "adb").map_err(|e| plain(&e))?;
    if !output.status.success() {
        return Err(plain(String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Sends one file and returns its name on the device, or nothing when cancelled.
fn push(adb: &Path, serial: &str, source: &Path) -> Result<Option<String>, String> {
    let shown = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let size = match fs::metadata(source) {
        Ok(found) if found.is_file() => found.len(),
        Ok(_) => return Err(format!("@files-folder|{shown}")),
        Err(_) => return Err(format!("@files-read|{shown}")),
    };
    fs::File::open(source).map_err(|_| format!("@files-read|{shown}"))?;
    let name = free_name(&device_name(&shown), |candidate| {
        let path = quoted(&format!("{DOWNLOADS}/{candidate}"));
        shell(adb, serial, &format!("if [ -e {path} ]; then echo taken; fi")).map(|answer| answer == "taken")
    })?;
    with_job(serial, |job| {
        job.transfer.name = name.clone();
        job.transfer.percent = None;
    });
    let target = format!("{DOWNLOADS}/{name}");
    // adb push writes the path as it is, without a shell.
    let mut command = Command::new(adb);
    command.args(["-s", serial, "push"]).arg(source).arg(&target);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).process_group(0);
    let mut child = command.spawn().map_err(|e| format!("@files-failed|{e}"))?;
    let mut errors = child.stderr.take();
    let reader = thread::spawn(move || {
        let mut text = String::new();
        if let Some(pipe) = &mut errors {
            let _ = std::io::Read::read_to_string(pipe, &mut text);
        }
        text
    });
    let mut asked = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("@files-failed|{e}"))? {
            break status;
        }
        if with_job(serial, |job| job.cancelled) {
            if let Ok(group) = i32::try_from(child.id()) {
                // SAFETY: the child leads its own process group.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
            // The name was free before, so what is there now is our half file.
            let _ = shell(adb, serial, &format!("rm -f {}", quoted(&target)));
            return Ok(None);
        }
        if asked.elapsed() >= PROGRESS_EVERY && size > 0 {
            let there = shell(adb, serial, &format!("stat -c %s {}", quoted(&target)));
            if let Some(there) = there.ok().and_then(|text| text.parse::<u64>().ok()) {
                let percent = (there.min(size) * 100 / size) as u8;
                with_job(serial, |job| job.transfer.percent = Some(percent));
            }
            asked = Instant::now();
        }
        thread::sleep(Duration::from_millis(50));
    };
    let said = reader.join().unwrap_or_default();
    if status.success() {
        return Ok(Some(name));
    }
    let _ = shell(adb, serial, &format!("rm -f {}", quoted(&target)));
    Err(plain(said.trim()))
}

fn work(adb: &Path, serial: &str) {
    loop {
        let next = with_job(serial, |job| {
            let next = job.queue.pop_front();
            job.transfer.running = next.is_some();
            // What comes after a cancel was added after it, so it is wanted.
            if std::mem::take(&mut job.cancelled) && next.is_some() {
                job.transfer.total = job.transfer.done + job.queue.len() + 1;
            }
            next
        });
        let Some(source) = next else {
            return;
        };
        let sent = push(adb, serial, &source);
        with_job(serial, |job| match sent {
            Ok(Some(name)) => {
                job.transfer.done += 1;
                job.transfer.arrived.push(name);
            }
            // The cancel has emptied the queue already.
            Ok(None) => {}
            Err(error) => {
                crate::ui_service_log("send_files", "error", error.split('|').next().unwrap_or_default());
                job.transfer.error = error;
                job.queue.clear();
            }
        });
    }
}

/// Adds files to the device's queue and starts on it if nothing runs there.
fn enqueue(adb: &Path, serial: &str, paths: Vec<PathBuf>) {
    let idle = with_job(serial, |job| {
        let idle = !job.transfer.running;
        if idle {
            job.transfer = Transfer { running: true, ..Transfer::default() };
            job.cancelled = false;
        }
        job.transfer.total += paths.len();
        job.queue.extend(paths);
        idle
    });
    if idle {
        let (adb, serial) = (adb.to_path_buf(), serial.to_string());
        thread::spawn(move || work(&adb, &serial));
    }
}

#[tauri::command]
pub(crate) fn send_files(serial: String, paths: Vec<String>) -> Result<(), String> {
    if serial.is_empty() || serial.starts_with('-') {
        return Err("@device-not-ready".to_string());
    }
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).filter(|path| path.is_absolute()).collect();
    if !paths.is_empty() {
        enqueue(Path::new("adb"), &serial, paths);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn files_status(serial: String) -> Transfer {
    with_job(&serial, |job| job.transfer.clone())
}

#[tauri::command]
pub(crate) fn cancel_files(serial: String) {
    with_job(&serial, |job| {
        job.cancelled = true;
        job.queue.clear();
    });
}

/// The desktop's own window for choosing files; empty when it was closed.
#[tauri::command]
pub(crate) async fn pick_files(app: tauri::AppHandle) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|file| file.into_path().ok())
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// An adb whose device is a folder here, with a real shell for its commands.
    fn fake_adb(dir: &Path, push: &str) -> PathBuf {
        let device = dir.join("device");
        fs::create_dir_all(device.join("sdcard/Download")).unwrap();
        let script = dir.join("adb");
        let root = device.display();
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nshift 2\nif [ \"$1\" = shell ]; then\n  eval \"$(printf %s \"$2\" | sed 's|/sdcard|{root}/sdcard|g')\"\n  exit 0\nfi\n{push}\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wbeam-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn finished(serial: &str) -> Transfer {
        for _ in 0..600 {
            let transfer = files_status(serial.to_string());
            if !transfer.running {
                return transfer;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("the transfer does not end");
    }

    fn copying(dir: &Path) -> PathBuf {
        fake_adb(dir, &format!("cp \"$2\" \"{}$3\"", dir.join("device").display()))
    }

    #[test]
    fn files_arrive_under_a_free_name_and_replace_nothing() {
        let dir = scratch("names");
        let adb = copying(&dir);
        let downloads = dir.join("device/sdcard/Download");
        let name = "it's $HOME; `x` (a).txt";
        fs::write(downloads.join(name), "old").unwrap();
        let source = dir.join(name);
        fs::write(&source, "new").unwrap();

        enqueue(&adb, "TESTPAD1", vec![source.clone(), source]);
        let transfer = finished("TESTPAD1");

        assert_eq!(transfer.error, "");
        assert_eq!(transfer.arrived, ["it's $HOME; `x` (a) (2).txt", "it's $HOME; `x` (a) (3).txt"]);
        assert_eq!(fs::read_to_string(downloads.join(name)).unwrap(), "old");
        assert_eq!(fs::read_to_string(downloads.join(&transfer.arrived[0])).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_and_a_full_device_are_said_in_plain_words_and_stop_the_rest() {
        let dir = scratch("errors");
        let source = dir.join("a.bin");
        fs::write(&source, "x").unwrap();

        enqueue(&copying(&dir), "TESTPAD1-folder", vec![dir.clone(), source.clone()]);
        let transfer = finished("TESTPAD1-folder");
        assert!(transfer.error.starts_with("@files-folder|"), "{}", transfer.error);
        assert!(transfer.arrived.is_empty());

        let full = fake_adb(&dir, "echo 'adb: error: failed to copy: No space left on device' >&2; exit 1");
        enqueue(&full, "TESTPAD1-full", vec![source]);
        assert_eq!(finished("TESTPAD1-full").error, "@files-space");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_stops_the_copy_and_takes_the_half_file_away() {
        let dir = scratch("cancel");
        let adb = fake_adb(&dir, &format!("echo half > \"{}$3\"; sleep 30", dir.join("device").display()));
        let source = dir.join("big.bin");
        fs::write(&source, "0123456789").unwrap();
        let half = dir.join("device/sdcard/Download/big.bin");

        enqueue(&adb, "TESTPAD1-cancel", vec![source]);
        for _ in 0..300 {
            if half.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let started = Instant::now();
        cancel_files("TESTPAD1-cancel".to_string());
        let transfer = finished("TESTPAD1-cancel");

        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!half.exists() && transfer.arrived.is_empty() && transfer.error.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_added_while_a_cancel_is_under_way_still_arrives() {
        let dir = scratch("cancel-then-send");
        let device = dir.join("device").display().to_string();
        let adb = fake_adb(&dir, &format!(
            "case \"$2\" in *big.bin) echo half > \"{device}$3\"; sleep 30;; *) cp \"$2\" \"{device}$3\";; esac"
        ));
        let (big, small) = (dir.join("big.bin"), dir.join("small.txt"));
        fs::write(&big, "0123456789").unwrap();
        fs::write(&small, "new").unwrap();
        let half = dir.join("device/sdcard/Download/big.bin");

        enqueue(&adb, "TESTPAD1-again", vec![big]);
        for _ in 0..300 {
            if half.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        cancel_files("TESTPAD1-again".to_string());
        // At once, before the copy has noticed the cancel.
        enqueue(&adb, "TESTPAD1-again", vec![small]);
        let transfer = finished("TESTPAD1-again");

        assert_eq!(transfer.arrived, ["small.txt"]);
        assert_eq!((transfer.done, transfer.total), (1, 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_stay_usable_on_the_device() {
        assert_eq!(device_name("a:b?\"c\".png"), "a_b__c_.png");
        let long = device_name(&format!("{}.jpeg", "ą".repeat(200)));
        assert!(long.len() <= NAME_BYTES && long.ends_with(".jpeg"), "{long}");
    }
}
