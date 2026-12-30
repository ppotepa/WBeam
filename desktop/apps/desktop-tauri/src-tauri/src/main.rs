#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adb;
mod background;
mod branding;
// The service's own rule for which adb names are one device.
#[path = "../../../../../host/rust/crates/wbeamd-core/src/domain/device_name.rs"]
mod device_name;
mod device_setup;
mod files;
mod process_timeout;
mod release;
mod report;
mod service;
mod stream_stats;
mod touch;
mod virtual_monitor;

use crate::adb::{
    adb_prepare_connect, launch_app, list_devices_basic, port_for_start,
    resolve_stream_port_for_serial, touch_blocked,
};
use crate::device_setup::{
    adb_connect_device, adb_disconnect_device, adb_mdns_services, adb_pair_device, adb_pair_qr, device_install_app,
    pairing_qr,
};
use crate::service::{
    service_install, service_ready_for_device_actions, service_start, service_status, service_stop, service_update,
    service_uninstall,
};
use crate::stream_stats::device_stream_stats;
use crate::virtual_monitor::{
    evdi_deps_check, virtual_install_deps_start, virtual_install_deps_status,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostProbeBrief {
    reachable: bool,
    session: String,
    desktop: String,
    capture_mode: String,
    supported: bool,
    available_backends: Vec<String>,
    // Unknown for an older service or while the portal has not answered.
    portal_can_extend: Option<bool>,
    /// "ready", "setup" or "unsupported", see `touch::state`.
    touch: &'static str,
    monitors: Vec<Monitor>,
}

/// A screen that the desktop can mirror by itself.
#[derive(Debug, Serialize, Deserialize, Clone)]
struct Monitor {
    connector: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    primary: bool,
}

static DEVICE_ACTIONS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

pub(crate) struct DeviceActionGuard {
    serial: String,
}

impl DeviceActionGuard {
    pub(crate) fn acquire(serial: &str) -> Result<Self, String> {
        let mut active = DEVICE_ACTIONS.get_or_init(|| Mutex::new(HashSet::new()))
            .lock().map_err(|_| "device action lock poisoned".to_string())?;
        if !active.insert(serial.to_string()) {
            return Err("@busy".to_string());
        }
        Ok(Self { serial: serial.to_string() })
    }
}

impl Drop for DeviceActionGuard {
    fn drop(&mut self) {
        // Whatever the action did, an earlier device list is out of date.
        crate::adb::invalidate_devices_cache();
        if let Some(actions) = DEVICE_ACTIONS.get() {
            if let Ok(mut active) = actions.lock() {
                active.remove(&self.serial);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) struct StartConfigPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bitrate_kbps: Option<u32>,
}

impl StartConfigPatch {
    fn is_empty(&self) -> bool {
        self.profile.is_none()
            && self.encoder.is_none()
            && self.size.is_none()
            && self.fps.is_none()
            && self.bitrate_kbps.is_none()
    }
}

#[derive(Clone, Debug)]
struct SessionLogs {
    stamp: String,
    run_id: String,
    dir: PathBuf,
}

/// Size at which a log file of the panel is set aside.
const LOG_LIMIT: u64 = 5 * 1024 * 1024;

static SESSION_LOGS: OnceLock<SessionLogs> = OnceLock::new();
static WBEAM_CONFIG_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub(crate) fn wbeam_user_config_path() -> Option<PathBuf> {
    Some(wbeam_user_config_dir()?.join("wbeam.conf"))
}

pub(crate) fn wbeam_user_config_dir() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("wbeam"))
}

// NOSONAR S3776 - Config parsing requires nested file/line iteration
fn parse_wbeam_config_line(line: &str, map: &mut HashMap<String, String>) {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return;
    }
    let Some((k, v)) = line.split_once('=') else {
        return;
    };
    let key = k.trim();
    if !key.starts_with("WBEAM_") || map.contains_key(key) {
        return;
    }
    let mut value = v.trim().to_string();
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        value = value[1..value.len() - 1].to_string();
    }
    map.insert(key.to_string(), value);
}

/// The first file that names a setting decides.
fn read_config(files: &[PathBuf]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for file in files {
        let Ok(raw) = fs::read_to_string(file) else {
            continue;
        };
        for line in raw.lines() {
            parse_wbeam_config_line(line, &mut map);
        }
    }
    map
}

fn default_config_path() -> PathBuf {
    repo_root().join("config/wbeam.conf")
}

fn cached_config_value(key: &str) -> Option<String> {
    let mut cache = WBEAM_CONFIG_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // The user's file is only read. A copy of the defaults in it would hide newer ones.
    let map = cache.get_or_insert_with(|| {
        let files: Vec<PathBuf> = wbeam_user_config_path().into_iter().chain([default_config_path()]).collect();
        read_config(&files)
    });
    map.get(key).cloned()
}

