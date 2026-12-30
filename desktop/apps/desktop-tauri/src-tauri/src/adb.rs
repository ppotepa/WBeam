use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::device_name::device_of;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceBasic {
    /// The connection. A device can come back under another one.
    serial: String,
    /// The device itself, or the connection when the device can't be told apart.
    device_id: String,
    model: String,
    platform: String,
    os_version: String,
    device_class: String,
    resolution: String,
    max_resolution: String,
    api_level: String,
    battery_percent: String,
    battery_level: Option<u8>,
    battery_charging: bool,
    apk_installed: bool,
    apk_version: String,
    apk_matches_host: bool,
    apk_matches_daemon: bool,
    stream_port: u16,
    stream_state: String,
    /// Set for a device on the cable without USB debugging: what the service
    /// says about it.
    usb_state: Option<String>,
}

/// A device without USB debugging is known to the service, not to adb. Its
/// serial is its id there.
pub(crate) fn is_cable(serial: &str) -> bool {
    serial.starts_with("usb:")
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct CableDevice {
    id: String,
    name: String,
    state: String,
    sdk: u32,
    width: u32,
    height: u32,
    density: u32,
}

impl Default for CableDevice {
    fn default() -> Self {
        let (id, name, state) = Default::default();
        Self { id, name, state, sdk: 0, width: 0, height: 0, density: 0 }
    }
}

fn parse_cable_devices(body: &[u8]) -> Vec<CableDevice> {
    #[derive(Deserialize)]
    struct Listed {
        devices: Vec<CableDevice>,
    }
    let devices = serde_json::from_slice::<Listed>(body).map(|list| list.devices).unwrap_or_default();
    devices.into_iter().filter(|device| is_cable(&device.id)).collect()
}

fn cable_devices() -> Vec<CableDevice> {
    let url = format!("http://127.0.0.1:{}/v1/usb-devices", crate::wbeam_control_port());
    let output = crate::curl().args(["-fsS", "--max-time", "1", &url]).output();
    output.map(|output| parse_cable_devices(&output.stdout)).unwrap_or_default()
}

/// Nothing to install or to read over this cable: the app says it all itself.
fn cable_card(device: CableDevice, stream_port: u16, stream_state: String) -> DeviceBasic {
    let resolution = if device.width > 0 {
        format!("{}x{}", device.width, device.height)
    } else {
        "unknown".to_string()
    };
    DeviceBasic {
        device_id: device.id.clone(),
        serial: device.id,
        model: device.name,
        platform: "Android".to_string(),
        os_version: String::new(),
        device_class: classify_device(&resolution, Some(device.density).filter(|density| *density > 0)),
        max_resolution: resolution.clone(),
        resolution,
        api_level: if device.sdk > 0 { device.sdk.to_string() } else { String::new() },
        battery_percent: String::new(),
        battery_level: None,
        battery_charging: false,
        apk_installed: true,
        apk_version: String::new(),
        apk_matches_host: true,
        apk_matches_daemon: true,
        stream_port,
        stream_state,
        usb_state: Some(device.state),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevicesBasicResponse {
    host_apk_version: String,
    daemon_apk_version: String,
    devices: Vec<DeviceBasic>,
    unready_devices: Vec<UnreadyDevice>,
    error: Option<String>,
}

/// Seen by adb but not usable yet, usually because the person still has to
/// tap Allow on the device.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct UnreadyDevice {
    serial: String,
    state: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedDeviceSnapshot {
    pub(crate) ts_epoch_ms: u128,
    pub(crate) model: String,
    pub(crate) platform: String,
    pub(crate) os_version: String,
    pub(crate) device_class: String,
    pub(crate) resolution: String,
    pub(crate) max_resolution: String,
    pub(crate) api_level: String,
    pub(crate) battery_percent: String,
    pub(crate) battery_level: Option<u8>,
    pub(crate) battery_charging: bool,
    pub(crate) apk_installed: bool,
    pub(crate) apk_version: String,
    hardware_id: Option<String>,
}

/// Static device properties: hardware identity that does not change while
/// the device is connected.  Cached for 5 minutes to avoid re-spawning
/// multiple `adb getprop` calls every poll tick.
#[derive(Clone, Debug)]
struct StaticDeviceInfo {
    ts_epoch_ms: u128,
    hardware_id: Option<String>,
    model: String,
    platform: String,
    os_version: String,
    device_class: String,
    resolution: String,
    max_resolution: String,
    api_level: String,
}

static ADB_CMD_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
static DEVICE_SNAPSHOT_CACHE: OnceLock<Mutex<HashMap<String, CachedDeviceSnapshot>>> =
    OnceLock::new();
static DEVICE_STATIC_CACHE: OnceLock<Mutex<HashMap<String, StaticDeviceInfo>>> = OnceLock::new();

/// Short-lived cache for the full device list response.
/// Avoids calling `adb devices` + per-device probes on every frontend poll tick.
const DEVICES_BASIC_CACHE_TTL_MS: u128 = 2_000;
static DEVICES_BASIC_CACHE: Mutex<DevicesCache> = Mutex::new(DevicesCache {
    generation: 0,
    entry: None,
});

/// The connections shown after the last scan, see `one_connection_per_device`.
static LISTED_CONNECTIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct DevicesCache {
    /// Grows with every change made by the panel. A scan that began before
    /// the change must not be kept, it still describes the old state.
    generation: u64,
    entry: Option<(u128, DevicesBasicResponse)>,
}

impl DevicesCache {
    fn invalidate(&mut self) {
        self.generation += 1;
        self.entry = None;
    }

    fn get(&self, now: u128) -> Option<&DevicesBasicResponse> {
        let (stored_at, response) = self.entry.as_ref()?;
        (now.saturating_sub(*stored_at) < DEVICES_BASIC_CACHE_TTL_MS).then_some(response)
    }

    fn store(&mut self, scanned_generation: u64, now: u128, response: DevicesBasicResponse) {
        if scanned_generation == self.generation {
            self.entry = Some((now, response));
        }
    }
}

fn devices_cache() -> MutexGuard<'static, DevicesCache> {
    DEVICES_BASIC_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Invalidate the devices cache so the next call re-probes ADB.
pub(crate) fn invalidate_devices_cache() {
    devices_cache().invalidate();
}

/// Forget what is known about the app on one device, after installing it.
pub(crate) fn forget_device_snapshot(serial: &str) {
    if let Ok(mut cache) = device_snapshot_cache().lock() {
        cache.remove(serial);
    }
}

pub(crate) fn device_snapshot_cache() -> &'static Mutex<HashMap<String, CachedDeviceSnapshot>> {
    DEVICE_SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn device_static_cache() -> &'static Mutex<HashMap<String, StaticDeviceInfo>> {
    DEVICE_STATIC_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn now_epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Asks one device during one scan. After a call that times out it is not
/// asked again, because every further call would take as long.
struct DeviceReader<'a> {
    serial: &'a str,
    hung: bool,
    /// Every question was answered, so what was read may be kept.
    complete: bool,
}

impl<'a> DeviceReader<'a> {
    fn new(serial: &'a str) -> Self {
        Self { serial, hung: false, complete: true }
    }

    fn shell(&mut self, args: &[&str]) -> Option<String> {
        if self.hung {
            return None;
        }
        match adb_shell(self.serial, args) {
            Ok(out) => Some(out),
            Err(err) => {
                self.hung = err.contains(" timeout after ");
                self.complete &= device_answered(&err);
                None
            }
        }
    }

    fn prop(&mut self, key: &str) -> Option<String> {
        self.shell(&["getprop", key]).filter(|v| !v.is_empty())
    }
}

/// Whether a failed `adb shell` is the command's own answer, like `pm path` for
/// an app that is not installed, and not adb failing to reach the device.
fn device_answered(err: &str) -> bool {
    err.starts_with("adb exited with")
        || !["adb ", "adb:", "error:", "*"].iter().any(|start| err.starts_with(start))
}

/// Fetch (or return cached) static device properties.
///
/// Static properties (model, resolution, API level…) never change while a
/// device remains connected, so a 5-minute TTL is safe and dramatically
/// reduces the number of `adb getprop` subprocess calls per poll cycle.
fn collect_static_info(reader: &mut DeviceReader, now_ms: u128) -> StaticDeviceInfo {
    let serial = reader.serial;
    const STATIC_TTL_MS: u128 = 300_000; // 5 minutes
    if let Ok(cache) = device_static_cache().lock() {
        if let Some(hit) = cache.get(serial) {
            if now_ms.saturating_sub(hit.ts_epoch_ms) <= STATIC_TTL_MS {
                return hit.clone();
            }
        }
    }
    let model = reader.prop("ro.product.model");
    let manufacturer = reader.prop("ro.product.manufacturer").unwrap_or_default();
    let os_version = reader.prop("ro.build.version.release");
    let platform = detect_platform(&manufacturer);
    let resolution = adb_resolution(reader);
    let density = adb_density(reader);
    let device_class = classify_device(&resolution, density);
    let max_resolution = adb_max_resolution(reader, &resolution);
    let api_level = reader.prop("ro.build.version.sdk");
    let info = StaticDeviceInfo {
        ts_epoch_ms: now_ms,
        hardware_id: hardware_id(
            &reader.prop("ro.serialno").unwrap_or_default(),
            &reader.shell(&["settings", "get", "secure", "android_id"]).unwrap_or_default(),
        ),
        model: crate::or_unknown(model),
        platform,
        os_version: crate::or_unknown(os_version),
        device_class,
        resolution: crate::or_unknown(Some(resolution)),
        max_resolution,
        api_level: crate::or_unknown(api_level),
    };
    if reader.complete {
        if let Ok(mut cache) = device_static_cache().lock() {
            cache.insert(serial.to_string(), info.clone());
        }
    }
    info
}

/// Names the device itself, not the connection to it. Some cheap devices all
/// carry the same serial number, so the Android ID has to be there as well.
fn hardware_id(serial_number: &str, android_id: &str) -> Option<String> {
    let (serial_number, android_id) = (serial_number.trim(), android_id.trim());
    let is_android_id = (8..=16).contains(&android_id.len())
        && android_id.chars().all(|c| c.is_ascii_hexdigit());
    (!serial_number.is_empty() && is_android_id).then(|| format!("{serial_number}/{android_id}"))
}

/// One device can be connected several times: by cable and over Wi-Fi, or
/// twice over Wi-Fi. Keeps one connection per device, in the given order. The
/// one with a running stream wins, then the cable, then the name adb announces
/// over mDNS, because an address changes its port on every reconnect. Between
/// equal ones the choice of the last scan stays, so an error stays on its card.
fn one_connection_per_device(
    serials: Vec<String>,
    id_of: impl Fn(&str) -> Option<String>,
    is_streaming: impl Fn(&str) -> bool,
    listed_before: &[String],
) -> Vec<String> {
    let mut groups: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for serial in serials {
        let id = id_of(&serial);
        match groups.iter_mut().find(|(known, _)| id.is_some() && *known == id) {
            Some((_, connections)) => connections.push(serial),
            None => groups.push((id, vec![serial])),
        }
    }
    let kind = |serial: &str| match serial {
        s if s.contains("._adb-tls-connect.") => 1,
        s if s.contains(':') => 2,
        _ => 0,
    };
    groups
        .into_iter()
        .filter_map(|(_, mut connections)| {
            if connections.len() > 1 {
                connections.sort_by_cached_key(|s| {
                    (!is_streaming(s), kind(s), !listed_before.contains(s), s.len(), s.clone())
                });
            }
            connections.into_iter().next()
        })
        .collect()
}

/// A stream of this state is on its way or running.
fn has_picture(stream_state: &str) -> bool {
    !matches!(stream_state, "IDLE" | "ERROR" | "unknown")
}

/// A device on the cable without USB debugging can be on Wi-Fi with adb at the
/// same time: its USB serial number is the one that adb reads from it. One card
/// stays: the one with the picture, else the cable's, unless nothing can be
/// started over that cable.
fn one_card_per_device(mut devices: Vec<DeviceBasic>) -> Vec<DeviceBasic> {
    let mut hidden = Vec::new();
    for cable in &devices {
        let Some(number) = cable.serial.strip_prefix("usb:") else { continue };
        let by_adb = devices.iter().find(|device| {
            !is_cable(&device.serial) && device.device_id.split_once('/').is_some_and(|(found, _)| found == number)
        });
        let Some(by_adb) = by_adb else { continue };
        let usable = matches!(cable.usb_state.as_deref(), Some("ready" | "available" | "asking"));
        let cable_stays = has_picture(&cable.stream_state) || (usable && !has_picture(&by_adb.stream_state));
        hidden.push(if cable_stays { by_adb.serial.clone() } else { cable.serial.clone() });
    }
    devices.retain(|device| !hidden.contains(&device.serial));
    devices
}

pub(crate) fn collect_device_snapshot(serial: &str) -> CachedDeviceSnapshot {
    // Dynamic tier: battery + APK info, refreshed every 10 seconds.
    const DYNAMIC_TTL_MS: u128 = 10_000;
    let now_ms = now_epoch_ms();
    if let Ok(cache) = device_snapshot_cache().lock() {
        if let Some(hit) = cache.get(serial) {
            if now_ms.saturating_sub(hit.ts_epoch_ms) <= DYNAMIC_TTL_MS {
                return hit.clone();
            }
        }
    }

    // Static fields come from the long-TTL tier; dynamic fields are re-probed.
    let mut reader = DeviceReader::new(serial);
    let static_info = collect_static_info(&mut reader, now_ms);
    let (battery_percent, battery_level, battery_charging) = adb_battery_info(&mut reader);
    let apk_path = reader.shell(&["pm", "path", "com.wbeam"]);
    let apk_installed = apk_path.is_some_and(|out| out.contains("package:"));
    let apk_version = if apk_installed {
        apk_version(&mut reader)
    } else {
        String::new()
    };

    let snap = CachedDeviceSnapshot {
        ts_epoch_ms: now_ms,
        model: static_info.model,
        platform: static_info.platform,
        os_version: static_info.os_version,
        device_class: static_info.device_class,
        resolution: static_info.resolution,
        max_resolution: static_info.max_resolution,
        api_level: static_info.api_level,
        battery_percent,
        battery_level,
        battery_charging,
        apk_installed,
        apk_version,
        hardware_id: static_info.hardware_id,
    };

    if reader.complete {
        if let Ok(mut cache) = device_snapshot_cache().lock() {
            cache.insert(serial.to_string(), snap.clone());
        }
    }
    snap
}

/// Reads all devices side by side, so that a slow one does not add to the wait
/// for the others. The result is in the order of `serials`.
fn read_devices(serials: &[String]) -> Vec<CachedDeviceSnapshot> {
    thread::scope(|scope| {
        let readers: Vec<_> = serials
            .iter()
            .map(|serial| scope.spawn(move || collect_device_snapshot(serial)))
            .collect();
        readers
            .into_iter()
            .map(|reader| reader.join().expect("reading a device panicked"))
            .collect()
    })
}

fn adb_devices() -> Result<(Vec<String>, Vec<UnreadyDevice>), String> {
    let mut ready = Vec::new();
    let mut unready = Vec::new();
    for (serial, state) in parse_adb_devices(&adb_cmd(&["devices"])?) {
        if state == "device" {
            ready.push(serial);
        } else {
            unready.push(UnreadyDevice { serial, state });
        }
    }
    Ok((ready, unready))
}

// Rows are "<serial>\t<state>". The serial itself can contain spaces: adb
// names a second Wi-Fi connection "adb-XXXX (2)._adb-tls-connect._tcp".
fn parse_adb_devices(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("List of devices") && !line.starts_with('*'))
        .filter_map(|line| line.split_once('\t'))
        .map(|(serial, state)| (serial.trim().to_string(), state.trim().to_string()))
        .filter(|(serial, state)| !serial.is_empty() && !state.is_empty())
        .collect()
}

fn adb_resolution(reader: &mut DeviceReader) -> String {
    let wm = reader.shell(&["wm", "size"]).unwrap_or_default();
    for line in wm.lines() {
        let clean = line.trim();
        if let Some(val) = clean.strip_prefix("Physical size:") {
            return val.trim().to_string();
        }
        if let Some(val) = clean.strip_prefix("Override size:") {
            return val.trim().to_string();
        }
    }
    "unknown".to_string()
}

fn adb_density(reader: &mut DeviceReader) -> Option<u32> {
    let wm = reader.shell(&["wm", "density"]).unwrap_or_default();
    for line in wm.lines() {
        let clean = line.trim();
        if let Some(val) = clean.strip_prefix("Physical density:") {
            return val.trim().parse::<u32>().ok();
        }
        if let Some(val) = clean.strip_prefix("Override density:") {
            return val.trim().parse::<u32>().ok();
        }
    }
    None
}

pub(crate) fn parse_resolution_dims(value: &str) -> Option<(u32, u32)> {
    let trimmed = value.trim().to_lowercase().replace(' ', "");
    let parts: Vec<&str> = trimmed.split('x').collect();
    if parts.len() != 2 {
        return None;
    }
    let w = parts[0].parse::<u32>().ok()?;
    let h = parts[1].parse::<u32>().ok()?;
    Some((w, h))
}

pub(crate) fn classify_device(resolution: &str, density: Option<u32>) -> String {
    let Some((w, h)) = parse_resolution_dims(resolution) else {
        return "Unknown".to_string();
    };
    let Some(dpi) = density else {
        return "Unknown".to_string();
    };
    if dpi == 0 {
        return "Unknown".to_string();
    }
    let smallest_px = std::cmp::min(w, h) as f32;
    let sw_dp = smallest_px * 160.0 / dpi as f32;
    if sw_dp >= 600.0 {
        "Tablet".to_string()
    } else {
        "Phone".to_string()
    }
}

fn adb_max_resolution(reader: &mut DeviceReader, fallback: &str) -> String {
    let dumpsys = reader.shell(&["dumpsys", "display"]).unwrap_or_default();
    let mut best: Option<(u32, u32)> = None;

    for line in dumpsys.lines() {
        let mut rest = line;
        while let Some(w_idx) = rest.find("width=") {
            let w_part = &rest[w_idx + 6..];
            let w_str: String = w_part.chars().take_while(|c| c.is_ascii_digit()).collect();
            let Some(h_idx_abs) = w_part.find("height=") else {
                break;
            };
            let h_part = &w_part[h_idx_abs + 7..];
            let h_str: String = h_part.chars().take_while(|c| c.is_ascii_digit()).collect();

            if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                let area = w.saturating_mul(h);
                match best {
                    Some((bw, bh)) if bw.saturating_mul(bh) >= area => {}
                    _ => best = Some((w, h)),
                }
            }

            rest = h_part;
        }
    }

    if let Some((w, h)) = best {
        return format!("{}x{}", w, h);
    }
    if fallback.trim().is_empty() {
        "unknown".to_string()
    } else {
        fallback.to_string()
    }
}

