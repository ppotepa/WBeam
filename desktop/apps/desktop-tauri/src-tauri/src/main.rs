#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adb;
mod branding;
// The service's own rule for which adb names are one device.
#[path = "../../../../../host/rust/crates/wbeamd-core/src/domain/device_name.rs"]
mod device_name;
mod device_setup;
mod profiles;
mod process_timeout;
mod service;
mod stream_stats;
mod touch;
mod virtual_monitor;

use crate::adb::{
    adb_prepare_connect, launch_app, list_devices_basic, port_for_start,
    resolve_stream_port_for_serial, touch_blocked,
};
use crate::device_setup::{adb_connect_device, adb_pair_device, device_install_app};
use crate::profiles::{find_trained_profile, list_trained_profiles, migrate_legacy_profiles_once};
use crate::service::{
    service_install, service_ready_for_device_actions, service_start, service_status, service_stop,
    service_uninstall,
};
use crate::stream_stats::device_stream_stats;
use crate::virtual_monitor::{
    evdi_deps_check, virtual_doctor, virtual_install_deps_start, virtual_install_deps_status,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostProbeBrief {
    reachable: bool,
    os: String,
    session: String,
    desktop: String,
    capture_mode: String,
    supported: bool,
    available_backends: Vec<String>,
    evdi_available: bool,
    // Unknown for an older service or while the portal has not answered.
    portal_can_extend: Option<bool>,
    /// "ready", "setup" or "unsupported", see `touch::state`.
    touch: &'static str,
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
            return Err(format!("Device {serial} already has an action in progress"));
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) intra_only: Option<bool>,
}