/// The service starts with what the user's file says now, so the panel reads it
/// anew then and asks the service where it is.
pub(crate) fn forget_config() {
    *WBEAM_CONFIG_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// A setting that belongs to this version of the program, not to the user.
pub(crate) fn default_config_value(key: &str) -> Option<String> {
    read_config(&[default_config_path()]).remove(key).filter(|v| !v.is_empty())
}

pub(crate) fn wbeam_config_value(key: &str) -> Option<String> {
    if let Ok(value) = std::env::var(key) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    cached_config_value(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn wbeam_config_u16(key: &str, default: u16) -> u16 {
    wbeam_config_value(key)
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(default)
}

pub(crate) fn wbeam_control_port() -> u16 {
    wbeam_config_u16("WBEAM_CONTROL_PORT", 5001)
}

pub(crate) fn wbeam_stream_port() -> u16 {
    wbeam_config_u16("WBEAM_STREAM_PORT", 5000)
}

// NOSONAR S3776 - Timestamp generation requires nested command fallbacks
fn session_logs() -> &'static SessionLogs {
    SESSION_LOGS.get_or_init(|| {
        let dir = mutable_file("logs", "logs");
        let _ = fs::create_dir_all(&dir);

        let stamp = Command::new("date")
            .args(["+%Y%m%d-%H%M%S"])
            .output()
            .ok()
            .and_then(|out| {
                if out.status.success() {
                    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs().to_string())
                    .unwrap_or_else(|_| "0".to_string())
            });

        let day = Command::new("date")
            .args(["+%Y%m%d"])
            .output()
            .ok()
            .and_then(|out| {
                if out.status.success() {
                    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());

        let counter_file = dir.join(format!(".run.{day}.counter"));
        let prev = fs::read_to_string(&counter_file)
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let next = prev.saturating_add(1);
        let _ = fs::write(&counter_file, format!("{next}"));
        let run_id = format!("{:04}", next);

        // This run adds two files, and each may set one aside.
        prune_logs(&dir, 16, &counter_file);
        SessionLogs { stamp, run_id, dir }
    })
}

/// Every run starts new log files; only the newest `keep` earlier ones stay.
/// Their names start with the time. Other files in the folder are not touched.
fn prune_logs(dir: &Path, keep: usize, counter_file: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut logs = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let ours = name.starts_with(|c: char| c.is_ascii_digit())
            && (name.contains(".ui.") || name.contains(".connect."))
            && (name.ends_with(".log") || name.ends_with(".log.1"));
        if ours {
            logs.push(path);
        } else if name.starts_with(".run.") && name.ends_with(".counter") && path != counter_file {
            let _ = fs::remove_file(&path);
        }
    }
    logs.sort();
    for path in &logs[..logs.len().saturating_sub(keep)] {
        let _ = fs::remove_file(path);
    }
}

pub(crate) fn session_log_dir() -> PathBuf {
    session_logs().dir.clone()
}

fn ui_log_path() -> PathBuf {
    let logs = session_logs();
    logs.dir
        .join(format!("{}.ui.{}.log", logs.stamp, logs.run_id))
}

fn connect_log_path() -> PathBuf {
    let logs = session_logs();
    logs.dir
        .join(format!("{}.connect.{}.log", logs.stamp, logs.run_id))
}

/// Appends a line. A file that would grow past `limit` bytes is set aside
/// first, and replaces the one set aside before.
fn append_log_line(path: &Path, line: &str, limit: u64) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let grown = |size: u64| size + line.len() as u64 + 1 > limit;
    if fs::metadata(path).is_ok_and(|file| grown(file.len())) {
        let _ = fs::rename(path, path.with_extension("log.1"));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Every `curl` goes to the service on this computer, never through a proxy.
pub(crate) fn curl() -> Command {
    curl_for(touch::runtime_dir().as_deref(), wbeam_control_port())
}

fn curl_for(runtime_dir: Option<&Path>, port: u16) -> Command {
    // Another account that took the port gets nothing, and is not believed
    // either: its answers would name the key that the app gets.
    if runtime_dir.is_some_and(|dir| held_by_another_account(port, dir)) {
        return Command::new("false");
    }
    let mut command = Command::new("curl");
    command.args(["--noproxy", "*"]);
    // The service writes a new secret at each start and curl reads it for each
    // request. From a file, because other users can read the arguments.
    if let Some(header) = runtime_dir.map(|dir| dir.join("wbeam-api-header")).filter(|path| path.is_file()) {
        let mut argument = std::ffi::OsString::from("@");
        argument.push(header);
        command.arg("-H").arg(argument);
    }
    command
}

/// The service's port, while another account on this computer listens there.
pub(crate) fn taken_port() -> Option<u16> {
    let port = wbeam_control_port();
    touch::runtime_dir().filter(|dir| held_by_another_account(port, dir)).map(|_| port)
}

/// Whether someone else listens where a request to 127.0.0.1:`port` arrives.
/// `own` is a directory of this user.
fn held_by_another_account(port: u16, own: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(user) = fs::metadata(own).map(|dir| dir.uid()) else {
        return false;
    };
    listening_tables().any(|table| others_listen(&table, port, &[user], &[]))
}

fn listening_tables() -> impl Iterator<Item = String> {
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().filter_map(|table| fs::read_to_string(table).ok())
}

/// Before a key or a pairing code goes through adb: its server, which another
/// account can start first, gets everything that adb is given. Root's and our
/// own are fine.
pub(crate) fn adb_server_is_ours() -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|port| port.parse().ok());
    match fs::metadata("/proc/self") {
        Ok(process) => adb_server_of(listening_tables(), port.unwrap_or(5037), process.uid()),
        Err(_) => Ok(()),
    }
}

fn adb_server_of(
    mut tables: impl Iterator<Item = String>, port: u16, user: u32,
) -> Result<(), String> {
    // adb also tries ::1 when nothing answers on 127.0.0.1.
    const IPV6_LOOPBACK: &str = "00000000000000000000000001000000";
    if tables.any(|table| others_listen(&table, port, &[user, 0], &[IPV6_LOOPBACK])) {
        return Err("@adb-not-ours".to_string());
    }
    Ok(())
}

/// `table` is the text of /proc/net/tcp or tcp6, `also` further addresses that
/// count besides the ones that reach 127.0.0.1.
fn others_listen(table: &str, port: u16, trusted: &[u32], also: &[&str]) -> bool {
    // 127.0.0.1, any address, any IPv6 address and 127.0.0.1 as IPv6.
    const HERE: [&str; 4] = [
        "0100007F",
        "00000000",
        "00000000000000000000000000000000",
        "0000000000000000FFFF00000100007F",
    ];
    table.lines().skip(1).any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some((address, at)) = fields.get(1).and_then(|local| local.split_once(':')) else {
            return false;
        };
        fields.get(3) == Some(&"0A")
            && (HERE.contains(&address) || also.contains(&address))
            && u16::from_str_radix(at, 16) == Ok(port)
            && !fields.get(7).and_then(|owner| owner.parse().ok()).is_some_and(|owner| trusted.contains(&owner))
    })
}