fn adb_battery_info(reader: &mut DeviceReader) -> (String, Option<u8>, bool) {
    let dumpsys = reader.shell(&["dumpsys", "battery"]).unwrap_or_default();
    let mut level: Option<u8> = None;
    let mut status: Option<u8> = None;

    for line in dumpsys.lines() {
        let clean = line.trim();
        if let Some(val) = clean.strip_prefix("level:") {
            level = val.trim().parse::<u8>().ok();
        }
        if let Some(val) = clean.strip_prefix("status:") {
            status = val.trim().parse::<u8>().ok();
        }
    }

    let percent = level
        .map(|v| format!("{}%", v))
        .unwrap_or_else(|| "unknown".to_string());
    let charging = matches!(status, Some(2));

    (percent, level, charging)
}

pub(crate) fn adb_apk_version(serial: &str) -> String {
    apk_version(&mut DeviceReader::new(serial))
}

fn apk_version(reader: &mut DeviceReader) -> String {
    let dumpsys = reader.shell(&["dumpsys", "package", "com.wbeam"]).unwrap_or_default();
    for line in dumpsys.lines() {
        let clean = line.trim();
        if let Some(val) = clean.strip_prefix("versionName=") {
            return val.trim().to_string();
        }
    }
    String::new()
}

pub(crate) fn adb_shell(serial: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = vec!["-s", serial, "shell"];
    cmd.extend_from_slice(args);
    adb_cmd(&cmd)
}