impl StartConfigPatch {
    fn is_empty(&self) -> bool {
        self.profile.is_none()
            && self.encoder.is_none()
            && self.size.is_none()
            && self.fps.is_none()
            && self.bitrate_kbps.is_none()
            && self.intra_only.is_none()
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
static WBEAM_CONFIG_CACHE: OnceLock<HashMap<String, String>> = OnceLock::new();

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

fn wbeam_config_cache() -> &'static HashMap<String, String> {
    // The user's file is only read. A copy of the defaults in it would hide newer ones.
    WBEAM_CONFIG_CACHE.get_or_init(|| {
        let files: Vec<PathBuf> = wbeam_user_config_path().into_iter().chain([default_config_path()]).collect();
        read_config(&files)
    })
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
    wbeam_config_cache()
        .get(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn wbeam_config_u16(key: &str, default: u16) -> u16 {
    wbeam_config_value(key)
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(default)
}

pub(crate) fn wbeam_config_bool(key: &str, default: bool) -> bool {
    wbeam_config_value(key)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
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

        SessionLogs { stamp, run_id, dir }
    })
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
    let mut command = Command::new("curl");
    command.args(["--noproxy", "*"]);
    command
}

#[cfg(test)]
mod panel_io_tests {
    use super::{append_log_line, curl};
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

fn normalize_encoder_name(value: Option<String>) -> Option<String> {
    let trimmed = value
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase)
        .filter(|v| !v.is_empty())?;
    let normalized = match trimmed.as_str() {
        "h264" => "h264",
        "h265" => "h265",
        "rawpng" | "raw-png" => "rawpng",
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

fn normalize_profile_selector(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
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

fn is_virtual_mode(mode: &str) -> bool {
    matches!(
        mode,
        "virtual" | "virtual_monitor" | "virtual_mirror" | "virtual-duplicate" | "virtual_duplicate"
    )
}

fn should_skip_virtual_doctor(mode: &str, is_wayland_portal: bool) -> bool {
    is_wayland_portal && is_virtual_mode(mode)
}

fn append_start_query_params(
    url: &mut String,
    display_mode: Option<&str>,
    capture_backend: Option<&str>,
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
) -> Result<String, String> {
    let control_port = wbeam_control_port();
    let serial_param = encode_query_component(serial);
    let mut url = format!(
        "http://127.0.0.1:{control_port}/v1/{action}?serial={serial_param}&stream_port={stream_port}"
    );
    if action == "start" {
        append_start_query_params(&mut url, display_mode, capture_backend);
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
        return Err(if stderr.is_empty() {
            "Host API unreachable. Verify desktop service is running.".to_string()
        } else {
            stderr
        });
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
        let trimmed = payload.trim();
        if trimmed.is_empty() {
            return Err(format!(
                "daemon action failed: {action} (http={status_code})"
            ));
        }
        return Err(trimmed.to_string());
    }
    Ok(payload.trim().to_string())
}

#[tauri::command]
fn ping() -> &'static str {
    "pong"
}

#[tauri::command]
fn host_name() -> String {
    Command::new("hostname")
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown-host".to_string())
}

#[tauri::command]
async fn host_probe_brief() -> HostProbeBrief {
    match tauri::async_runtime::spawn_blocking(host_probe_brief_blocking).await {
        Ok(probe) => probe,
        Err(err) => {
            ui_service_log("host_probe_brief", "error", &format!("worker failed: {err}"));
            HostProbeBrief {
                reachable: false,
                os: "unknown".into(),
                session: "unknown".into(),
                desktop: "unknown".into(),
                capture_mode: "unknown".into(),
                supported: false,
                available_backends: Vec::new(),
                evdi_available: false,
                portal_can_extend: None,
                touch: "unsupported",
            }
        }
    }
}

fn host_probe_brief_blocking() -> HostProbeBrief {
    ui_service_log("host_probe_brief", "begin", "");
    let control_port = wbeam_control_port();
    let url = format!("http://127.0.0.1:{control_port}/host-probe");
    let output = curl()
        .args(["-fsS", "--max-time", "1", &url])
        .output();

    let Ok(output) = output else {
        ui_service_log("host_probe_brief", "error", "curl failed");
        return HostProbeBrief {
            reachable: false,
            os: "unknown".to_string(),
            session: "unknown".to_string(),
            desktop: "unknown".to_string(),
            capture_mode: "unknown".to_string(),
            supported: false,
            available_backends: Vec::new(),
            evdi_available: false,
            portal_can_extend: None,
            touch: "unsupported",
        };
    };

    if !output.status.success() {
        ui_service_log("host_probe_brief", "error", "curl non-success");
        return HostProbeBrief {
            reachable: false,
            os: "unknown".to_string(),
            session: "unknown".to_string(),
            desktop: "unknown".to_string(),
            capture_mode: "unknown".to_string(),
            supported: false,
            available_backends: Vec::new(),
            evdi_available: false,
            portal_can_extend: None,
            touch: "unsupported",
        };
    }

    let body = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    // Filter the daemon's legacy backend names out of the user-facing API.
    let available_backends = json
        .get("available_backends")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|backend| matches!(*backend, "evdi" | "wayland_portal"))
                .map(str::to_string)
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    let desktop = json.get("desktop").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let probe = HostProbeBrief {
        reachable: true,
        touch: touch::state(&desktop),
        os: json
            .get("os")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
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
        evdi_available: json.get("evdi_available").and_then(|v| v.as_bool()).unwrap_or(false),
        portal_can_extend: json.get("portal_can_extend").and_then(|v| v.as_bool()),
    };
    ui_service_log(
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
    probe: &HostProbeBrief,
) -> Result<&'static str, String> {
    if !probe.reachable || !probe.supported {
        return Err("Host is unavailable or the current session is unsupported".to_string());
    }
    let available = |backend: &str| probe.available_backends.iter().any(|v| v == backend);
    let requested = requested.unwrap_or("auto").trim().to_ascii_lowercase();
    match requested.as_str() {
        "evdi" if available("evdi") => Ok("evdi"),
        "wayland_portal" if available("wayland_portal") => Ok("wayland_portal"),
        "evdi" => Err("EVDI is not available on this host. Check the kernel module and permissions.".to_string()),
        "wayland_portal" => Err("Wayland Portal is not available on this host session.".to_string()),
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
            Err("Neither EVDI nor Wayland Portal is available; legacy X11 cannot be selected.".to_string())
        }
        _ => Err("Unsupported capture backend. Select EVDI or Wayland Portal.".to_string()),
    }
}

#[cfg(test)]
mod capture_backend_policy_tests {
    use super::{resolve_supported_capture_backend, HostProbeBrief};