#[cfg(test)]
mod panel_io_tests {
    use super::{adb_server_of, append_log_line, curl, curl_for, others_listen, prune_logs};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_log_file_stays_within_its_limit() {
        let dir = std::env::temp_dir().join(format!("wbeam-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("20300101.ui.0001.log");
        for n in 0..30 {
            append_log_line(&path, &format!("line number {n:02}"), 100);
        }
        let current = std::fs::read_to_string(&path).unwrap();
        let before = std::fs::read_to_string(dir.join("20300101.ui.0001.log.1")).unwrap();
        assert!(current.len() <= 100 && before.len() <= 100, "{} {}", current.len(), before.len());
        assert!(current.ends_with("line number 29\n"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_logs_go_and_other_files_stay() {
        let dir = std::env::temp_dir().join(format!("wbeam-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for day in 10..25 {
            std::fs::write(dir.join(format!("203001{day}-000000.ui.0001.log")), "x").unwrap();
            std::fs::write(dir.join(format!("203001{day}-000000.connect.0001.log")), "x").unwrap();
        }
        for other in ["build.log", "20300101-000000.daemon.txt", ".run.20300101.counter", ".run.20300124.counter"] {
            std::fs::write(dir.join(other), "x").unwrap();
        }
        prune_logs(&dir, 16, &dir.join(".run.20300124.counter"));
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left.len(), 16 + 3, "{left:?}");
        assert!(left.contains(&"20300124-000000.ui.0001.log".to_string()));
        assert!(!left.contains(&"20300110-000000.ui.0001.log".to_string()));
        assert!(!left.contains(&".run.20300101.counter".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_service_is_asked_directly_although_a_proxy_is_set() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/health", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let _ = client.read(&mut [0; 1024]);
            let _ = client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        });
        // Nothing listens on port 1: a request through the proxy fails.
        let output = curl()
            .args(["-fsS", "--max-time", "2", &url])
            .env("http_proxy", "http://127.0.0.1:1")
            .env_remove("no_proxy")
            .env_remove("NO_PROXY")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok", "{output:?}");
    }

    #[test]
    fn what_the_computer_can_do_is_read_from_the_service() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        // As the service does: it answers under /v1 only.
        std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let length = client.read(&mut request).unwrap_or(0);
            let body = r#"{"desktop":"gnome","available_backends":["gnome"]}"#;
            let answer = if request[..length].starts_with(b"GET /v1/host-probe ") {
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string()
            };
            let _ = client.write_all(answer.as_bytes());
        });
        assert_eq!(super::host_probe_from(port).available_backends, ["gnome"]);
    }

    #[test]
    fn a_port_that_another_account_listens_on_is_recognised() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid\n\
                     \x20 0: 0100007F:1389 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001\n\
                     \x20 1: 0100007F:1388 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1001\n";
        assert!(others_listen(table, 5001, &[1000], &[]));
        assert!(!others_listen(table, 5001, &[1001], &[]));
        // A connection of theirs is no listener.
        assert!(!others_listen(table, 5000, &[1000], &[]));
    }

    #[test]
    fn a_secret_never_goes_to_an_adb_server_of_another_account() {
        let listening = |address: &str, owner: u32| {
            let line = format!("0: {address}:13AD 00:0 0A 0:0 0:0 0 {owner} 0 1");
            adb_server_of(std::iter::once(format!("header\n {line}\n")), 5037, 1000)
        };
        for address in ["0100007F", "00000000", "00000000000000000000000001000000"] {
            assert_eq!(listening(address, 1001), Err("@adb-not-ours".to_string()), "{address}");
            assert_eq!(listening(address, 1000), Ok(()), "our own");
            assert_eq!(listening(address, 0), Ok(()), "root's");
        }
    }

    #[test]
    fn the_service_gets_the_secret_that_it_wrote_last() {
        let dir = std::env::temp_dir().join(format!("wbeam-header-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/v1/status");
        let server = std::thread::spawn(move || {
            [0, 1].map(|_| {
                let (mut client, _) = listener.accept().unwrap();
                let mut request = [0; 1024];
                let length = client.read(&mut request).unwrap();
                let _ = client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                String::from_utf8_lossy(&request[..length]).into_owned()
            })
        });
        for secret in ["first", "second"] {
            std::fs::write(dir.join("wbeam-api-header"), format!("Authorization: Bearer {secret}\n")).unwrap();
            assert!(curl_for(Some(&dir), port).args(["-fsS", "--max-time", "2", &url]).status().unwrap().success());
        }
        let [first, second] = server.join().unwrap();
        assert!(first.contains("Authorization: Bearer first\r\n"), "{first}");
        assert!(second.contains("Authorization: Bearer second\r\n"), "{second}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

pub(crate) fn connect_log(serial: &str, stream_port: u16, message: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    append_log_line(
        &connect_log_path(),
        &format!(
            "[{}][pid={}][serial={}][port={}] {}",
            ts,
            std::process::id(),
            serial,
            stream_port,
            message
        ),
        LOG_LIMIT,
    );
}

pub(crate) fn ui_service_log(command: &str, phase: &str, details: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    append_log_line(
        &ui_log_path(),
        &format!(
            "[{}][pid={}][cmd={}][{}] {}",
            ts,
            std::process::id(),
            command,
            phase,
            details
        ),
        LOG_LIMIT,
    );
}

/// Whether this differs from what was said last about `command`.
fn is_news(command: &str, said: &str) -> bool {
    static LAST: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    last.insert(command.to_string(), said.to_string()).as_deref() != Some(said)
}

/// For what the panel asks with each look: only news goes to the log, or the
/// looks push everything else out of it.
pub(crate) fn ui_service_log_news(command: &str, phase: &str, details: &str) {
    if is_news(command, &format!("{phase} {details}")) {
        ui_service_log(command, phase, details);
    }
}

fn normalize_encoder_name(value: Option<String>) -> Option<String> {
    let trimmed = value
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase)
        .filter(|v| !v.is_empty())?;
    let normalized = match trimmed.as_str() {
        "h264" => "h264",
        "h265" => "h265",
        _ => return None,
    };
    Some(normalized.to_string())
}

fn normalize_size_name(value: Option<String>) -> Option<String> {
    let trimmed = value
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase)
        .filter(|v| !v.is_empty())?;
    let (w_raw, h_raw) = trimmed.split_once('x')?;
    let mut width = w_raw.parse::<u32>().ok()?.clamp(640, 3840);
    let mut height = h_raw.parse::<u32>().ok()?.clamp(360, 2160);
    if width % 2 == 1 {
        width -= 1;
    }
    if height % 2 == 1 {
        height -= 1;
    }
    Some(format!("{width}x{height}"))
}

fn normalize_runtime_profile(value: Option<String>) -> Option<String> {
    let trimmed = value
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase)
        .filter(|v| !v.is_empty())?;
    match trimmed.as_str() {
        "adaptive" | "adaptive_auto" | "adaptive_locked_backend" => Some("adaptive".to_string()),
        "default" | "baseline" => Some("default".to_string()),
        _ => None,
    }
}

// NOSONAR S3776 - Daemon action URL/body shaping needs explicit option handling
fn normalize_display_mode_param(mode: &str) -> Option<&'static str> {
    match mode.trim().to_lowercase().as_str() {
        "duplicate" => Some("duplicate"),
        "virtual" | "virtual_monitor" => Some("virtual_monitor"),
        "virtual_mirror" | "virtual-duplicate" | "virtual_duplicate" => Some("virtual_mirror"),
        _ => None,
    }
}

fn append_start_query_params(
    url: &mut String,
    display_mode: Option<&str>,
    capture_backend: Option<&str>,
    monitor: Option<&str>,
) {
    if let Some(mode_param) = display_mode.and_then(normalize_display_mode_param) {
        url.push_str("&display_mode=");
        url.push_str(mode_param);
    }
    if let Some(backend) = capture_backend {
        let b = backend.trim().to_lowercase();
        if !b.is_empty() && b != "auto" {
            url.push_str("&capture_backend=");
            url.push_str(&b);
        }
    }
    if let Some(monitor) = monitor.map(str::trim).filter(|monitor| !monitor.is_empty()) {
        url.push_str("&monitor=");
        url.push_str(&encode_query_component(monitor));
    }
}

fn build_start_body_json(start_patch: Option<&StartConfigPatch>) -> Result<Option<String>, String> {
    let Some(patch) = start_patch else { return Ok(None) };
    if patch.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(patch)
        .map(Some)
        .map_err(|e| format!("serialize start patch failed: {e}"))
}

/// Percent-encode a query component (not a full URL). ADB serials are not
/// guaranteed to be URL-safe; '&', '#', '?' and '=' must never change the API
/// route/query parameters supplied to the local daemon.
pub(crate) fn encode_query_component(raw: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod query_encoding_tests {
    use super::encode_query_component;

    #[test]
    fn plain_serial_is_unchanged() {
        assert_eq!(encode_query_component("ABC-123._~"), "ABC-123._~");
    }

    #[test]
    fn serial_cannot_inject_query_parameters() {
        assert_eq!(
            encode_query_component("USB&stream_port=9999#frag"),
            "USB%26stream_port%3D9999%23frag"
        );
    }

    #[test]
    fn utf8_and_spaces_are_encoded_bytewise() {
        assert_eq!(encode_query_component("a b/ą"), "a%20b%2F%C4%85");
    }
}

fn daemon_post_action(
    action: &str,
    serial: &str,
    stream_port: u16,
    display_mode: Option<&str>,
    start_patch: Option<&StartConfigPatch>,
    capture_backend: Option<&str>,
    monitor: Option<&str>,
) -> Result<String, String> {
    let control_port = wbeam_control_port();
    let serial_param = encode_query_component(serial);
    let mut url = format!(
        "http://127.0.0.1:{control_port}/v1/{action}?serial={serial_param}&stream_port={stream_port}"
    );
    if action == "start" {
        append_start_query_params(&mut url, display_mode, capture_backend, monitor);
    }
    let body_json = if action == "start" {
        build_start_body_json(start_patch)?
    } else {
        None
    };

    let mut curl_args: Vec<String> = vec![
        "-sS".to_string(),
        "--max-time".to_string(),
        "3".to_string(),
        "-X".to_string(),
        "POST".to_string(),
    ];
    if let Some(ref body) = body_json {
        curl_args.push("-H".to_string());
        curl_args.push("Content-Type: application/json".to_string());
        curl_args.push("--data".to_string());
        curl_args.push(body.clone());
    }
    curl_args.push("-w".to_string());
    curl_args.push("\nHTTP_STATUS:%{http_code}".to_string());
    curl_args.push(url.clone());

    let output = curl()
        .args(&curl_args)
        .output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() { "@service-unreachable".to_string() } else { stderr });
    }