/// One adb call at a time per device, so that a slow one delays only its own.
fn adb_lock(args: &[&str]) -> Arc<Mutex<()>> {
    let serial = match args {
        ["-s", serial, ..] => serial,
        _ => "",
    };
    let mut locks = ADB_CMD_LOCKS
        .get_or_init(Default::default)
        .lock()
        .expect("adb locks poisoned");
    locks.entry(serial.to_string()).or_default().clone()
}

// Separate lock so that only one thread at a time runs the adb-server restart
// sequence, without holding ADB_CMD_LOCK during the 120ms sleep.
static ADB_RESTART_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub(crate) fn adb_cmd(args: &[&str]) -> Result<String, String> {
    // First attempt: hold the device's lock only for this one adb invocation.
    let lock = adb_lock(args);
    let needs_restart = {
        let _guard = lock.lock().expect("adb lock poisoned");
        let output = run_adb(args)?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout)
                .replace('\r', "")
                .trim()
                .to_string());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if should_retry_adb_error(&stderr) {
            true
        } else if stderr.is_empty() {
            return Err(format!("adb exited with {}", output.status));
        } else {
            return Err(stderr);
        }
    }; // the lock is released here

    if needs_restart {
        // Serialise the adb-server restart (rare path) without holding the
        // device's lock during the sleep.
        let _restart_guard = ADB_RESTART_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .expect("adb restart lock poisoned");
        let _ = run_adb(&["start-server"]);
        std::thread::sleep(Duration::from_millis(120));

        // Retry under the device's lock.
        let _guard = lock.lock().expect("adb lock poisoned");
        let retry = run_adb(args)?;
        if retry.status.success() {
            return Ok(String::from_utf8_lossy(&retry.stdout)
                .replace('\r', "")
                .trim()
                .to_string());
        }
        let stderr = String::from_utf8_lossy(&retry.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(format!("adb exited with {}", retry.status));
        }
        return Err(stderr);
    }

    unreachable!()
}

pub(crate) fn run_adb(args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("adb");
    cmd.args(args);
    crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(8), "adb")
}

pub(crate) fn should_retry_adb_error(stderr: &str) -> bool {
    let low = stderr.to_ascii_lowercase();
    low.contains("protocol fault")
        || low.contains("connection reset by peer")
        || low.contains("cannot connect to daemon")
        || low.contains("daemon still not running")
}

pub(crate) fn detect_platform(manufacturer: &str) -> String {
    let m = manufacturer.to_lowercase();
    if m.contains("apple") {
        "iOS".to_string()
    } else {
        "Android".to_string()
    }
}

pub(crate) fn resolve_stream_port_for_serial(serial: &str, requested_stream_port: u16) -> u16 {
    let response = list_devices_basic_blocking();
    response
        .devices
        .into_iter()
        .find(|device| device.serial == serial)
        .map(|device| device.stream_port)
        .filter(|port| *port > 0)
        .unwrap_or_else(|| if requested_stream_port > 0 { requested_stream_port } else { 5000 })
}