    fn probe(default: &str, available: &[&str]) -> HostProbeBrief {
        HostProbeBrief {
            reachable: true,
            os: "linux".into(),
            session: "wayland".into(),
            desktop: "kde".into(),
            capture_mode: default.into(),
            supported: true,
            available_backends: available.iter().map(|v| (*v).into()).collect(),
            evdi_available: available.contains(&"evdi"),
            portal_can_extend: None,
            touch: "ready",
        }
    }

    #[test]
    fn explicit_evdi_is_not_blocked_by_portal_default() {
        let host = probe("wayland_portal", &["wayland_portal", "evdi"]);
        assert_eq!(resolve_supported_capture_backend(Some("evdi"), &host).unwrap(), "evdi");
    }

    #[test]
    fn auto_never_resolves_to_legacy() {
        let host = probe("x11_gst", &["x11_gst", "evdi"]);
        assert_eq!(resolve_supported_capture_backend(Some("auto"), &host).unwrap(), "evdi");
        let only_legacy = probe("x11_gst", &["x11_gst"]);
        assert!(resolve_supported_capture_backend(None, &only_legacy).is_err());
        assert!(resolve_supported_capture_backend(Some("x11_gst"), &host).is_err());
    }

    #[test]
    fn explicit_unavailable_backend_is_rejected() {
        let host = probe("wayland_portal", &["wayland_portal"]);
        assert!(resolve_supported_capture_backend(Some("evdi"), &host).is_err());
        assert_eq!(resolve_supported_capture_backend(None, &host).unwrap(), "wayland_portal");
    }