    let body = String::from_utf8_lossy(&output.stdout).to_string();
    let (payload, status_line) = body
        .rsplit_once("\nHTTP_STATUS:")
        .unwrap_or((body.as_str(), "000"));
    let status_code = status_line.trim();
    ui_service_log(
        "daemon_post_action",
        "http",
        &format!(
            "action={} serial={} port={} status={}",
            action, serial, stream_port, status_code
        ),
    );
    if !status_code.starts_with('2') {
        return Err(refusal(payload, status_code));
    }
    Ok(payload.trim().to_string())
}

/// What the service said about a refused request, or its status code.
fn refusal(payload: &str, status_code: &str) -> String {
    let answer: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    ["error", "last_error"]
        .iter()
        .find_map(|key| answer.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| format!("@service-failed|{status_code}"))
}

/// The computer's name, empty when the kernel does not say. Asked of the kernel,
/// because not every system has the `hostname` command.
pub(crate) fn computer_name() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname").map(|name| name.trim().to_string()).unwrap_or_default()
}

#[tauri::command]
fn host_name() -> String {
    computer_name()
}

#[tauri::command]
async fn host_probe_brief() -> HostProbeBrief {
    match tauri::async_runtime::spawn_blocking(host_probe_brief_blocking).await {
        Ok(probe) => probe,
        Err(err) => {
            ui_service_log("host_probe_brief", "error", &format!("worker failed: {err}"));
            HostProbeBrief {
                reachable: false,
                session: "unknown".into(),
                desktop: "unknown".into(),
                capture_mode: "unknown".into(),
                supported: false,
                available_backends: Vec::new(),
                portal_can_extend: None,
                touch: "unsupported",
                monitors: Vec::new(),
            }
        }
    }
}

fn host_probe_brief_blocking() -> HostProbeBrief {
    host_probe_from(wbeam_control_port())
}