pub(crate) fn default_stream_port_for_index(
    base_stream_port: u16,
    control_port: u16,
    idx: usize,
) -> u16 {
    let offset = u16::try_from(idx).unwrap_or(u16::MAX);
    let mut port = base_stream_port.saturating_add(2).saturating_add(offset);
    if port == 0 {
        port = 1;
    }
    if port == control_port {
        port = port.wrapping_add(1);
        if port == 0 {
            port = 1;
        }
    }
    port
}

pub(crate) fn pick_unique_stream_port(start: u16, control_port: u16, used: &HashSet<u16>) -> u16 {
    let mut port = if start == 0 { 1 } else { start };
    for _ in 0..=u16::MAX {
        if port != control_port && !used.contains(&port) {
            return port;
        }
        port = port.wrapping_add(1);
        if port == 0 {
            port = 1;
        }
    }
    if control_port == 1 { 2 } else { 1 }
}

pub(crate) fn load_device_port_map() -> HashMap<String, u16> {
    let path = crate::mutable_file(".wbeam_device_ports", "device-ports");
    let mut map = HashMap::new();
    let Ok(content) = fs::read_to_string(path) else {
        return map;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((serial, port)) = parse_port_row(trimmed) {
            map.insert(serial, port);
        }
    }
    map
}

// "<serial> <port>", split at the last space because serials can contain some.
fn parse_port_row(row: &str) -> Option<(String, u16)> {
    let (serial, port) = row.rsplit_once(char::is_whitespace)?;
    let serial = serial.trim();
    if serial.is_empty() {
        return None;
    }
    Some((serial.to_string(), port.parse().ok()?))
}

pub(crate) fn save_device_port_map(map: &HashMap<String, u16>) -> Result<(), String> {
    let path = crate::mutable_file(".wbeam_device_ports", "device-ports");
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut rows = map
        .iter()
        .map(|(serial, port)| format!("{serial} {port}"))
        .collect::<Vec<_>>();
    rows.sort();
    let mut body = String::new();
    for row in rows {
        body.push_str(&row);
        body.push('\n');
    }
    fs::write(&path, body).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// `VERSION.txt` of a package, `WBEAM_VERSION=...`.
fn packaged_version(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("WBEAM_VERSION="))
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
}

pub(crate) fn host_expected_apk_version() -> String {
    let manifest = std::fs::read_to_string(crate::repo_root().join("VERSION.txt")).unwrap_or_default();
    if let Some(version) = packaged_version(&manifest) {
        return version;
    }
    let file_path = crate::mutable_file(".wbeam_build_version", "build-version");
    if let Ok(content) = std::fs::read_to_string(file_path) {
        let v = content.trim().to_string();
        if !v.is_empty() {
            return v;
        }
    }

    if let Some(explicit) = crate::wbeam_config_value("WBEAM_HOST_APK_VERSION") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Some(from_health) = host_build_revision_from_health() {
        if !from_health.trim().is_empty() && from_health.trim() != "-" {
            return from_health.trim().to_string();
        }
    }

    if let Some(from_repo) = repo_build_revision() {
        return from_repo;
    }

    String::new()
}