    #[test]
    fn offline_host_does_not_connect() {
        let mut host = probe("wayland_portal", &["wayland_portal"]);
        host.reachable = false;
        assert!(resolve_supported_capture_backend(None, &host).is_err());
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

#[allow(dead_code)]
fn validate_legacy_x11_virtual_mode_support(
    serial: &str,
    stream_port: u16,
    effective_stream_port: u16,
    normalized_mode: &str,
) -> Result<(), String> {
    let host_probe = host_probe_brief_blocking();
    let is_wayland_portal = host_probe.capture_mode == "wayland_portal";
    if !is_virtual_mode(normalized_mode)
        || should_skip_virtual_doctor(normalized_mode, is_wayland_portal)
    {
        return Ok(());
    }

    let doctor = crate::virtual_monitor::virtual_doctor_blocking(Some(serial.to_string()), Some(effective_stream_port))?;
    if !doctor.ok {
        let msg = if !doctor.install_hint.trim().is_empty() {
            format!("Virtual monitor unavailable: {}", doctor.install_hint)
        } else {
            format!("Virtual monitor unavailable: {}", doctor.message)
        };
        return reject_device_connect(
            serial,
            stream_port,
            effective_stream_port,
            normalized_mode,
            msg,
        );
    }

    let resolver = doctor.resolver.as_str();
    let is_real_output = resolver == "linux_x11_real_output";
    let is_monitor_object = resolver == "linux_x11_monitor_object_experimental";
    if !is_real_output && !is_monitor_object {
        let msg = format!(
            "Virtual monitor backend is unsupported for connect. Active resolver={}. {}",
            doctor.resolver, doctor.install_hint
        );
        return reject_device_connect(
            serial,
            stream_port,
            effective_stream_port,
            normalized_mode,
            msg,
        );
    }
    if is_monitor_object && !wbeam_config_bool("WBEAM_X11_ALLOW_MONITOR_OBJECT", false) {
        let msg = "Virtual monitor fallback (xrandr --setmonitor) is experimental and disabled by default. Use a real RandR output backend (EVDI) or explicitly set WBEAM_X11_ALLOW_MONITOR_OBJECT=1.".to_string();
        return reject_device_connect(
            serial,
            stream_port,
            effective_stream_port,
            normalized_mode,
            msg,
        );
    }
    if is_monitor_object {
        connect_log(
            serial,
            effective_stream_port,
            "virtual monitor fallback active: xrandr --setmonitor (simulated monitor)",
        );
    }
    Ok(())
}

// The release path uses the selected capture backend, not the host's default
// session. Portal handles virtual sources and EVDI manages its own devices;
// the legacy X11 doctor must not gate these supported capture backends.
fn validate_virtual_mode_support(
    serial: &str,
    stream_port: u16,
    effective_stream_port: u16,
    normalized_mode: &str,
    capture_backend: &str,
) -> Result<(), String> {
    if matches!(capture_backend, "evdi" | "wayland_portal") {
        return Ok(());
    }
    reject_device_connect(
        serial,
        stream_port,
        effective_stream_port,
        normalized_mode,
        "Unsupported capture backend: use EVDI or Wayland Portal".to_string(),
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
) -> Result<String, String> {
    daemon_post_action(
        "start",
        serial,
        effective_stream_port,
        Some(normalized_mode),
        Some(start_patch),
        connect_capture_backend,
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
    connect_profile_name: Option<String>,
    connect_runtime_profile: Option<String>,
    connect_capture_backend: Option<String>,
    connect_manual_fps: Option<u32>,
    connect_manual_bitrate_kbps: Option<u32>,
    device_id: Option<String>,
    touch: Option<bool>,
    main_screen: Option<bool>,
) -> Result<String, String> {
    let guard = DeviceActionGuard::acquire(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        device_connect_blocking(
            serial, stream_port, display_mode, connect_encoder, connect_size,
            connect_profile_name, connect_runtime_profile, connect_capture_backend,
            connect_manual_fps, connect_manual_bitrate_kbps, device_id, touch, main_screen,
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
    connect_profile_name: Option<String>,
    connect_runtime_profile: Option<String>,
    connect_capture_backend: Option<String>,
    connect_manual_fps: Option<u32>,
    connect_manual_bitrate_kbps: Option<u32>,
    device_id: Option<String>,
    touch: Option<bool>,
    main_screen: Option<bool>,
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
    let supported_backend = resolve_supported_capture_backend(connect_capture_backend.as_deref(), &host_probe)?;
    let selected_profile = normalize_profile_selector(connect_profile_name);
    let mut start_patch = StartConfigPatch {
        profile: normalize_runtime_profile(connect_runtime_profile),
        encoder: normalize_encoder_name(connect_encoder),
        size: normalize_size_name(connect_size),
        fps: connect_manual_fps.map(|f| f.clamp(24, 120)),
        bitrate_kbps: connect_manual_bitrate_kbps.map(|b| b.clamp(1_000, 300_000)),
        intra_only: None,
    };
    if start_patch.profile.is_none() {
        if let Some(selector) = selected_profile.as_deref() {
            let profile_backend = supported_backend;
            let profile = find_trained_profile(selector, profile_backend)?
                .ok_or_else(|| format!("trained profile not found: {selector}"))?;
            start_patch.encoder = normalize_encoder_name(Some(profile.encoder.clone()));
            if start_patch.encoder.is_none() {
                return Err(format!(
                    "trained profile '{}' has unsupported encoder '{}'",
                    profile.name, profile.encoder
                ));
            }
            start_patch.fps = Some(profile.fps.max(1));
            start_patch.bitrate_kbps = Some(profile.bitrate_kbps.max(100));
            start_patch.intra_only = Some(profile.intra_only);
        }
    }
    let chosen_mode = display_mode.unwrap_or_else(|| "duplicate".to_string());
    let normalized_mode = chosen_mode.trim().to_lowercase();
    ensure_supported_display_mode(&serial, stream_port, effective_stream_port, &normalized_mode)?;
    ui_service_log(
        "device_connect",
        "begin",
        &format!(
            "serial={} requested_port={} effective_port={} requested_mode={} profile={} runtime_profile={} encoder={} size={}",
            serial,
            stream_port,
            effective_stream_port,
            normalized_mode,
            selected_profile.as_deref().unwrap_or("-"),
            start_patch.profile.as_deref().unwrap_or("-"),
            start_patch.encoder.as_deref().unwrap_or("-"),
            start_patch.size.as_deref().unwrap_or("-")
        ),
    );
    connect_log(&serial, effective_stream_port, "device_connect begin");
    validate_virtual_mode_support(&serial, stream_port, effective_stream_port, &normalized_mode, supported_backend)?;
    let extends = normalized_mode == "virtual_monitor";
    // Both only where the streamer can tell which display the device shows.
    let main_screen = main_screen == Some(true) && extends && supported_backend == "evdi";
    let wants_touch = touch == Some(true)
        && (supported_backend == "evdi" || !extends)
        && host_probe.touch == "ready"
        && match touch_blocked(&serial) {
            None => true,
            Some(reason) => {
                connect_log(&serial, effective_stream_port, &format!("touch stays off: {reason}"));
                false
            }
        };
    let touch_key = touch::prepare(effective_stream_port, device_id.as_deref().unwrap_or(&serial), wants_touch, main_screen)?;
    adb_prepare_connect(&serial, effective_stream_port, touch_key.as_deref())?;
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
    )?;
    if let Some(port) = moved_port(&resp, effective_stream_port) {
        // Another device's stream got the port first. Set the app up for the one in use.
        connect_log(&serial, port, &format!("the service uses port {port}; connecting the app again"));
        let touch_key = touch::prepare(port, device_id.as_deref().unwrap_or(&serial), wants_touch, main_screen)?;
        adb_prepare_connect(&serial, port, touch_key.as_deref())?;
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
    let mut res = daemon_post_action("stop", &serial, effective_stream_port, None, None, None);
    if res.is_err() {
        // Fallback: stream port may have drifted from stale UI mapping.
        let control_port = wbeam_control_port();
        let serial_param = encode_query_component(&serial);
        let url = format!("http://127.0.0.1:{control_port}/v1/stop?serial={serial_param}");
        let output = curl()
            .args(["-sS", "--max-time", "3", "-X", "POST", &url])
            .output()
            .map_err(|e| format!("curl failed: {e}"))?;
        if output.status.success() {
            res = Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
    }
    touch::forget_key(effective_stream_port);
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
    use super::{read_config, root_above, start_environment};
    use std::fs;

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

// NOSONAR S3776 - Session detection intentionally tries env, loginctl and fallback probes
fn detect_session_type_for_notice() -> Option<String> {
    if let Some(kind) = normalized_env_value("XDG_SESSION_TYPE") {
        return Some(kind);
    }
    if let Some(kind) = session_type_from_loginctl() {
        return Some(kind);
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Some("wayland".to_string());
    }
    if std::env::var_os("DISPLAY").is_some() {
        return Some("x11".to_string());
    }
    None
}

fn normalized_env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

fn session_type_from_loginctl() -> Option<String> {
    let session_id = std::env::var("XDG_SESSION_ID").ok()?;
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let output = Command::new("loginctl")
        .args(["show-session", trimmed, "-p", "Type", "--value"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout)
        .trim()
        .to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    Some(value)
}

fn should_show_x11_startup_notice() -> bool {
    if !wbeam_config_bool("WBEAM_X11_STARTUP_NOTICE", true) {
        return false;
    }
    detect_session_type_for_notice().as_deref() == Some("x11")
}

fn show_x11_startup_notice_window(app: &tauri::AppHandle) {
    const LABEL: &str = "x11-startup-notice";
    if app.get_webview_window(LABEL).is_some() {
        return;
    }
    let _ = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("x11-warning.html".into()))
        .title(format!("{} - X11 Legacy Notice", branding::APP_NAME))
        .inner_size(560.0, 260.0)
        .resizable(false)
        .always_on_top(true)
        .center()
        .build();
}

fn main() {
    // Before GTK starts, which reads them.
    for (name, value) in start_environment(|name| std::env::var(name).ok()) {
        std::env::set_var(name, value);
    }
    migrate_legacy_profiles_once();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        // Legacy X11 notice is intentionally not registered in release UI.
        // Its implementation remains in the repository for future cleanup.
        .invoke_handler(tauri::generate_handler![
            ping,
            host_name,
            list_devices_basic,
            service_status,
            host_probe_brief,
            list_trained_profiles,
            virtual_doctor,
            evdi_deps_check,
            virtual_install_deps_start,
            virtual_install_deps_status,
            device_connect,
            device_disconnect,
            device_install_app,
            device_stream_stats,
            touch::touch_allow,
            touch::screen_keyboard,
            touch::set_screen_keyboard,
            adb_pair_device,
            adb_connect_device,
            service_install,
            service_uninstall,
            service_start,
            service_stop
        ])
        .run(tauri::generate_context!())
        .expect("failed to run tauri app");
}