fn host_probe_from(control_port: u16) -> HostProbeBrief {
    let url = format!("http://127.0.0.1:{control_port}/v1/host-probe");
    let output = curl()
        .args(["-fsS", "--max-time", "1", &url])
        .output();

    let Ok(output) = output else {
        ui_service_log_news("host_probe_brief", "error", "curl failed");
        return HostProbeBrief {
            reachable: false,
            session: "unknown".to_string(),
            desktop: "unknown".to_string(),
            capture_mode: "unknown".to_string(),
            supported: false,
            available_backends: Vec::new(),
            portal_can_extend: None,
            touch: "unsupported",
            monitors: Vec::new(),
        };
    };

    if !output.status.success() {
        ui_service_log_news("host_probe_brief", "error", "curl non-success");
        return HostProbeBrief {
            reachable: false,
            session: "unknown".to_string(),
            desktop: "unknown".to_string(),
            capture_mode: "unknown".to_string(),
            supported: false,
            available_backends: Vec::new(),
            portal_can_extend: None,
            touch: "unsupported",
            monitors: Vec::new(),
        };
    }

    let body = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    // Only the ways of capturing that the panel knows.
    let available_backends = json
        .get("available_backends")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|backend| matches!(*backend, "gnome" | "kde" | "wlroots" | "evdi" | "wayland_portal"))
                .map(str::to_string)
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    let desktop = json.get("desktop").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let probe = HostProbeBrief {
        reachable: true,
        touch: touch::state(&desktop),
        session: json
            .get("session")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        desktop,
        capture_mode: json
            .get("capture_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        supported: json
            .get("supported")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        available_backends,
        portal_can_extend: json.get("portal_can_extend").and_then(|v| v.as_bool()),
        monitors: json
            .get("monitors")
            .and_then(|v| v.as_array())
            .map(|items| items.iter().filter_map(|item| Monitor::deserialize(item).ok()).collect())
            .unwrap_or_default(),
    };
    ui_service_log_news(
        "host_probe_brief",
        "ok",
        &format!(
            "reachable={} mode={} supported={}",
            probe.reachable, probe.capture_mode, probe.supported
        ),
    );
    probe
}

fn resolve_supported_capture_backend(
    requested: Option<&str>,
    extends: bool,
    probe: &HostProbeBrief,
) -> Result<&'static str, String> {
    if !probe.reachable || !probe.supported {
        return Err("@session-unsupported".to_string());
    }
    let available = |backend: &str| probe.available_backends.iter().any(|v| v == backend);
    let requested = requested.unwrap_or("auto").trim().to_ascii_lowercase();
    match requested.as_str() {
        // GNOME and KDE add a display and mirror a screen by themselves.
        "gnome" | "" | "auto" if available("gnome") => Ok("gnome"),
        "kde" | "" | "auto" if available("kde") => Ok("kde"),
        // Sway's own way only adds a display.
        "wlroots" | "" | "auto" if extends && available("wlroots") => Ok("wlroots"),
        "evdi" if available("evdi") => Ok("evdi"),
        "wayland_portal" if available("wayland_portal") => Ok("wayland_portal"),
        "evdi" => Err("@driver-missing".to_string()),
        "wayland_portal" => Err("@portal-missing".to_string()),
        "" | "auto" => {
            if probe.capture_mode == "wayland_portal" && available("wayland_portal") {
                return Ok("wayland_portal");
            }
            if available("evdi") {
                return Ok("evdi");
            }
            if available("wayland_portal") {
                return Ok("wayland_portal");
            }
            Err("@no-capture".to_string())
        }
        _ => Err("@no-capture".to_string()),
    }
}

/// Only where the streamer can tell which display the device shows: the desktop's
/// own, or the driver's on GNOME.
fn main_screen_possible(backend: &str, extends: bool) -> bool {
    extends && matches!(backend, "gnome" | "kde" | "evdi")
}

/// Whether a start takes input from the device. The desktop's own display gets it
/// through the desktop; the other ways need the permission for virtual devices, and
/// a display that the desktop knows: the added one or the mirrored one.
fn input_possible(backend: &str, extends: bool, permission: &str) -> bool {
    matches!(backend, "gnome" | "kde" | "wlroots") || (permission == "ready" && (backend == "evdi" || !extends))
}

#[cfg(test)]
mod capture_backend_policy_tests {
    use super::{input_possible, main_screen_possible, resolve_supported_capture_backend, HostProbeBrief};

    fn probe(default: &str, available: &[&str]) -> HostProbeBrief {
        HostProbeBrief {
            monitors: Vec::new(),
            reachable: true,
            session: "wayland".into(),
            desktop: "kde".into(),
            capture_mode: default.into(),
            supported: true,
            available_backends: available.iter().map(|v| (*v).into()).collect(),
            portal_can_extend: None,
            touch: "ready",
        }
    }

    #[test]
    fn explicit_evdi_is_not_blocked_by_portal_default() {
        let host = probe("wayland_portal", &["wayland_portal", "evdi"]);
        assert_eq!(resolve_supported_capture_backend(Some("evdi"), true, &host).unwrap(), "evdi");
    }

    #[test]
    fn only_an_added_display_of_the_desktop_or_the_driver_can_be_the_main_screen() {
        assert!(main_screen_possible("kde", true));
        assert!(!main_screen_possible("kde", false) && !main_screen_possible("wayland_portal", true));
    }

    #[test]
    fn a_way_of_capturing_that_the_panel_does_not_know_is_never_used() {
        let host = probe("other", &["other", "evdi"]);
        assert_eq!(resolve_supported_capture_backend(Some("auto"), true, &host).unwrap(), "evdi");
        assert!(resolve_supported_capture_backend(None, true, &probe("other", &["other"])).is_err());
        assert!(resolve_supported_capture_backend(Some("other"), true, &host).is_err());
    }

    #[test]
    fn explicit_unavailable_backend_is_rejected() {
        let host = probe("wayland_portal", &["wayland_portal"]);
        assert!(resolve_supported_capture_backend(Some("evdi"), true, &host).is_err());
        assert_eq!(resolve_supported_capture_backend(None, true, &host).unwrap(), "wayland_portal");
    }

    #[test]
    fn gnome_adds_and_mirrors_screens_itself() {
        let host = probe("wayland_portal", &["gnome", "wayland_portal", "evdi"]);
        for requested in [None, Some("auto"), Some("gnome")] {
            assert_eq!(resolve_supported_capture_backend(requested, true, &host).unwrap(), "gnome");
        }
        let mut url = String::new();
        super::append_start_query_params(&mut url, Some("duplicate"), Some("gnome"), Some("DP-1&x=1"));
        assert!(url.ends_with("&capture_backend=gnome&monitor=DP-1%26x%3D1"), "{url}");
        assert_eq!(resolve_supported_capture_backend(Some("evdi"), true, &host).unwrap(), "evdi");
    }