fn repo_build_revision() -> Option<String> {
    let base = crate::default_config_value("WBEAM_VERSION_BASE")?;
    let repo_root = crate::repo_root();
    let output = Command::new("git")
        .arg("-C")
        .arg(&repo_root)
        .args(["rev-parse", "--short=5", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let rev = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if rev.is_empty() {
        None
    } else {
        Some(format!("{base}.{rev}"))
    }
}

pub(crate) fn host_build_revision_from_health() -> Option<String> {
    let control_port = crate::wbeam_control_port();
    let url = format!("http://127.0.0.1:{control_port}/health");
    let output = crate::curl()
        .args(["-fsS", "--max-time", "1", &url])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(&body).ok()?;
    json.get("build_revision")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// What the service says when it is asked about one device.
struct StatusAnswer {
    /// Empty for the service's own session, which has no device.
    target_serial: String,
    state: String,
    stream_port: Option<u16>,
}

/// Without a serial the service answers for the port alone.
fn daemon_status(serial: Option<&str>, stream_port: Option<u16>) -> Option<StatusAnswer> {
    let control_port = crate::wbeam_control_port();
    let serial = serial.map(|s| format!("serial={}", crate::encode_query_component(s)));
    let port = stream_port.map(|port| format!("stream_port={port}"));
    let query = [serial, port].into_iter().flatten().collect::<Vec<_>>().join("&");
    let url = format!("http://127.0.0.1:{control_port}/v1/status?{query}");
    let output = crate::curl()
        .args(["-fsS", "--max-time", "1", &url])
        .output();
    let Ok(output) = output else { return None; };
    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(&body).ok()?;
    let text = |key: &str| json.get(key).and_then(|v| v.as_str());
    Some(StatusAnswer {
        target_serial: text("target_serial").unwrap_or("").trim().to_string(),
        state: text("state").unwrap_or("unknown").to_string(),
        stream_port: json
            .get("stream_port")
            .and_then(|v| v.as_u64())
            .and_then(|v| u16::try_from(v).ok()),
    })
}

pub(crate) fn daemon_stream_state_and_port(
    serial: &str,
    stream_port: Option<u16>,
) -> Option<(String, u16)> {
    // Ignore default/non-matching daemon sessions when querying per-device state.
    // Only the session's own name, so that the scan shows that connection.
    let answer =
        daemon_status(Some(serial), stream_port).filter(|answer| answer.target_serial == serial)?;
    Some((answer.state, answer.stream_port.or(stream_port).unwrap_or(0)))
}

fn wait_for_device_ready(serial: &str, stream_port: u16) -> Result<(), String> {
    for attempt in 1..=20 {
        let state_txt = adb_cmd(&["-s", serial, "get-state"]).map_err(|e| {
            crate::connect_log(serial, stream_port, &format!("adb get-state failed: {e}"));
            "@device-not-ready".to_string()
        })?;
        crate::connect_log(
            serial,
            stream_port,
            &format!("adb get-state attempt={} state='{}'", attempt, state_txt),
        );
        if state_txt.trim() == "device" {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
    crate::connect_log(serial, stream_port, "ADB device is not ready after 3s");
    Err("@device-not-ready".to_string())
}

fn log_reverse_result(serial: &str, stream_port: u16, success_msg: String, failure_msg: String, result: Result<String, String>) {
    match result {
        Ok(out) => crate::connect_log(serial, stream_port, &format!("{success_msg} out='{out}'")),
        Err(err) => crate::connect_log(serial, stream_port, &format!("{failure_msg}: {err}")),
    }
}

/// Open the app and tell it which session is its own. One package serves every
/// device and connection, so the identity can't be baked in at build time.
pub(crate) fn launch_app(
    serial: &str,
    stream_port: u16,
    key: Option<&str>,
    wake: bool,
) -> Result<String, String> {
    // The service tells the app over the cable.
    if is_cable(serial) {
        return Ok(String::new());
    }
    let command = launch_command(serial, stream_port, wake);
    match key {
        None => adb_cmd(&["-s", serial, "shell", &command]),
        Some(key) => adb_shell_with_secret(serial, &format!("{command} --es wbeam_key {key}"), key),
    }
}

/// Every user of this computer can read the arguments of a process, so the
/// command goes through its input. The secret is removed from what it prints.
fn adb_shell_with_secret(serial: &str, command: &str, secret: &str) -> Result<String, String> {
    let lock = adb_lock(&["-s", serial]);
    let _guard = lock.lock().expect("adb lock poisoned");
    let (mut ours, theirs) = UnixStream::pair().map_err(|e| format!("adb input failed: {e}"))?;
    ours.write_all(format!("{command}\nexit\n").as_bytes())
        .map_err(|e| format!("adb input failed: {e}"))?;
    drop(ours);
    let mut cmd = Command::new("adb");
    cmd.args(["-s", serial, "shell"]).stdin(Stdio::from(OwnedFd::from(theirs)));
    let output = crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(8), "adb")?;
    let clean = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace('\r', "").replace(secret, "***").trim().to_string();
    if output.status.success() {
        return Ok(clean(&output.stdout));
    }
    let stderr = clean(&output.stderr);
    Err(if stderr.is_empty() { format!("adb exited with {}", output.status) } else { stderr })
}

/// Wakes the screen (KEYCODE_WAKEUP), which the app does not keep on while it
/// shows nothing, and takes the lock screen away. One with a PIN stays and asks
/// for it. In the background, because `input` is slow on Android 4.x, and
/// deaf to the hangup that the end of the shell may send.
const WAKE_SCREEN: &str = "(trap '' HUP; input keyevent 224; wm dismiss-keyguard) </dev/null >/dev/null 2>&1 &";

// adb passes the text to a shell on the device, so the serial must be quoted.
fn launch_command(serial: &str, stream_port: u16, wake: bool) -> String {
    let quoted = serial.replace('\'', r"'\''");
    let wake = if wake { format!("{WAKE_SCREEN} ") } else { String::new() };
    format!(
        "{wake}am start -n com.wbeam/.MainActivity --es wbeam_serial '{quoted}' --ei wbeam_stream_port {stream_port}"
    )
}

/// Lets the app on the device reach this computer's ports through adb. Says
/// whether both of the ports that it needs are there.
fn set_up_tunnel(serial: &str, stream_port: u16) -> bool {
    const LEGACY_DEVICE_STREAM_PORT: u16 = 5002;
    let control_port = crate::wbeam_control_port();
    let rev_stream_primary = adb_cmd(&[
        "-s",
        serial,
        "reverse",
        "tcp:5000",
        &format!("tcp:{stream_port}"),
    ]);
    if let Ok(out) = &rev_stream_primary {
        crate::connect_log(
            serial,
            stream_port,
            &format!("adb reverse stream primary ok 5000->{stream_port} out='{out}'"),
        );
    }
    let rev_control_primary = adb_cmd(&[
        "-s",
        serial,
        "reverse",
        "tcp:5001",
        &format!("tcp:{control_port}"),
    ]);
    if let Ok(out) = &rev_control_primary {
        crate::connect_log(
            serial,
            stream_port,
            &format!("adb reverse control primary ok 5001->{control_port} out='{out}'"),
        );
    }
    if stream_port != 5000 {
        log_reverse_result(
            serial,
            stream_port,
            format!("adb reverse stream compat ok {stream_port}->{stream_port}"),
            format!("adb reverse stream compat failed {stream_port}->{stream_port}"),
            adb_cmd(&[
            "-s",
            serial,
            "reverse",
            &format!("tcp:{stream_port}"),
            &format!("tcp:{stream_port}"),
        ]),
        );
    }
    if stream_port != LEGACY_DEVICE_STREAM_PORT {
        log_reverse_result(
            serial,
            stream_port,
            format!("adb reverse stream legacy compat ok {LEGACY_DEVICE_STREAM_PORT}->{stream_port}"),
            format!("adb reverse stream legacy compat failed {LEGACY_DEVICE_STREAM_PORT}->{stream_port}"),
            adb_cmd(&[
            "-s",
            serial,
            "reverse",
            &format!("tcp:{LEGACY_DEVICE_STREAM_PORT}"),
            &format!("tcp:{stream_port}"),
        ]),
        );
    }
    if control_port != 5001 {
        log_reverse_result(
            serial,
            stream_port,
            format!("adb reverse control compat ok {control_port}->{control_port}"),
            format!("adb reverse control compat failed {control_port}->{control_port}"),
            adb_cmd(&[
            "-s",
            serial,
            "reverse",
            &format!("tcp:{control_port}"),
            &format!("tcp:{control_port}"),
        ]),
        );
    }

    rev_stream_primary.is_ok() && rev_control_primary.is_ok()
}

/// So that the app, opened by itself on the device, finds this computer.
#[tauri::command]
pub(crate) async fn device_prepare_ports(serial: String, stream_port: u16) -> Result<(), String> {
    if is_cable(&serial) {
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let port = port_for_start(&serial, resolve_stream_port_for_serial(&serial, stream_port));
        if set_up_tunnel(&serial, port) { Ok(()) } else { Err("@no-tunnel".to_string()) }
    })
    .await
    .map_err(|e| format!("port setup worker failed: {e}"))?
}

pub(crate) fn adb_prepare_connect(serial: &str, stream_port: u16, key: &str) -> Result<(), String> {
    // Over this cable the service does it all when the stream starts.
    if is_cable(serial) {
        return Ok(());
    }
    let control_port = crate::wbeam_control_port();
    crate::connect_log(
        serial,
        stream_port,
        &format!("prepare_connect begin control_port={control_port}"),
    );

    adb_cmd(&["start-server"]).map_err(|e| {
        crate::connect_log(serial, stream_port, &format!("adb start-server failed: {e}"));
        format!("@adb|{e}")
    })?;
    crate::connect_log(serial, stream_port, "adb start-server ok");

    // `wait-for-device` can block for a long time and makes UI look frozen.
    // Use short polling with a hard timeout instead.
    wait_for_device_ready(serial, stream_port)?;

    if !set_up_tunnel(serial, stream_port) {
        let api_level = adb_api_level(serial).unwrap_or(0);
        if api_level > 0 && api_level <= 18 {
            crate::connect_log(
                serial,
                stream_port,
                &format!(
                    "adb reverse failed but continuing for legacy api_level={} (tether/LAN path)",
                    api_level
                ),
            );
        } else {
            crate::connect_log(serial, stream_port, "ADB reverse failed");
            return Err("@no-tunnel".to_string());
        }
    }

    let launch = launch_app(serial, stream_port, Some(key), true).map_err(|e| {
        crate::connect_log(serial, stream_port, &format!("adb launch failed: {e}"));
        format!("@launch-failed|{e}")
    })?;
    crate::connect_log(serial, stream_port, &format!("adb am start out='{launch}'"));
    if launch.trim().is_empty() {
        crate::connect_log(serial, stream_port, "am start printed nothing");
        return Err("@launch-failed|".to_string());
    }

    crate::connect_log(serial, stream_port, "prepare_connect ok");
    Ok(())
}

pub(crate) fn adb_api_level(serial: &str) -> Option<u32> {
    adb_cmd(&["-s", serial, "shell", "getprop", "ro.build.version.sdk"])
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
}

/// Why touch and the clipboard must stay off on this connection: the key would
/// be readable.
pub(crate) fn touch_blocked(serial: &str) -> Option<&'static str> {
    // The key goes to the app through the cable and nowhere else.
    if is_cable(serial) {
        return None;
    }
    if adb_api_level(serial).unwrap_or(0) < 24 {
        return Some("other apps can read the start command before Android 7");
    }
    // Empty unless the device also listens the old way, without encryption.
    let ports = adb_cmd(&["-s", serial, "shell", "getprop service.adb.tcp.port; getprop persist.adb.tcp.port"]);
    is_unencrypted(serial, ports.as_deref().ok()).then_some("this wireless connection is not encrypted")
}

/// Paired wireless debugging is encrypted, the older `adb tcpip` is not. The port
/// in the address may be a forwarded one, so it does not tell which of them this is.
fn is_unencrypted(serial: &str, legacy_ports: Option<&str>) -> bool {
    if serial.contains("._adb._tcp") {
        return true;
    }
    serial.contains(':')
        && legacy_ports.is_none_or(|ports| ports.split_whitespace().any(|port| !matches!(port, "0" | "-1")))
}

fn remove_stale_port_map_entries(
    port_map: &mut HashMap<String, u16>,
    connected: &HashSet<String>,
) -> bool {
    let stale = port_map
        .keys()
        .filter(|serial| !connected.contains(*serial))
        .cloned()
        .collect::<Vec<_>>();
    if stale.is_empty() {
        return false;
    }
    for serial in stale {
        port_map.remove(&serial);
    }
    true
}

/// Whether `holder`, the answer about `port` alone, is the running stream of
/// another device there.
fn streams_to_another(serial: &str, port: u16, holder: Option<StatusAnswer>) -> bool {
    holder.is_some_and(|holder| {
        !holder.target_serial.is_empty()
            && device_of(&holder.target_serial) != device_of(serial)
            && holder.stream_port == Some(port)
            && !matches!(holder.state.as_str(), "IDLE" | "ERROR")
    })
}

/// The port that the service uses for this device, and the state of its stream.
/// A session of the device decides. Without one it is `preferred`, or a later
/// port when the running stream of another device has that one.
fn port_in_service(
    serial: &str,
    preferred: u16,
    control_port: u16,
    used_ports: &HashSet<u16>,
    ask: impl Fn(Option<&str>, u16) -> Option<StatusAnswer>,
) -> (u16, String) {
    let mut taken = used_ports.clone();
    let mut port = preferred;
    // There are never that many streams; do not ask without end.
    for _ in 0..16 {
        let Some(answer) = ask(Some(serial), port) else { break };
        if device_of(&answer.target_serial) == device_of(serial) {
            let own = answer.stream_port.filter(|p| *p > 0).unwrap_or(port);
            // Without a session the service repeats the serial and port it was
            // asked about.
            let session = answer.target_serial != serial || own != port;
            if session || !streams_to_another(serial, port, ask(None, port)) {
                return (own, answer.state);
            }
        }
        taken.insert(port);
        port = pick_unique_stream_port(port, control_port, &taken);
    }
    (port, "unknown".to_string())
}

/// Asked again right before a start, because the device list may be old.
pub(crate) fn port_for_start(serial: &str, listed_port: u16) -> u16 {
    let control_port = crate::wbeam_control_port();
    port_in_service(serial, listed_port, control_port, &HashSet::new(), |by, port| {
        daemon_status(by, Some(port))
    })
    .0
}

fn resolve_device_stream(
    serial: &str,
    idx: usize,
    svc_active: bool,
    base_stream_port: u16,
    control_port: u16,
    port_map: &mut HashMap<String, u16>,
    used_ports: &mut HashSet<u16>,
    ask: impl Fn(Option<&str>, u16) -> Option<StatusAnswer>,
) -> (u16, String, bool) {
    let fallback_port = default_stream_port_for_index(base_stream_port, control_port, idx);
    let preferred_port = port_map
        .get(serial)
        .copied()
        .filter(|p| *p > 0)
        .unwrap_or(fallback_port);
    let stream_port = pick_unique_stream_port(preferred_port, control_port, used_ports);

    if !svc_active {
        used_ports.insert(stream_port);
        return (stream_port, "unknown".to_string(), false);
    }

    let (stream_port, state) =
        port_in_service(serial, stream_port, control_port, used_ports, ask);
    used_ports.insert(stream_port);
    let mut port_map_changed = false;
    if port_map.get(serial).copied() != Some(stream_port) {
        port_map.insert(serial.to_string(), stream_port);
        port_map_changed = true;
    }
    (stream_port, state, port_map_changed)
}

#[tauri::command]
pub(crate) async fn list_devices_basic() -> DevicesBasicResponse {
    match tauri::async_runtime::spawn_blocking(list_devices_basic_blocking).await {
        Ok(response) => response,
        Err(err) => DevicesBasicResponse {
            host_apk_version: String::new(),
            daemon_apk_version: String::new(),
            devices: Vec::new(),
            unready_devices: Vec::new(),
            error: Some(format!("@adb|{err}")),
        },
    }
}

pub(crate) fn list_devices_basic_blocking() -> DevicesBasicResponse {
    let (cached, generation) = {
        let cache = devices_cache();
        (cache.get(now_epoch_ms()).cloned(), cache.generation)
    };
    if let Some(cached) = cached {
        crate::ui_service_log("list_devices_basic", "cache-hit", "");
        return cached;
    }

    crate::ui_service_log("list_devices_basic", "begin", "");
    let host_apk_version = host_expected_apk_version();
    let daemon_apk_version = host_build_revision_from_health().unwrap_or_default();
    let svc = crate::service::service_status_blocking();
    if !svc.available || !svc.installed || !svc.active {
        crate::ui_service_log(
            "list_devices_basic",
            "warn",
            "service inactive; continuing with adb-only listing",
        );
    }

    let base_stream_port = crate::wbeam_stream_port();
    let control_port = crate::wbeam_control_port();
    let mut port_map = load_device_port_map();
    let mut port_map_changed = false;
    let mut used_ports = HashSet::new();

    let (serials, unready_devices) = match adb_devices() {
        Ok(v) => v,
        Err(err) => {
            crate::ui_service_log("list_devices_basic", "error", &err);
            return DevicesBasicResponse {
                host_apk_version,
                daemon_apk_version,
                devices: Vec::new(),
                unready_devices: Vec::new(),
                error: Some(format!("@adb|{err}")),
            };
        }
    };
    let cable = if svc.active { cable_devices() } else { Vec::new() };
    let connected: HashSet<String> =
        serials.iter().cloned().chain(cable.iter().map(|device| device.id.clone())).collect();
    if remove_stale_port_map_entries(&mut port_map, &connected) {
        port_map_changed = true;
    }

    let snapshots: HashMap<String, CachedDeviceSnapshot> =
        serials.iter().cloned().zip(read_devices(&serials)).collect();
    let mut listed = LISTED_CONNECTIONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let serials = one_connection_per_device(
        serials,
        |serial| snapshots.get(serial).and_then(|snap| snap.hardware_id.clone()),
        |serial| {
            svc.active && daemon_stream_state_and_port(serial, None).is_some_and(|(state, _)| has_picture(&state))
        },
        &listed,
    );
    listed.clone_from(&serials);
    drop(listed);
    let mut devices = Vec::new();
    for (idx, serial) in serials.into_iter().enumerate() {
        let snap = snapshots[&serial].clone();
        let apk_matches_host = !host_apk_version.is_empty() && snap.apk_version == host_apk_version;
        let apk_matches_daemon =
            !daemon_apk_version.is_empty() && snap.apk_version == daemon_apk_version;
        let (stream_port, stream_state, did_change) = resolve_device_stream(
            &serial,
            idx,
            svc.active,
            base_stream_port,
            control_port,
            &mut port_map,
            &mut used_ports,
            |by, port| daemon_status(by, Some(port)),
        );
        port_map_changed |= did_change;

        devices.push(DeviceBasic {
            device_id: snap.hardware_id.unwrap_or_else(|| serial.clone()),
            serial,
            model: snap.model,
            platform: snap.platform,
            os_version: snap.os_version,
            device_class: snap.device_class,
            resolution: snap.resolution,
            max_resolution: snap.max_resolution,
            api_level: snap.api_level,
            battery_percent: snap.battery_percent,
            battery_level: snap.battery_level,
            battery_charging: snap.battery_charging,
            apk_installed: snap.apk_installed,
            apk_version: snap.apk_version,
            apk_matches_host,
            apk_matches_daemon,
            stream_port,
            stream_state,
            usb_state: None,
        });
    }
    for device in cable {
        let (stream_port, stream_state, did_change) = resolve_device_stream(
            &device.id,
            devices.len(),
            svc.active,
            base_stream_port,
            control_port,
            &mut port_map,
            &mut used_ports,
            |by, port| daemon_status(by, Some(port)),
        );
        port_map_changed |= did_change;
        devices.push(cable_card(device, stream_port, stream_state));
    }
    let devices = one_card_per_device(devices);

    let response = DevicesBasicResponse {
        host_apk_version,
        daemon_apk_version,
        devices,
        unready_devices,
        error: None,
    };
    if port_map_changed {
        let _ = save_device_port_map(&port_map);
    }
    crate::ui_service_log(
        "list_devices_basic",
        "ok",
        &format!("devices={}", response.devices.len()),
    );
    devices_cache().store(generation, now_epoch_ms(), response.clone());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIFI_SERIAL: &str = "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp";

    #[test]
    fn a_scan_from_before_an_action_is_not_kept() {
        let response = || DevicesBasicResponse {
            host_apk_version: String::new(),
            daemon_apk_version: String::new(),
            devices: Vec::new(),
            unready_devices: Vec::new(),
            error: None,
        };
        let mut cache = DevicesCache { generation: 0, entry: None };
        let scan = cache.generation;
        cache.store(scan, 1_000, response());
        assert!(cache.get(1_500).is_some());
        assert!(cache.get(1_000 + DEVICES_BASIC_CACHE_TTL_MS).is_none());

        let scan = cache.generation;
        cache.invalidate();
        cache.store(scan, 1_600, response());
        assert!(cache.get(1_700).is_none());
        cache.store(cache.generation, 1_800, response());
        assert!(cache.get(1_900).is_some());
    }

    #[test]
    fn a_device_on_the_cable_and_over_wifi_has_one_card() {
        let card = |serial: &str, id: &str, usb: Option<&str>, stream: &str| {
            let cable = CableDevice { id: serial.into(), ..CableDevice::default() };
            let mut card = cable_card(cable, 5002, stream.to_string());
            card.device_id = id.to_string();
            card.usb_state = usb.map(str::to_string);
            card
        };
        let wifi = |stream| card("192.0.2.20:41234", "TESTPAD1/00112233aabbccdd", None, stream);
        let cable = |state, stream| card("usb:TESTPAD1", "usb:TESTPAD1", Some(state), stream);
        let left = |cards| one_card_per_device(cards).into_iter().map(|card| card.serial).collect::<Vec<_>>();

        assert_eq!(left(vec![wifi("IDLE"), cable("available", "IDLE")]), ["usb:TESTPAD1"]);
        assert_eq!(left(vec![wifi("STREAMING"), cable("ready", "IDLE")]), ["192.0.2.20:41234"]);
        assert_eq!(left(vec![wifi("IDLE"), cable("ready", "STREAMING")]), ["usb:TESTPAD1"]);
        // Nothing can be started over this cable, so the other way stays.
        assert_eq!(left(vec![wifi("IDLE"), cable("no-permission", "IDLE")]), ["192.0.2.20:41234"]);
        // Another device, and one that adb could not name.
        let other = card("usb:TESTPAD2", "usb:TESTPAD2", Some("ready"), "IDLE");
        let unnamed = card("192.0.2.21:41234", "192.0.2.21:41234", None, "IDLE");
        assert_eq!(left(vec![wifi("IDLE"), other, unnamed]).len(), 3);
    }

    #[test]
    fn a_device_connected_twice_is_listed_once() {
        const WIFI_FIRST: &str = "adb-TESTPAD1-aB3dE9._adb-tls-connect._tcp";
        let list_after = |serials: &[&str], streaming: &str, before: &[String]| {
            one_connection_per_device(
                serials.iter().map(|s| s.to_string()).collect(),
                |serial| match serial {
                    "OTHER" => hardware_id("OTHER", "00112233aabbccdd"),
                    "CLONE-A" | "CLONE-B" => hardware_id("0123456789ABCDEF", "null"),
                    _ => hardware_id("TESTPAD1", "a1b2c3d4e5f60718"),
                },
                |serial| serial == streaming,
                before,
            )
        };
        let list = |serials: &[&str], streaming: &str| list_after(serials, streaming, &[]);
        assert_eq!(list(&[WIFI_SERIAL, "OTHER", WIFI_FIRST], ""), [WIFI_FIRST, "OTHER"]);
        assert_eq!(list(&[WIFI_FIRST, "192.168.1.20:41234", "TESTPAD1"], ""), ["TESTPAD1"]);
        assert_eq!(list(&["192.168.1.20:41234", WIFI_FIRST], ""), [WIFI_FIRST]);
        // Plugging in the cable must not hide the Stop button of the running stream.
        assert_eq!(list(&["TESTPAD1", WIFI_SERIAL], WIFI_SERIAL), [WIFI_SERIAL]);
        // After Stop the card keeps its connection, but a new cable is still preferred.
        let before = [WIFI_SERIAL.to_string()];
        assert_eq!(list_after(&[WIFI_FIRST, WIFI_SERIAL], "", &before), [WIFI_SERIAL]);
        assert_eq!(list_after(&[WIFI_SERIAL, "TESTPAD1"], "", &before), ["TESTPAD1"]);
        // Without a trustworthy identity nothing is merged.
        assert_eq!(list(&["CLONE-A", "CLONE-B"], ""), ["CLONE-A", "CLONE-B"]);
    }

    #[test]
    fn device_rows_split_at_the_tab() {
        let rows = parse_adb_devices(&format!(
            "* daemon started successfully\nList of devices attached\n{WIFI_SERIAL}\tdevice\nR58M\tunauthorized\nX1\tno permissions (user in plugdev group); see [http://developer.android.com]\n\n"
        ));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], (WIFI_SERIAL.to_string(), "device".to_string()));
        assert_eq!(rows[1], ("R58M".to_string(), "unauthorized".to_string()));
        assert!(rows[2].1.starts_with("no permissions"));
    }

    #[test]
    fn port_rows_keep_serials_with_spaces() {
        assert_eq!(parse_port_row(&format!("{WIFI_SERIAL} 5002")), Some((WIFI_SERIAL.to_string(), 5002)));
        assert_eq!(parse_port_row("R58M 5003"), Some(("R58M".to_string(), 5003)));
        assert_eq!(parse_port_row("5003"), None);
        assert_eq!(parse_port_row("R58M port"), None);
    }

    /// Answers like the service does while the stream of "other" runs on 5002
    /// and "mine" has the session in `own`.
    fn service(own: Option<u16>) -> impl Fn(Option<&str>, u16) -> Option<StatusAnswer> {
        move |by, asked| {
            let answer = |serial: &str, state: &str, port: u16| StatusAnswer {
                target_serial: serial.to_string(),
                state: state.to_string(),
                stream_port: Some(port),
            };
            Some(match (by, own) {
                (Some(_), Some(port)) => answer("mine", "STREAMING", port),
                // A device without a session is told so, with the port it named.
                (Some(serial), None) => answer(serial, "IDLE", asked),
                // By port alone, the only session answers whatever the port.
                (None, _) => answer("other", "STREAMING", 5002),
            })
        }
    }

    fn port_of_mine(own: Option<u16>, used: &[u16]) -> (u16, String) {
        let mut used = used.iter().copied().collect();
        let (port, state, _) = resolve_device_stream(
            "mine", 0, true, 5000, 5001, &mut HashMap::new(), &mut used, service(own),
        );
        (port, state)
    }

    #[test]
    fn a_port_with_the_running_stream_of_another_device_is_not_taken() {
        assert_eq!(port_of_mine(None, &[]), (5003, "IDLE".to_string()));
        assert_eq!(port_of_mine(None, &[5003]), (5004, "IDLE".to_string()));
    }

    #[test]
    fn the_port_of_the_session_is_the_one_that_counts() {
        assert_eq!(port_of_mine(Some(5007), &[]), (5007, "STREAMING".to_string()));
        // Also when an earlier device of the list was given that port by default.
        assert_eq!(port_of_mine(Some(5007), &[5007]), (5007, "STREAMING".to_string()));
    }

    #[test]
    fn a_session_under_another_name_of_the_device_is_its_own() {
        let renamed = "adb-TESTPAD1-aB3dE9._adb-tls-connect._tcp";
        let answer = |target: &str, port: u16| StatusAnswer {
            target_serial: target.to_string(),
            state: "STREAMING".to_string(),
            stream_port: Some(port),
        };
        let ask = |_: Option<&str>, _| Some(answer(renamed, 5007));
        let found = port_in_service(WIFI_SERIAL, 5002, 5001, &HashSet::new(), ask);
        assert_eq!(found, (5007, "STREAMING".to_string()));

        // A name that only looks alike is another device.
        let other = "adb-TESTPAD11-aB3dE9._adb-tls-connect._tcp";
        let ask = |_: Option<&str>, _| Some(answer(other, 5002));
        let found = port_in_service(WIFI_SERIAL, 5002, 5001, &HashSet::new(), ask);
        assert_eq!(found.1, "unknown");
    }

    #[test]
    fn touch_needs_an_encrypted_or_wired_connection() {
        assert!(!is_unencrypted("TESTPAD1", None));
        assert!(!is_unencrypted(WIFI_SERIAL, None));
        assert!(!is_unencrypted("192.168.1.20:41235", Some("")));
        assert!(!is_unencrypted("192.168.1.20:41235", Some("-1\n0")));
        assert!(is_unencrypted("192.168.1.20:5555", Some("5555\n")));
        assert!(is_unencrypted("192.168.1.20:6000", Some("5555\n")));
        assert!(is_unencrypted("192.168.1.20:41235", None));
        assert!(is_unencrypted("adb-TESTPAD1._adb._tcp", Some("")));
    }

    #[test]
    fn launch_command_quotes_the_serial_for_the_device_shell() {
        let wake = "(trap '' HUP; input keyevent 224; wm dismiss-keyguard) </dev/null >/dev/null 2>&1 &";
        assert_eq!(
            launch_command(WIFI_SERIAL, 5002, true),
            format!("{wake} am start -n com.wbeam/.MainActivity --es wbeam_serial '{WIFI_SERIAL}' --ei wbeam_stream_port 5002")
        );
        assert!(launch_command("a';reboot", 1, true).contains(r"'a'\'';reboot'"));
        // A stop leaves a dark or locked device as it is.
        assert!(launch_command("TESTPAD1", 5002, false).starts_with("am start "));
    }

    #[test]
    fn waking_the_screen_never_holds_up_the_start_of_the_app() {
        let woken = std::env::temp_dir().join(format!("wbeam-woken-{}", std::process::id()));
        // Stand-ins for the device's commands, with a slow and noisy `input`.
        let device = format!(
            "input() {{ sleep 2; echo \"$*\"; echo oops >&2; echo \"$*\" >'{0}'; }}\n\
             wm() {{ echo \"$*\"; echo \"$*\" >>'{0}'; }}\n\
             am() {{ echo \"Starting: $*\"; }}\n",
            woken.display()
        );
        let script = format!("{device}{}", launch_command("TESTPAD1", 5002, true));
        // As an argument, and through the input as with a touch key.
        for through_input in [false, true] {
            let _ = fs::remove_file(&woken);
            let started = std::time::Instant::now();
            let mut shell = Command::new("sh");
            shell.stdout(Stdio::piped()).stderr(Stdio::piped());
            if through_input {
                shell.stdin(Stdio::piped());
            } else {
                shell.args(["-c", &script]).stdin(Stdio::null());
            }
            let mut child = shell.spawn().unwrap();
            if let Some(mut input) = child.stdin.take() {
                input.write_all(format!("{script}\nexit\n").as_bytes()).unwrap();
            }
            let output = child.wait_with_output().unwrap();
            assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
            let printed = String::from_utf8_lossy(&output.stdout);
            assert!(printed.starts_with("Starting: start -n com.wbeam/"), "{printed}");
            assert_eq!(printed.lines().count(), 1, "{printed}");
            assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");

            // The lock screen only goes away once the screen is on.
            while fs::read_to_string(&woken).unwrap_or_default() != "keyevent 224\ndismiss-keyguard\n" {
                assert!(started.elapsed() < Duration::from_secs(10), "the screen was not woken and unlocked");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        fs::remove_file(&woken).unwrap();
    }
}

#[cfg(test)]
mod device_reading_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::Instant;

    /// An adb on the PATH that answers by the end of the serial and records
    /// every call. No real adb is ever reached.
    fn stub_adb() -> &'static PathBuf {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("wbeam-adb-stub-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let script = r#"#!/bin/sh
dir=$(dirname "$0")
[ "$1" = "-s" ] || exit 0
serial="$2"; shift 2
echo "$serial $*" >> "$dir/calls"
case "$serial" in
  *-mute) exec sleep 30;;
  *-slow) sleep 0.2;;
  *-flaky) [ -e "$dir/flaky" ] && { echo 'error: device offline' >&2; exit 1; };;