    #[test]
    fn kde_adds_and_mirrors_screens_itself_before_the_portal_and_the_driver() {
        let host = probe("wayland_portal", &["kde", "wayland_portal", "evdi"]);
        for requested in [None, Some("auto"), Some("kde")] {
            assert_eq!(resolve_supported_capture_backend(requested, true, &host).unwrap(), "kde");
        }
        assert_eq!(resolve_supported_capture_backend(None, false, &host).unwrap(), "kde", "KDE mirrors too");
    }

    #[test]
    fn sway_adds_displays_itself_and_leaves_mirroring_to_the_portal() {
        let host = probe("wayland_portal", &["wlroots", "wayland_portal"]);
        assert_eq!(resolve_supported_capture_backend(None, true, &host).unwrap(), "wlroots");
        assert_eq!(resolve_supported_capture_backend(None, false, &host).unwrap(), "wayland_portal");
        assert!(input_possible("wlroots", true, "unsupported"));
    }

    #[test]
    fn touch_needs_no_permission_on_the_desktops_own_display() {
        assert!(input_possible("kde", true, "unsupported"));
        assert!(input_possible("gnome", true, "setup"));
        assert!(!input_possible("evdi", true, "setup"));
        assert!(input_possible("evdi", true, "ready"));
        assert!(input_possible("wayland_portal", false, "ready"));
        assert!(!input_possible("wayland_portal", true, "ready"));
    }

    #[test]
    fn offline_host_does_not_connect() {
        let mut host = probe("wayland_portal", &["wayland_portal"]);
        host.reachable = false;
        assert!(resolve_supported_capture_backend(None, true, &host).is_err());
    }
}

fn reject_device_connect(
    serial: &str,
    stream_port: u16,
    effective_stream_port: u16,
    normalized_mode: &str,
    message: String,
) -> Result<(), String> {
    ui_service_log(
        "device_connect",
        "error",
        &format!(
            "serial={} requested_port={} effective_port={} mode={} err={}",
            serial, stream_port, effective_stream_port, normalized_mode, message
        ),
    );
    connect_log(serial, effective_stream_port, &message);
    Err(message)
}

fn ensure_supported_display_mode(
    serial: &str,
    stream_port: u16,
    effective_stream_port: u16,
    normalized_mode: &str,
) -> Result<(), String> {
    if normalize_display_mode_param(normalized_mode).is_some() {
        return Ok(());
    }
    let msg = format!("Unsupported display mode: {normalized_mode}");
    reject_device_connect(
        serial,
        stream_port,
        effective_stream_port,
        normalized_mode,
        msg,
    )
}

/// The port in the service's answer to a start, when it is not the asked one.
fn moved_port(reply: &str, asked: u16) -> Option<u16> {
    let reply: Value = serde_json::from_str(reply).ok()?;
    let port = u16::try_from(reply.get("stream_port")?.as_u64()?).ok()?;
    (port > 0 && port != asked).then_some(port)
}

#[cfg(test)]
mod moved_port_tests {
    use super::moved_port;

    #[test]
    fn the_answer_to_a_start_names_the_port_that_is_used() {
        assert_eq!(moved_port(r#"{"state":"STARTING","stream_port":5003}"#, 5002), Some(5003));
        assert_eq!(moved_port(r#"{"state":"STARTING","stream_port":5002}"#, 5002), None);
        assert_eq!(moved_port("not json", 5002), None);
    }
}

fn daemon_start_connect(
    serial: &str,
    stream_port: u16,
    effective_stream_port: u16,
    normalized_mode: &str,
    start_patch: &StartConfigPatch,
    connect_capture_backend: Option<&str>,
    monitor: Option<&str>,
) -> Result<String, String> {
    daemon_post_action(
        "start",
        serial,
        effective_stream_port,
        Some(normalized_mode),
        Some(start_patch),
        connect_capture_backend,
        monitor,
    )
    .map_err(|err| {
        ui_service_log(
            "device_connect",
            "error",
            &format!(
                "serial={} requested_port={} effective_port={} err={}",
                serial, stream_port, effective_stream_port, err
            ),
        );
        connect_log(
            serial,
            effective_stream_port,
            &format!("device_connect daemon_post_action error='{}'", err),
        );
        err
    })
}

#[tauri::command]
async fn device_connect(
    serial: String,
    stream_port: u16,
    display_mode: Option<String>,
    connect_encoder: Option<String>,
    connect_size: Option<String>,
    connect_runtime_profile: Option<String>,
    connect_capture_backend: Option<String>,
    connect_manual_fps: Option<u32>,
    connect_manual_bitrate_kbps: Option<u32>,
    device_id: Option<String>,
    touch: Option<bool>,
    main_screen: Option<bool>,
    monitor: Option<String>,
    audio: Option<bool>,
    clipboard: Option<bool>,
) -> Result<String, String> {
    let guard = DeviceActionGuard::acquire(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        device_connect_blocking(
            serial, stream_port, display_mode, connect_encoder, connect_size,
            connect_runtime_profile, connect_capture_backend,
            connect_manual_fps, connect_manual_bitrate_kbps, device_id, touch, main_screen, monitor,
            audio, clipboard,
        )
    })
    .await
    .map_err(|e| format!("device_connect worker failed: {e}"))?
}

// NOSONAR S3776 - Connect implementation normalizes several inputs
fn device_connect_blocking(
    serial: String,
    stream_port: u16,
    display_mode: Option<String>,
    connect_encoder: Option<String>,
    connect_size: Option<String>,
    connect_runtime_profile: Option<String>,
    connect_capture_backend: Option<String>,
    connect_manual_fps: Option<u32>,
    connect_manual_bitrate_kbps: Option<u32>,
    device_id: Option<String>,
    touch: Option<bool>,
    main_screen: Option<bool>,
    monitor: Option<String>,
    audio: Option<bool>,
    clipboard: Option<bool>,
) -> Result<String, String> {
    service_ready_for_device_actions()?;
    let mut effective_stream_port =
        port_for_start(&serial, resolve_stream_port_for_serial(&serial, stream_port));
    if effective_stream_port != stream_port {
        ui_service_log(
            "device_connect",
            "port_remap",
            &format!(
                "serial={} requested_port={} effective_port={}",
                serial, stream_port, effective_stream_port
            ),
        );
    }
    if effective_stream_port == 0 {
        effective_stream_port = 5000;
    }
    let host_probe = host_probe_brief_blocking();
    let start_patch = StartConfigPatch {
        profile: normalize_runtime_profile(connect_runtime_profile),
        encoder: normalize_encoder_name(connect_encoder),
        size: normalize_size_name(connect_size),
        fps: connect_manual_fps.map(|f| f.clamp(24, 120)),
        bitrate_kbps: connect_manual_bitrate_kbps.map(|b| b.clamp(1_000, 300_000)),
    };
    let chosen_mode = display_mode.unwrap_or_else(|| "duplicate".to_string());
    let normalized_mode = chosen_mode.trim().to_lowercase();
    ensure_supported_display_mode(&serial, stream_port, effective_stream_port, &normalized_mode)?;
    let extends = normalized_mode == "virtual_monitor";
    let supported_backend =
        resolve_supported_capture_backend(connect_capture_backend.as_deref(), extends, &host_probe)?;
    ui_service_log(
        "device_connect",
        "begin",
        &format!(
            "serial={} requested_port={} effective_port={} requested_mode={} runtime_profile={} encoder={} size={}",
            serial,
            stream_port,
            effective_stream_port,
            normalized_mode,
            start_patch.profile.as_deref().unwrap_or("-"),
            start_patch.encoder.as_deref().unwrap_or("-"),
            start_patch.size.as_deref().unwrap_or("-")
        ),
    );
    connect_log(&serial, effective_stream_port, "device_connect begin");
    let main_screen = main_screen == Some(true) && main_screen_possible(supported_backend, extends);
    let wanted = touch::Allowed {
        touch: touch == Some(true) && input_possible(supported_backend, extends, host_probe.touch),
        main_screen,
        clipboard: clipboard == Some(true),
        audio: audio == Some(true),
    };
    let blocked = (wanted.touch || wanted.clipboard).then(|| touch_blocked(&serial)).flatten();
    if let Some(reason) = blocked {
        connect_log(&serial, effective_stream_port, &format!("touch and clipboard stay off: {reason}"));
    }
    let allowed = wanted.unless_exposed(blocked.is_some());
    let key = touch::prepare(effective_stream_port, device_id.as_deref().unwrap_or(&serial), allowed)?;
    adb_prepare_connect(&serial, effective_stream_port, &key)?;
    connect_log(
        &serial,
        effective_stream_port,
        "device_connect daemon_post_action start",
    );
    let resp = daemon_start_connect(
        &serial,
        stream_port,
        effective_stream_port,
        &normalized_mode,
        &start_patch,
        Some(supported_backend),
        monitor.as_deref().filter(|_| !extends),
    )?;
    if let Some(port) = moved_port(&resp, effective_stream_port) {
        // Another device's stream got the port first. Set the app up for the one in use.
        connect_log(&serial, port, &format!("the service uses port {port}; connecting the app again"));
        let key = touch::prepare(port, device_id.as_deref().unwrap_or(&serial), allowed)?;
        adb_prepare_connect(&serial, port, &key)?;
        // Over the cable the service sends the key, from the new session file.
        if adb::is_cable(&serial) {
            daemon_start_connect(
                &serial,
                stream_port,
                port,
                &normalized_mode,
                &start_patch,
                Some(supported_backend),
                monitor.as_deref().filter(|_| !extends),
            )?;
        }
        effective_stream_port = port;
    }
    ui_service_log(
        "device_connect",
        "ok",
        &format!(
            "serial={} requested_port={} effective_port={}",
            serial, stream_port, effective_stream_port
        ),
    );
    connect_log(
        &serial,
        effective_stream_port,
        &format!("device_connect ok response='{}'", resp),
    );
    Ok(resp)
}

/// "Connect" for a device on the cable without USB debugging: the service
/// switches it over, and its app answers.
#[tauri::command]
async fn usb_connect(serial: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        service_ready_for_device_actions()?;
        let id = encode_query_component(&serial);
        let url = format!("http://127.0.0.1:{}/v1/usb-connect?id={id}", wbeam_control_port());
        let output = curl()
            .args(["-fsS", "--max-time", "5", "-X", "POST", &url])
            .output()
            .map_err(|e| format!("curl failed: {e}"))?;
        adb::invalidate_devices_cache();
        if !output.status.success() {
            connect_log(&serial, 0, &format!("usb-connect failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
            return Err("@usb-connect-failed".to_string());
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("usb_connect worker failed: {e}"))?
}

#[tauri::command]
async fn device_disconnect(serial: String, stream_port: u16) -> Result<String, String> {
    let guard = DeviceActionGuard::acquire(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        device_disconnect_blocking(serial, stream_port)
    })
    .await
    .map_err(|e| format!("device_disconnect worker failed: {e}"))?
}

fn device_disconnect_blocking(serial: String, stream_port: u16) -> Result<String, String> {
    service_ready_for_device_actions()?;
    let effective_stream_port = resolve_stream_port_for_serial(&serial, stream_port);
    ui_service_log(
        "device_disconnect",
        "begin",
        &format!(
            "serial={} requested_port={} effective_port={}",
            serial, stream_port, effective_stream_port
        ),
    );
    let mut res = daemon_post_action("stop", &serial, effective_stream_port, None, None, None, None);
    if res.is_err() {
        // Fallback: stream port may have drifted from stale UI mapping.
        let control_port = wbeam_control_port();
        let serial_param = encode_query_component(&serial);
        let url = format!("http://127.0.0.1:{control_port}/v1/stop?serial={serial_param}");
        let output = curl()
            .args(["-sS", "--fail", "--max-time", "3", "-X", "POST", &url])
            .output()
            .map_err(|e| format!("curl failed: {e}"))?;
        if output.status.success() {
            res = Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
    }
    touch::forget_key_after(&res, effective_stream_port);
    if res.is_ok() {
        let _ = launch_app(&serial, effective_stream_port, None, false);
    }
    match &res {
        Ok(_) => ui_service_log(
            "device_disconnect",
            "ok",
            &format!(
                "serial={} requested_port={} effective_port={}",
                serial, stream_port, effective_stream_port
            ),
        ),
        Err(err) => ui_service_log(
            "device_disconnect",
            "error",
            &format!(
                "serial={} requested_port={} effective_port={} err={}",
                serial, stream_port, effective_stream_port, err
            ),
        ),
    }
    res
}

const PACKAGED_ROOT: &str = "/usr/lib/waybeam";

/// The package (`<root>/bin/`) or the checkout that a program belongs to.
fn root_above(program: &Path) -> Option<PathBuf> {
    program.ancestors().skip(1).find(|dir| dir.join("config/wbeam.conf").is_file()).map(Path::to_path_buf)
}

pub(crate) fn repo_root() -> PathBuf {
    if let Ok(root) = std::env::var("WBEAM_ROOT") {
        let candidate = PathBuf::from(root);
        if candidate.exists() {
            return fs::canonicalize(&candidate).unwrap_or(candidate);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| root_above(&fs::canonicalize(&exe).unwrap_or(exe)))
        // A build outside the checkout, as in development, still knows its sources.
        .or_else(|| root_above(Path::new(env!("CARGO_MANIFEST_DIR"))).filter(|root| root.join("host").is_dir()))
        .unwrap_or_else(|| PathBuf::from(PACKAGED_ROOT))
}

pub(crate) fn state_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|base| base.join("wbeam"))
}

/// A file that changes while the program runs. An installed root is read-only,
/// so there it goes to the state directory, as the `wbeam` command does.
pub(crate) fn mutable_file(in_checkout: &str, installed: &str) -> PathBuf {
    let root = repo_root();
    match state_dir() {
        Some(state) if root.join("VERSION.txt").is_file() => state.join(installed),
        _ => root.join(in_checkout),
    }
}

/// What the window needs to draw reliably, unless the user chose otherwise.
fn start_environment(var: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, &'static str)> {
    let mut wanted = Vec::new();
    if var("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        wanted.push(("WEBKIT_DISABLE_DMABUF_RENDERER", "1"));
    }
    let wayland = var("XDG_SESSION_TYPE").as_deref() == Some("wayland") || var("WAYLAND_DISPLAY").is_some();
    if wayland && var("DISPLAY").is_some_and(|display| !display.is_empty()) && var("GDK_BACKEND").is_none() {
        wanted.push(("GDK_BACKEND", "x11"));
    }
    wanted
}

#[cfg(test)]
mod layout_tests {
    use super::{is_news, read_config, root_above, start_environment};
    use std::fs;

    #[test]
    fn what_stays_the_same_is_logged_once() {
        let heard = ["on", "on", "off", "off", "on"].map(|said| is_news("a-test", said));
        assert_eq!(heard, [true, false, true, false, true]);
    }

    #[test]
    fn a_program_finds_its_package_or_checkout() {
        let base = std::env::temp_dir().join(format!("wbeam-root-test-{}", std::process::id()));
        for (root, program) in [("usr/lib/waybeam", "bin/panel"), ("src/WBeam", "host/rust/target/release/panel")] {
            let root = base.join(root);
            fs::create_dir_all(root.join("config")).unwrap();
            fs::write(root.join("config/wbeam.conf"), "").unwrap();
            assert_eq!(root_above(&root.join(program)), Some(root.clone()));
        }
        assert_eq!(root_above(&base.join("elsewhere/bin/panel")), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_users_file_wins_and_new_defaults_still_arrive() {
        let dir = std::env::temp_dir().join(format!("wbeam-config-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (user, defaults) = (dir.join("user.conf"), dir.join("defaults.conf"));
        fs::write(&defaults, "WBEAM_STREAM_PORT=5000\nWBEAM_CONTROL_PORT=5001\n").unwrap();
        fs::write(&user, "WBEAM_STREAM_PORT=6000\n").unwrap();
        let map = read_config(&[user, defaults]);
        assert_eq!(map["WBEAM_STREAM_PORT"], "6000");
        assert_eq!(map["WBEAM_CONTROL_PORT"], "5001");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_window_settings_are_only_defaults() {
        let with = |set: &'static [(&str, &str)]| {
            start_environment(move |name| set.iter().find(|(key, _)| *key == name).map(|(_, v)| v.to_string()))
        };
        assert_eq!(
            with(&[("XDG_SESSION_TYPE", "wayland"), ("DISPLAY", ":0")]),
            [("WEBKIT_DISABLE_DMABUF_RENDERER", "1"), ("GDK_BACKEND", "x11")]
        );
        assert_eq!(with(&[("WAYLAND_DISPLAY", "wayland-0")]), [("WEBKIT_DISABLE_DMABUF_RENDERER", "1")]);
        assert!(with(&[("WEBKIT_DISABLE_DMABUF_RENDERER", "0"), ("WAYLAND_DISPLAY", "w"), ("DISPLAY", ":0"), ("GDK_BACKEND", "wayland")]).is_empty());
    }
}

pub(crate) fn or_unknown(value: Option<String>) -> String {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn main() {
    // Before GTK starts, which reads them.
    for (name, value) in start_environment(|name| std::env::var(name).ok()) {
        std::env::set_var(name, value);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // The start at login may find it running; then nothing should appear.
            if !argv.iter().any(|argument| argument == background::HIDDEN) {
                background::show(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            if service::unit_file_path().exists() {
                service::ensure_streamer_entry();
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(branding::APP_NAME);
            }
            // The window starts invisible, so that a hidden start never flashes it.
            if !std::env::args().any(|argument| argument == background::HIDDEN) {
                background::show(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if background::keeps_running() {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            host_name,
            list_devices_basic,
            service_status,
            host_probe_brief,
            evdi_deps_check,
            virtual_install_deps_start,
            virtual_install_deps_status,
            device_connect,
            device_disconnect,
            usb_connect,
            device_install_app,
            device_stream_stats,
            touch::touch_allow,
            touch::screen_keyboard,
            touch::set_screen_keyboard,
            background::set_background,
            background::start_at_login,
            background::set_start_at_login,
            background::notify_if_hidden,
            files::send_files,
            files::files_status,
            files::cancel_files,
            files::pick_files,
            report::write_problem_report,
            release::newer_release,
            release::open_release_page,
            adb_pair_device,
            adb_connect_device,
            adb_disconnect_device,
            adb_mdns_services,
            adb_pair_qr,
            pairing_qr,
            adb::device_prepare_ports,
            service_install,
            service_uninstall,
            service_start,
            service_stop,
            service_update
        ])
        .run(tauri::generate_context!())
        .expect("failed to run tauri app");
}