esac
case "$*" in
  "shell getprop ro.product.model") echo "Model $serial";;
  "shell pm path com.wbeam") exit 1;;
esac
"#;
            fs::write(dir.join("adb"), script).unwrap();
            fs::set_permissions(dir.join("adb"), fs::Permissions::from_mode(0o755)).unwrap();
            let path = std::env::var("PATH").unwrap_or_default();
            std::env::set_var("PATH", format!("{}:{path}", dir.display()));
            dir
        })
    }

    fn calls(serial: &str) -> usize {
        fs::read_to_string(stub_adb().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|call| call.split(' ').next() == Some(serial))
            .count()
    }

    fn time_to_read(serials: &[&str]) -> (Duration, Vec<String>) {
        stub_adb();
        let serials: Vec<String> = serials.iter().map(|s| s.to_string()).collect();
        let started = Instant::now();
        let models = read_devices(&serials).into_iter().map(|d| d.model).collect();
        (started.elapsed(), models)
    }

    #[test]
    fn devices_are_read_side_by_side_and_kept_in_order() {
        let (alone, _) = time_to_read(&["TESTPAD1-slow"]);
        let (three, models) = time_to_read(&["TESTPAD4-slow", "TESTPAD2-slow", "TESTPAD3-slow"]);
        assert_eq!(models, ["Model TESTPAD4-slow", "Model TESTPAD2-slow", "Model TESTPAD3-slow"]);
        assert!(three < alone * 2, "one took {alone:?}, three took {three:?}");
    }

    #[test]
    fn a_failed_answer_is_not_kept() {
        let flag = stub_adb().join("flaky");
        fs::write(&flag, "").unwrap();
        assert_eq!(collect_device_snapshot("TESTPAD1-flaky").model, "unknown");
        fs::remove_file(&flag).unwrap();
        assert_eq!(collect_device_snapshot("TESTPAD1-flaky").model, "Model TESTPAD1-flaky");
    }

    #[test]
    fn a_missing_app_is_an_answer_like_any_other() {
        stub_adb();
        assert!(!collect_device_snapshot("TESTPAD1-noapp").apk_installed);
        let asked = calls("TESTPAD1-noapp");
        collect_device_snapshot("TESTPAD1-noapp");
        assert_eq!(calls("TESTPAD1-noapp"), asked);
    }

    #[test]
    fn a_device_that_does_not_answer_is_asked_only_once() {
        stub_adb();
        assert_eq!(collect_device_snapshot("TESTPAD1-mute").model, "unknown");
        assert_eq!(calls("TESTPAD1-mute"), 1);
    }
}

#[cfg(test)]
mod cable_tests {
    use super::{cable_card, parse_cable_devices};

    #[test]
    fn a_device_without_debugging_is_listed_as_the_service_knows_it() {
        let body = br#"{"devices":[{"id":"usb:TESTPAD1","name":"Test Pad","state":"ready","sdk":34,
            "width":1600,"height":2560,"density":240},{"id":"usb:1-2","name":"Phone","state":"available"}]}"#;
        let cards: Vec<_> = parse_cable_devices(body).into_iter().map(|d| cable_card(d, 5002, "IDLE".into())).collect();
        assert_eq!(cards[0].resolution, "1600x2560");
        assert_eq!(cards[0].usb_state.as_deref(), Some("ready"));
        // Nothing is installed or updated over this cable.
        assert!(cards[0].apk_installed && cards[0].apk_matches_daemon);
        assert_eq!((cards[1].resolution.as_str(), cards[1].usb_state.as_deref()), ("unknown", Some("available")));
        assert!(parse_cable_devices(b"not json").is_empty());
    }
}
