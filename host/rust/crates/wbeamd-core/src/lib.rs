use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use nix::libc;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch, Mutex};
use tokio::time::sleep;
use tracing::{debug, info, warn};
use wbeamd_api::{
    valid_values, validate_config_with_presets, ActiveConfig, BaseResponse, ClientMetricsRequest,
    ClientMetricsResponse, ConfigPatch, EffectiveRuntimeConfig, ErrorResponse, HealthResponse,
    HostProbeResponse, KpiSnapshot, MetricsResponse, MetricsSnapshot, PresetsResponse,
    StatusResponse, TuningStatusPatch, ValidationError, VirtualDisplayDoctorResponse,
    VirtualDisplayProbeResponse,
};

pub mod domain;
pub mod infra;
#[cfg(windows)]
use infra::windows_profile::WindowsProfile;

use domain::policy::{
    adaptation_cooldown_secs, adaptation_reason, config_for_level, high_pressure_streak_required,
    is_high_pressure, is_low_pressure, low_pressure_streak_required, MAX_ADAPTATION_LEVEL,
};
use domain::state::{
    STATE_ERROR, STATE_IDLE, STATE_RECONNECTING, STATE_STARTING, STATE_STOPPING, STATE_STREAMING,
};
use infra::process as proc;
use infra::{adb, config_store, display_backends, host_probe, telemetry};

const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(45);
/// Client metrics may not restart a run younger than this.
const METRICS_RESTART_MIN_RUN: Duration = Duration::from_secs(3);
/// Consecutive automatic restarts after a crash before the session gives up.
const MAX_AUTO_RESTARTS: u32 = 5;
const MAX_RESTART_BACKOFF: Duration = Duration::from_secs(16);
/// A stream that lasted this long was healthy; a later crash counts afresh.
const STABLE_STREAM: Duration = Duration::from_secs(30);
/// How long an exited streamer's output is read before the exit is reported.
/// Starts the line in which the streamer says why it exits.
const STREAMER_ERROR_PREFIX: &str = "Error: ";
const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const NO_PRESENT_RESTART_STREAK_REQUIRED: u8 = 4;
const NO_PRESENT_RESTART_COOLDOWN: Duration = Duration::from_secs(15);
const NO_PRESENT_MIN_RECV_FPS: f64 = 10.0;
const NO_PRESENT_MAX_PRESENT_FPS: f64 = 1.0;
const REVERSE_REFRESH_BACKSTOP: Duration = Duration::from_secs(120);
/// A stream without a client is closed once its device has been gone this long.
const DEVICE_GONE_AFTER: Duration = Duration::from_secs(15);
/// How often adb is asked about the device of a stream without a client.
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(3);
const EFFECTIVE_RUNTIME_PREFIX: &str = "[wbeam-effective]";
#[cfg(not(windows))]
const INSTALLED_STREAMER_BIN: &str = "/usr/local/bin/wbeamd-streamer";
const EVDI_FEATURE_MISSING_MARKER: &str =
    "capture_backend=evdi requires wbeamd-streamer to be built with --features evdi";

// The release package mounts its root under /usr/share/wbeam (read-only for
// the user service). Effective runtime snapshots must live beside the daemon
// tracing logs in user state, not under the package tree. The resolver is pure
// so source and installed behavior can be unit-tested without environment I/O.
#[cfg(any(not(windows), test))]
fn resolve_effective_runtime_log_dir(
    root: &Path,
    packaged: bool,
    xdg_state_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if !packaged {
        return Some(root.join("logs").join("effective-runtime"));
    }
    if let Some(xdg) = xdg_state_home.filter(|path| path.is_absolute()) {
        return Some(xdg.join("wbeam/logs/effective-runtime"));
    }
    home.filter(|path| path.is_absolute())
        .map(|path| path.join(".local/state/wbeam/logs/effective-runtime"))
}

fn now_unix_ms() -> u128 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(dur) => dur.as_millis(),
        Err(_) => 0,
    }
}

fn parse_bool_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "1"
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
        || trimmed.eq_ignore_ascii_case("on")
}

struct EffectiveRuntimeParser<'a> {
    body: &'a str,
}

impl<'a> EffectiveRuntimeParser<'a> {
    fn from_line(line: &'a str) -> Option<Self> {
        Some(Self {
            body: line.trim().strip_prefix(EFFECTIVE_RUNTIME_PREFIX)?.trim(),
        })
    }

    fn value(&self, key: &str) -> Option<&'a str> {
        self.body.split_whitespace().find_map(|token| {
            let (raw_key, raw_value) = token.split_once('=')?;
            (raw_key.trim() == key).then_some(raw_value.trim())
        })
    }

    fn parse_u32(&self, key: &str, default: u32) -> u32 {
        self.value(key)
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(default)
    }

    fn parse_i32(&self, key: &str, default: i32) -> i32 {
        self.value(key)
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(default)
    }

    fn parse_bool(&self, key: &str) -> bool {
        self.value(key).map(parse_bool_token).unwrap_or(false)
    }

    fn parse_string(&self, key: &str, default: &str) -> String {
        self.value(key)
            .map(str::to_owned)
            .unwrap_or_else(|| default.to_string())
    }

    fn parse_size(&self) -> String {
        let width = self.parse_u32("size", 0);
        let height = self.parse_u32("height", 0);
        if width > 0 && height > 0 {
            return format!("{width}x{height}");
        }
        if let Some(raw) = self.value("size") {
            if raw.contains('x') {
                return raw.to_string();
            }
        }
        "0x0".to_string()
    }
}

fn parse_effective_runtime_line(line: &str, reason: &str) -> Option<EffectiveRuntimeConfig> {
    let parser = EffectiveRuntimeParser::from_line(line)?;

    Some(EffectiveRuntimeConfig {
        requested_encoder: parser.parse_string("requested_encoder", "unknown"),
        resolved_backend: parser.parse_string("resolved_backend", "unknown"),
        raw_format: parser.parse_string("raw_format", "unknown"),
        size: parser.parse_size(),
        fps: parser.parse_u32("fps", 0),
        bitrate_kbps: parser.parse_u32("bitrate_kbps", 0),
        cursor_mode: parser.parse_string("cursor_mode", "unknown"),
        gop: parser.parse_u32("gop", 0),
        intra_only: parser.parse_bool("intra_only"),
        stream_mode: parser.parse_string("stream_mode", "unknown"),
        queue_max_buffers: parser.parse_u32("queue_max_buffers", 0),
        queue_max_time_ms: parser.parse_u32("queue_max_time_ms", 0),
        appsink_max_buffers: parser.parse_u32("appsink_max_buffers", 0),
        appsink_drop: parser.parse_bool("appsink_drop"),
        appsink_sync: parser.parse_bool("appsink_sync"),
        capture_backend: parser.parse_string("capture_backend", "unknown"),
        parse_mode: parser.parse_string("parse_mode", "unknown"),
        timeout_pull_ms: parser.parse_u32("timeout_pull_ms", 0),
        timeout_write_ms: parser.parse_u32("timeout_write_ms", 0),
        timeout_disconnect: parser.parse_bool("timeout_disconnect"),
        videorate_drop_only: parser.parse_bool("videorate_drop_only"),
        pipewire_keepalive_ms: parser.parse_i32("pipewire_keepalive_ms", 0),
        snapshot_unix_ms: 0,
        snapshot_reason: reason.to_string(),
    })
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack.windows(needle.len()).any(|window| window == needle)
}

#[cfg(windows)]
pub fn windows_user_data_dir() -> PathBuf {
    let base = windows_shared_data_dir();
    match WindowsProfile::current() {
        WindowsProfile::Standard => base,
        WindowsProfile::Preview => base.join("Preview"),
    }
}

#[cfg(windows)]
fn windows_shared_data_dir() -> PathBuf {
    let absolute_env_path = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute_env_path("LOCALAPPDATA")
        .or_else(|| absolute_env_path("USERPROFILE").map(|home| home.join("AppData/Local")))
        .unwrap_or_else(std::env::temp_dir)
        .join("WayBeam")
}

fn user_wbeam_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    return Some(windows_user_data_dir().join("wbeam.conf"));

    #[cfg(not(windows))]
    {
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })?;
        Some(base.join("wbeam/wbeam.conf"))
    }
}

fn user_wbeam_dir() -> Option<PathBuf> {
    user_wbeam_config_path().and_then(|p| p.parent().map(PathBuf::from))
}

fn ensure_user_wbeam_config(root: &Path) -> Option<PathBuf> {
    let user_cfg = user_wbeam_config_path()?;
    if user_cfg.exists() {
        return Some(user_cfg);
    }
    if let Some(parent) = user_cfg.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let template = root.join("config/wbeam.conf");
    if template.exists() {
        let _ = std::fs::copy(&template, &user_cfg);
    } else {
        let _ = std::fs::write(&user_cfg, "");
    }
    Some(user_cfg)
}

fn normalize_session_label(label: &str) -> String {
    label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
}

// NOSONAR S3776 - Config parsing needs explicit validation branches
fn load_wbeam_config(root: &Path) -> HashMap<String, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(user_cfg) = ensure_user_wbeam_config(root) {
        files.push(user_cfg);
    } else {
        files.push(root.join("config/wbeam.conf"));
    }

    let mut map = HashMap::new();
    for file in files {
        let Ok(raw) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in raw.lines() {
            let Some((key, value)) = parse_wbeam_config_line(line) else {
                continue;
            };
            if map.contains_key(key) {
                continue;
            }
            map.insert(key.to_string(), value);
        }
    }
    map
}

fn parse_wbeam_config_line(line: &str) -> Option<(&str, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    let key = k.trim();
    if !key.starts_with("WBEAM_") {
        return None;
    }
    Some((key, strip_matching_quotes(v.trim())))
}

fn strip_matching_quotes(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        return value[1..value.len() - 1].to_string();
    }
    value.to_string()
}

fn wbeam_setting(settings: &HashMap<String, String>, key: &str) -> Option<String> {
    if let Ok(value) = std::env::var(key) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    settings
        .get(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn wbeam_setting_bool(settings: &HashMap<String, String>, key: &str, default: bool) -> bool {
    wbeam_setting(settings, key)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn wbeam_setting_u64(settings: &HashMap<String, String>, key: &str, default: u64) -> u64 {
    wbeam_setting(settings, key)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(default)
}

// NOSONAR S3776 - Xauthority discovery must probe multiple fallbacks
fn resolve_xauthority_for_capture() -> Option<PathBuf> {
    let uid = std::env::var("UID")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("EUID").ok())
        .unwrap_or_else(|| "1000".to_string());
    if let Ok(path) = std::env::var("XAUTHORITY") {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }

    if let Some(last) = newest_xauth_in_dir(Path::new("/tmp")) {
        return Some(last);
    }

    let run_dir = PathBuf::from(format!("/run/user/{uid}"));
    if let Some(last) = newest_xauth_in_dir(&run_dir) {
        return Some(last);
    }

    if let Ok(home) = std::env::var("HOME") {
        let p = Path::new(&home).join(".Xauthority");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn newest_xauth_in_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("xauth_"))
                    .unwrap_or(false)
        })
        .collect();
    candidates.sort_by_key(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });
    candidates.pop()
}

/// `$XDG_RUNTIME_DIR`, which only this user can read.
fn user_runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
}

/// Create the token file so that only this user can read what the streamer
/// writes into it: whoever has the token can record the screen unasked. An
/// empty file counts as no token; `forget` drops a stored one.
fn prepare_restore_token_file(path: &Path, forget: bool) -> std::io::Result<()> {
    if forget {
        match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    drop(file);
    Ok(())
}

fn runtime_config_path_for_session(root: &Path, session_label: Option<&str>) -> PathBuf {
    let config_dir = user_wbeam_dir().unwrap_or_else(|| root.join("host/rust/config"));
    if let Some(label) = session_label {
        let normalized = normalize_session_label(label);
        if !normalized.is_empty() {
            if let Some(serial) = normalized.strip_prefix("serial-") {
                return config_dir.join("devices").join(format!("{serial}.json"));
            }
            return config_dir.join(format!("runtime_state.{normalized}.json"));
        }
    }
    config_dir.join("runtime_state.json")
}

fn default_config_from_presets(presets: &BTreeMap<String, ActiveConfig>) -> ActiveConfig {
    for key in ["default", "baseline"] {
        if let Some(cfg) = presets.get(key) {
            return cfg.clone();
        }
    }
    if let Some((_name, cfg)) = presets.iter().next() {
        return cfg.clone();
    }
    ActiveConfig::balanced_default()
}

/// Largest even landscape size with the dimensions of `size`. The client
/// plays in landscape, EVDI only offers landscape modes, and the encoders need
/// even dimensions.
fn landscape_size(size: &str) -> Option<String> {
    let lower = size.trim().to_ascii_lowercase();
    let (a, b) = lower.split_once('x')?;
    let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
    let (width, height) = (a.max(b) & !1, a.min(b) & !1);
    (height > 0).then(|| format!("{width}x{height}"))
}

/// Size the streamer runs at. A virtual monitor matches the device unless the
/// caller of /start named a size.
fn select_launch_size(
    configured: &str,
    explicit: Option<&str>,
    detected: Option<&str>,
    virtual_mode: bool,
    landscape_only: bool,
) -> String {
    let chosen = if virtual_mode {
        explicit.or(detected).unwrap_or(configured)
    } else {
        configured
    };
    if landscape_only {
        if let Some(size) = landscape_size(chosen) {
            return size;
        }
    }
    chosen.to_string()
}

/// `size`, or the largest even size of the same shape that the device can play.
fn playable_size(size: &str, limit: adb::DecoderLimit) -> String {
    let parsed = size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u64>().ok()?, h.parse::<u64>().ok()?)));
    let Some((width, height)) = parsed.filter(|(w, h)| *w > 0 && *h > 0) else {
        return size.to_string();
    };
    let (mut max_width, mut max_height) = (u64::from(limit.width), u64::from(limit.height));
    if limit.turns && (height > width) != (max_height > max_width) {
        std::mem::swap(&mut max_width, &mut max_height);
    }
    let enough_blocks = |width: u64, height: u64| {
        let (block_width, block_height) = (u64::from(limit.block.0), u64::from(limit.block.1));
        width.div_ceil(block_width) * height.div_ceil(block_height) <= limit.blocks
    };
    if width <= max_width && height <= max_height && enough_blocks(width, height) {
        return size.to_string();
    }
    let widest = width.min(max_width).min(max_height * width / height) & !1;
    (2..=widest)
        .rev()
        .step_by(2)
        .map(|fitted| (fitted, (fitted * height / width) & !1))
        .take_while(|(_, height)| *height > 0)
        .find(|(width, height)| enough_blocks(*width, *height))
        .map_or_else(|| size.to_string(), |(width, height)| format!("{width}x{height}"))
}

/// Pixels of the picture per inch, once it fills the device's screen. Android's
/// own density, so the desktop draws things about as large as apps do.
fn picture_dpi(size: &str, screen: &adb::DeviceScreen) -> Option<u32> {
    let sides = |size: &str| {
        let (a, b) = size.split_once('x')?;
        let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
        (a > 0.0 && b > 0.0).then(|| (a.max(b), a.min(b)))
    };
    let ((width, height), (screen_width, screen_height)) = (sides(size)?, sides(&screen.size)?);
    let enlarged = (screen_width / width).min(screen_height / height);
    // The range that the streamer takes.
    Some((f64::from(screen.dpi?) / enlarged).round().clamp(30.0, 2_000.0) as u32)
}

/// The lines in which the streamer reports on a running stream, every second
/// or two for as long as it runs.
fn is_periodic_status_line(line: &str) -> bool {
    [
        "[wbeam-framed] pipeline_fps=",
        "[wbeam-evdi] frame update:",
        "[wbeam-evdi] appsrc push:",
        "[wbeam-evdi] waiting for ",
        "[wbeam-evdi] idle keepalive:",
        "[wbeam-evdi] wake-discont",
    ]
    .iter()
    .any(|start| line.starts_with(start))
}

/// Notes what one look for the device found, `None` when adb did not answer,
/// and says whether the device is gone for good.
fn device_gone(missing_since: &mut Option<Instant>, present: Option<bool>, now: Instant) -> bool {
    match present {
        None => false,
        Some(true) => {
            *missing_since = None;
            false
        }
        Some(false) => {
            let since = *missing_since.get_or_insert(now);
            now.saturating_duration_since(since) >= DEVICE_GONE_AFTER
        }
    }
}

/// How a session is launched, beyond `ActiveConfig`. Every restart of the
/// session reuses it; only /start changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    display_mode: String,
    /// `None` selects the backend automatically.
    capture_backend: Option<String>,
    /// Size named by /start; wins over the detected device size.
    explicit_size: Option<String>,
}

impl Default for LaunchRequest {
    fn default() -> Self {
        #[cfg(windows)]
        let display_mode = match WindowsProfile::current() {
            WindowsProfile::Standard => "duplicate",
            // A client reconnecting after a daemon restart has no mode.
            // Starting a desktop stream must be an explicit choice.
            WindowsProfile::Preview => "benchmark_game",
        };
        #[cfg(not(windows))]
        let display_mode = "duplicate";
        Self {
            display_mode: display_mode.to_string(),
            capture_backend: None,
            explicit_size: None,
        }
    }
}

impl LaunchRequest {
    fn is_benchmark(&self) -> bool {
        self.display_mode.eq_ignore_ascii_case("benchmark_game")
    }

    fn mode(&self) -> display_backends::DisplayMode {
        if self.is_benchmark() {
            return display_backends::DisplayMode::Duplicate;
        }
        display_backends::normalize_requested_mode(Some(&self.display_mode))
    }

    fn is_landscape_only(&self, capture_backend: &str) -> bool {
        !self.is_benchmark() && (self.mode().is_virtual() || capture_backend == "evdi")
    }
}

/// Session options of one /start. An absent or blank value keeps what the
/// session already uses.
#[derive(Debug, Clone, Default)]
pub struct StartOverrides {
    pub display_mode: Option<String>,
    pub capture_backend: Option<String>,
}

impl StartOverrides {
    /// Reject unknown names, so that callers can do it before touching a session.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.apply_to(&LaunchRequest::default()).map(|_| ())
    }

    fn apply_to(&self, current: &LaunchRequest) -> Result<LaunchRequest, CoreError> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let mut launch = current.clone();
        if let Some(mode) = given(&self.display_mode) {
            let normalized = DaemonCore::normalize_display_mode(Some(&mode));
            #[cfg(windows)]
            if WindowsProfile::current() == WindowsProfile::Preview
                && normalized == "duplicate" && !mode.eq_ignore_ascii_case("duplicate")
            {
                return Err(CoreError::UnsupportedHost(format!("Unknown preview display mode: {mode}")));
            }
            launch.display_mode = normalized.to_string();
        }
        if let Some(backend) = given(&self.capture_backend) {
            launch.capture_backend =
                DaemonCore::parse_capture_backend(&backend)?.map(str::to_string);
        }
        Ok(launch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartReason {
    StartRequest,
    ApplyRequest,
    AutoReconnect,
    AdaptiveRestart,
}

impl StartReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::StartRequest => "start_request",
            Self::ApplyRequest => "apply_request",
            Self::AutoReconnect => "auto_reconnect",
            Self::AdaptiveRestart => "adaptive_restart",
        }
    }

    fn is_user_request(self) -> bool {
        matches!(self, Self::StartRequest | Self::ApplyRequest)
    }
}

#[derive(Debug, Error)]
pub enum CoreError {
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error("stream port {0} is busy")]
    PortBusy(u16),
    #[error("failed to spawn stream process: {0}")]
    Spawn(String),
    #[error("single-instance lock already held: {0}")]
    LockHeld(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("unsupported host mode: {0}")]
    UnsupportedHost(String),
    #[error("session was closed by a stop request")]
    SessionClosed,
    #[error("start was cancelled by a stop request")]
    StartCancelled,
    #[error("Press Extend desktop or Mirror a screen in WayBeam on the computer.")]
    NoDevice,
}

#[derive(Debug)]
struct Inner {
    state: String,
    active_config: ActiveConfig,
    effective_runtime_config: Option<EffectiveRuntimeConfig>,
    baseline_config: ActiveConfig,
    last_error: String,
    host_name: String,
    started_at: Instant,
    run_started_at: Option<Instant>,
    stream_started_at: Option<Instant>,
    last_output_at: Option<Instant>,
    last_streaming_line_at: Option<Instant>,
    metrics: MetricsSnapshot,
    current_pid: Option<u32>,
    #[cfg(windows)]
    child_stop: Option<proc::ChildStop>,
    #[cfg(windows)]
    touch_session_epoch_ms: Option<u128>,
    pipe_reader_handles: Vec<tokio::task::AbortHandle>,
    run_id: u64,
    telemetry_file: Option<File>, // P2.3: JSONL export
    suppress_auto_start_until: Option<Instant>,
    last_reverse_refresh_at: Option<Instant>,
    /// The streamer of the current run has a client.
    client_connected: bool,
    last_device_check_at: Option<Instant>,
    /// Since when adb has not listed the device, while there is no client.
    device_missing_since: Option<Instant>,
    adaptation_level: u8,
    high_pressure_streak: u8,
    low_pressure_streak: u8,
    last_adaptation_at: Option<Instant>,
    no_present_streak: u8,
    last_no_present_recovery_at: Option<Instant>,
    presets: BTreeMap<String, ActiveConfig>,
    launch: LaunchRequest,
    /// Last error the streamer of the current run reported.
    stream_error: Option<String>,
    /// Automatic restarts since the last user request or stable stream.
    auto_restarts: u32,
    display_runtime: Option<display_backends::RuntimeHandle>,
    pending_runtime_snapshot_reason: String,
}

impl Inner {
    fn new(
        host_name: String,
        active_config: ActiveConfig,
        presets: BTreeMap<String, ActiveConfig>,
    ) -> Self {
        Self {
            state: STATE_IDLE.to_string(),
            active_config: active_config.clone(),
            effective_runtime_config: None,
            baseline_config: active_config,
            last_error: String::new(),
            host_name,
            started_at: Instant::now(),
            run_started_at: None,
            stream_started_at: None,
            last_output_at: None,
            last_streaming_line_at: None,
            metrics: MetricsSnapshot::default(),
            current_pid: None,
            #[cfg(windows)]
            child_stop: None,
            #[cfg(windows)]
            touch_session_epoch_ms: None,
            pipe_reader_handles: Vec::new(),
            run_id: 0,
            telemetry_file: None, // P2.3
            suppress_auto_start_until: None,
            last_reverse_refresh_at: None,
            client_connected: false,
            last_device_check_at: None,
            device_missing_since: None,
            adaptation_level: 0,
            high_pressure_streak: 0,
            low_pressure_streak: 0,
            last_adaptation_at: None,
            no_present_streak: 0,
            last_no_present_recovery_at: None,
            presets,
            launch: LaunchRequest::default(),
            stream_error: None,
            auto_restarts: 0,
            display_runtime: None,
            pending_runtime_snapshot_reason: "init".to_string(),
        }
    }

    /// A streamer runs, or the session is about to start one by itself.
    fn is_live(&self) -> bool {
        matches!(
            self.state.as_str(),
            STATE_STARTING | STATE_STREAMING | STATE_RECONNECTING
        )
    }

    fn is_inactive(&self) -> bool {
        self.current_pid.is_none() && matches!(self.state.as_str(), STATE_IDLE | STATE_ERROR)
    }

    fn stream_process(&self) -> Option<proc::StreamProcess> {
        Some(proc::StreamProcess {
            pid: self.current_pid?,
            #[cfg(windows)]
            stop: self.child_stop.clone()?,
        })
    }

    /// A stream runs, or restarts by itself, and nothing receives it.
    fn awaits_client(&self) -> bool {
        matches!(self.state.as_str(), STATE_STREAMING | STATE_RECONNECTING)
            && !self.client_connected
            // check_device already skips local benchmarks without a serial.
            // A Windows Android benchmark needs the same ADB renewals as Mirror.
            && (cfg!(windows) || !self.launch.is_benchmark())
    }

    fn reset_adaptation(&mut self) {
        self.adaptation_level = 0;
        self.high_pressure_streak = 0;
        self.low_pressure_streak = 0;
        self.last_adaptation_at = None;
        self.no_present_streak = 0;
        self.last_no_present_recovery_at = None;
    }

    /// Forget what the previous run measured, so that `transport_runtime.seq == 0`
    /// means "no frame sent yet" and no client metrics means "no report yet".
    fn reset_run_metrics(&mut self) {
        self.metrics.transport_runtime = Default::default();
        self.metrics.latest_client_metrics = None;
        self.metrics.kpi = KpiSnapshot::default();
        self.metrics.frame_in = 0;
        self.metrics.frame_out = 0;
        self.metrics.frame_counts_estimated = false;
        self.metrics.drops = 0;
        self.metrics.bitrate_actual_bps = 0;
        self.metrics.bitrate_estimated = false;
    }
}

pub struct InstanceLock {
    #[cfg(unix)]
    file: File,
    #[cfg(windows)]
    _file: File,
}

#[cfg(unix)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[derive(Clone)]
pub struct DaemonCore {
    inner: Arc<Mutex<Inner>>,
    root: PathBuf,
    settings: Arc<HashMap<String, String>>,
    runtime_config_path: PathBuf,
    host: Arc<host_probe::KnownHost>,
    stream_port: u16,
    control_port: u16,
    target_serial: Option<String>,
    exit_tx: mpsc::UnboundedSender<(u64, i32)>,
    /// Held for a whole start, stop, apply or restart of this session.
    lifecycle: Arc<Mutex<()>>,
    /// Number of stop requests; a start gives up when it changes.
    stop_requests: Arc<watch::Sender<u64>>,
    /// Set once a stop removed this session; it must not start again.
    closed: Arc<watch::Sender<bool>>,
    #[cfg(windows)]
    windows_reverse: Arc<adb::WindowsReverse>,
    auto_start: bool,
    allow_live_adaptive_restart: bool,
    reconnect_backoff: Duration,
    stop_cooldown: Duration,
    start_timeout: Duration,
}

impl DaemonCore {
    fn normalize_display_mode(mode: Option<&str>) -> &'static str {
        if mode
            .map(|v| {
                let normalized = v.trim();
                normalized.eq_ignore_ascii_case("benchmark_game")
                    || normalized.eq_ignore_ascii_case("benchmark")
            })
            .unwrap_or(false)
        {
            return "benchmark_game";
        }
        display_backends::normalize_requested_mode(mode).as_str()
    }

    /// `Ok(None)` is automatic selection.
    fn parse_capture_backend(raw: &str) -> Result<Option<&'static str>, ValidationError> {
        let name = raw.trim();
        match name.to_lowercase().as_str() {
            "auto" => Ok(None),
            "wayland" | "wayland_portal" | "wayland-portal" => Ok(Some("wayland_portal")),
            "x11" | "x11_gst" | "x11-gst" => Ok(Some("x11_gst")),
            "evdi" => Ok(Some("evdi")),
            "windows" => Ok(Some("windows")),
            _ => Err(ValidationError::InvalidCaptureBackend(name.to_string())),
        }
    }

    /// Backend that a /start with `overrides` would use.
    pub async fn planned_capture_backend(
        &self,
        overrides: &StartOverrides,
    ) -> Result<String, CoreError> {
        let launch = overrides.apply_to(&self.inner.lock().await.launch)?;
        Ok(self.resolve_start_capture_backend(launch.capture_backend.as_deref()))
    }

    pub async fn launch_request(&self) -> LaunchRequest {
        self.inner.lock().await.launch.clone()
    }

    /// Continue another session of the same device, e.g. after a port change.
    pub async fn adopt_launch_request(&self, launch: LaunchRequest) {
        self.inner.lock().await.launch = launch;
    }

    pub async fn is_live(&self) -> bool {
        self.inner.lock().await.is_live()
    }

    /// Closed for good; whoever still holds it should let go.
    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    async fn until_closed(&self) {
        // The sender lives as long as `self`, so this cannot fail.
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
    }

    async fn stop_virtual_display_if_any(&self) {
        let runtime = {
            let mut inner = self.inner.lock().await;
            inner.display_runtime.take()
        };
        if let Some(handle) = runtime {
            display_backends::stop_runtime(handle).await;
        }
    }

    pub fn acquire_lock(path: &Path) -> Result<InstanceLock, CoreError> {
        #[cfg(unix)]
        let mut file = {
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(path)
                .map_err(|e| CoreError::Io(e.to_string()))?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Err(CoreError::LockHeld(path.display().to_string()));
            }
            file
        };
        #[cfg(windows)]
        let mut file = {
            use std::os::windows::fs::OpenOptionsExt;

            // An exclusive Win32 handle is released even after a crash. Keep
            // the file so closing the handle cannot race another daemon opening it.
            match OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(path)
            {
                Ok(file) => file,
                Err(e) if e.raw_os_error() == Some(32) => {
                    return Err(CoreError::LockHeld(path.display().to_string()));
                }
                Err(e) => return Err(CoreError::Io(e.to_string())),
            }
        };

        let pid = std::process::id();
        file.set_len(0).map_err(|e| CoreError::Io(e.to_string()))?;
        file.write_all(pid.to_string().as_bytes())
            .map_err(|e| CoreError::Io(e.to_string()))?;

        Ok(InstanceLock {
            #[cfg(unix)]
            file,
            #[cfg(windows)]
            _file: file,
        })
    }

    pub fn new(root: PathBuf, stream_port: u16, control_port: u16) -> Self {
        Self::new_for_session(root, stream_port, control_port, None, None)
    }

    pub fn new_for_session(
        root: PathBuf,
        stream_port: u16,
        control_port: u16,
        session_label: Option<String>,
        target_serial: Option<String>,
    ) -> Self {
        let settings = load_wbeam_config(&root);
        #[cfg(not(windows))]
        let host = host_probe::KnownHost::shared();
        #[cfg(windows)]
        let host = host_probe::KnownHost::shared(
            root.clone(),
            wbeam_setting(&settings, "WBEAM_RUST_STREAMER_BIN").map(PathBuf::from),
        );
        Self::with_environment(
            root,
            stream_port,
            control_port,
            session_label,
            target_serial,
            settings,
            host,
            Duration::from_secs(1),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_environment(
        root: PathBuf,
        stream_port: u16,
        control_port: u16,
        session_label: Option<String>,
        target_serial: Option<String>,
        settings: HashMap<String, String>,
        host: Arc<host_probe::KnownHost>,
        reconnect_backoff: Duration,
    ) -> Self {
        let settings = Arc::new(settings);
        let host_name = hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_else(|| "unknown-host".to_string());

        let runtime_config_path = runtime_config_path_for_session(&root, session_label.as_deref());
        let presets = wbeamd_api::presets();
        let restored_config =
            config_store::load_runtime_config_with_presets(&runtime_config_path, &presets);
        let active_config = restored_config
            .clone()
            .unwrap_or_else(|| default_config_from_presets(&presets));
        if restored_config.is_none() {
            let _ = config_store::persist_config(&runtime_config_path, &active_config)
                .map_err(|e| tracing::warn!("persist initial runtime config: {e}"));
        }

        let host_probe = host.get();
        info!(
            os = host_probe.os_name(),
            session = host_probe.session_name(),
            desktop = host_probe.desktop_name(),
            capture_mode = host_probe.capture_mode_name(),
            remote = host_probe.is_remote,
            display = host_probe.display.as_deref().unwrap_or("-"),
            wayland = host_probe.wayland_display.as_deref().unwrap_or("-"),
            "host probe initialized"
        );

        let (exit_tx, mut exit_rx) = mpsc::unbounded_channel::<(u64, i32)>();

        let core = Self {
            inner: Arc::new(Mutex::new(Inner::new(host_name, active_config, presets))),
            root,
            settings: settings.clone(),
            runtime_config_path,
            host,
            stream_port,
            control_port,
            target_serial,
            exit_tx,
            lifecycle: Arc::new(Mutex::new(())),
            stop_requests: Arc::new(watch::Sender::new(0)),
            closed: Arc::new(watch::Sender::new(false)),
            #[cfg(windows)]
            windows_reverse: Arc::default(),
            auto_start: true,
            allow_live_adaptive_restart: wbeam_setting_bool(
                &settings,
                "WBEAM_ALLOW_LIVE_ADAPTIVE_RESTART",
                false,
            ),
            reconnect_backoff,
            stop_cooldown: Duration::from_secs(12),
            start_timeout: Duration::from_secs(wbeam_setting_u64(
                &settings,
                "WBEAM_START_TIMEOUT_SEC",
                DEFAULT_START_TIMEOUT.as_secs(),
            )),
        };

        // Both end with the session, between two events, so that nothing they
        // started is cut off.
        let supervisor = core.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    exit = exit_rx.recv() => {
                        let Some((run_id, exit_code)) = exit else { break };
                        supervisor.handle_child_exit(run_id, exit_code).await;
                    }
                    () = supervisor.until_closed() => break,
                }
            }
        });

        let watchdog = core.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = sleep(Duration::from_secs(1)) => {}
                    () = watchdog.until_closed() => break,
                }
                watchdog.watchdog_tick().await;
            }
        });

        core
    }

    pub async fn status(&self) -> StatusResponse {
        let inner = self.inner.lock().await;
        self.status_from_inner(&inner)
    }

    fn status_from_inner(&self, inner: &Inner) -> StatusResponse {
        StatusResponse {
            base: self.base_from_inner(inner),
            ok: true,
        }
    }

    pub async fn health(&self) -> HealthResponse {
        let inner = self.inner.lock().await;
        HealthResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            service: "wbeamd-rust".to_string(),
            build_revision: proc::build_revision(),
            stream_process_alive: inner.current_pid.is_some(),
        }
    }

    pub async fn host_probe(&self) -> HostProbeResponse {
        let host_probe = self.host.get();
        let inner = self.inner.lock().await;
        let evdi_available = host_probe.os == host_probe::HostOs::Linux
            && host_probe::HostProbe::evdi_device_available();
        let portal_can_extend = host_probe
            .supports_capture_backend("wayland_portal")
            .then(crate::infra::portal_sources::can_add_display)
            .flatten();
        HostProbeResponse {
            base: self.base_from_inner(&inner),
            #[cfg(windows)]
            windows_profile: match WindowsProfile::current() {
                WindowsProfile::Standard => "standard",
                WindowsProfile::Preview => "winegui",
            },
            ok: true,
            os: host_probe.os_name().to_string(),
            session: host_probe.session_name().to_string(),
            desktop: host_probe.desktop_name().to_string(),
            capture_mode: host_probe.capture_mode_name().to_string(),
            remote: host_probe.is_remote,
            display: host_probe.display.clone(),
            wayland_display: host_probe.wayland_display.clone(),
            supported: host_probe.supports_streaming(),
            available_backends: host_probe
                .available_backends()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            evdi_available,
            portal_can_extend,
        }
    }

    pub async fn virtual_probe(&self) -> VirtualDisplayProbeResponse {
        let host_probe = self.host.get();
        let backend = host_probe.capture_mode_name().to_string();
        let probe = display_backends::virtual_monitor_probe(&host_probe).await;

        VirtualDisplayProbeResponse {
            base: self.base_response().await,
            ok: true,
            host_backend: backend,
            virtual_supported: probe.supported,
            resolver: probe.resolver,
            missing_deps: probe.missing_deps,
            install_hint: probe.hint,
        }
    }

    pub async fn virtual_doctor(&self) -> VirtualDisplayDoctorResponse {
        let probe = self.virtual_probe().await;
        let (ok, message, actionable) = if probe.virtual_supported {
            (true, "Virtual desktop backend is ready.".to_string(), false)
        } else if !probe.missing_deps.is_empty() {
            (
                false,
                format!("Missing dependency: {}", probe.missing_deps.join(", ")),
                true,
            )
        } else {
            (
                false,
                "Virtual monitor mode is unavailable in current host session.".to_string(),
                false,
            )
        };

        VirtualDisplayDoctorResponse {
            base: probe.base,
            ok,
            message,
            actionable,
            host_backend: probe.host_backend,
            resolver: probe.resolver,
            missing_deps: probe.missing_deps,
            install_hint: probe.install_hint,
        }
    }

    pub async fn presets(&self) -> PresetsResponse {
        let inner = self.inner.lock().await;
        PresetsResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            presets: inner.presets.clone(),
            valid: valid_values(),
        }
    }

    pub async fn metrics(&self) -> MetricsResponse {
        let inner = self.inner.lock().await;
        let mut metrics = inner.metrics.clone();

        let stream_uptime = if let Some(started) = inner.stream_started_at {
            started.elapsed().as_secs()
        } else {
            0
        };

        metrics.stream_uptime_sec = stream_uptime;
        metrics.client_connected = inner.client_connected;
        metrics.kpi.target_fps = inner.active_config.fps;
        metrics.adaptive_level = inner.adaptation_level;

        if stream_uptime > 0 {
            let fps = u64::from(inner.active_config.fps);
            if metrics.latest_client_metrics.is_none() && metrics.frame_in == 0 {
                metrics.frame_in = fps.saturating_mul(stream_uptime);
                metrics.frame_counts_estimated = true;
            }
            if metrics.latest_client_metrics.is_none() && metrics.frame_out == 0 {
                metrics.frame_out = fps.saturating_mul(stream_uptime);
                metrics.frame_counts_estimated = true;
            }
            if metrics.latest_client_metrics.is_none() && metrics.bitrate_actual_bps == 0 {
                metrics.bitrate_actual_bps = u64::from(inner.active_config.bitrate_kbps) * 1000;
                metrics.bitrate_estimated = true;
            }
        } else {
            metrics.bitrate_actual_bps = 0;
            metrics.bitrate_estimated = false;
        }

        MetricsResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            metrics,
        }
    }

    /// Run a lifecycle transition in its own task. The HTTP server drops a
    /// handler when its client times out, and a transition cut off between
    /// killing the old streamer and tracking the new one leaves an orphan.
    async fn run_detached<T: Send + 'static>(
        transition: impl std::future::Future<Output = Result<T, CoreError>> + Send + 'static,
    ) -> Result<T, CoreError> {
        match tokio::spawn(transition).await {
            Ok(result) => result,
            Err(err) => Err(CoreError::Io(format!("session task failed: {err}"))),
        }
    }

    fn stop_ticket(&self) -> u64 {
        *self.stop_requests.borrow()
    }

    /// Resolves once a stop was requested after `ticket` was taken.
    async fn stop_requested(&self, ticket: u64) {
        let mut requests = self.stop_requests.subscribe();
        // The sender lives as long as `self`, so this cannot fail.
        let _ = requests.wait_for(|current| *current != ticket).await;
    }

    pub async fn start(&self, patch: ConfigPatch) -> Result<StatusResponse, CoreError> {
        self.start_with(patch, StartOverrides::default()).await
    }

    pub async fn start_with(
        &self,
        patch: ConfigPatch,
        overrides: StartOverrides,
    ) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        let ticket = self.stop_ticket();
        Self::run_detached(async move { core.start_transition(patch, overrides, ticket).await })
            .await
    }

    async fn start_transition(
        &self,
        patch: ConfigPatch,
        overrides: StartOverrides,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let inner = self.inner.lock().await;
            if self.is_closed() {
                return Err(CoreError::SessionClosed);
            }
            if self.stop_ticket() != ticket {
                return Ok(self.status_from_inner(&inner));
            }

            let mut launch = overrides.apply_to(&inner.launch)?;
            let names_size = patch.size.is_some();
            let patch = self.oriented_patch(patch, &launch);
            let cfg = match validate_config_with_presets(
                patch,
                &inner.active_config,
                &inner.presets,
            ) {
                Ok(cfg) => cfg,
                Err(ValidationError::InvalidProfile) => {
                    // Runtime config can be stale (e.g. old pre-default profile names).
                    // Auto-heal to a valid preset so /start does not hard-fail.
                    let fallback = default_config_from_presets(&inner.presets);
                    warn!(
                        invalid_profile = %inner.active_config.profile,
                        fallback_profile = %fallback.profile,
                        "invalid runtime profile; auto-healing to fallback"
                    );
                    fallback
                }
                Err(err) => return Err(err.into()),
            };
            if names_size {
                launch.explicit_size = Some(cfg.size.clone());
            } else if !inner.is_live() {
                launch.explicit_size = None;
            }

            let already_running = inner.current_pid.is_some()
                && inner.is_live()
                && cfg == inner.active_config
                && self.is_same_launch(&launch, &inner.launch);
            if already_running {
                return Ok(self.status_from_inner(&inner));
            }
            (cfg, launch)
        };
        self.finish_requested_start(cfg, launch, StartReason::StartRequest, ticket)
            .await
    }

    /// Compare the backend that is really used, so that naming the one already
    /// running does not restart the stream.
    fn is_same_launch(&self, a: &LaunchRequest, b: &LaunchRequest) -> bool {
        a.display_mode == b.display_mode
            && a.explicit_size == b.explicit_size
            && self.resolve_start_capture_backend(a.capture_backend.as_deref())
                == self.resolve_start_capture_backend(b.capture_backend.as_deref())
    }

    /// Turn a portrait size around before validation clamps its height.
    fn oriented_patch(&self, mut patch: ConfigPatch, launch: &LaunchRequest) -> ConfigPatch {
        let backend = self.resolve_start_capture_backend(launch.capture_backend.as_deref());
        if launch.is_landscape_only(&backend) {
            patch.size = patch.size.map(|size| landscape_size(&size).unwrap_or(size));
        }
        patch
    }

    async fn finish_requested_start(
        &self,
        cfg: ActiveConfig,
        launch: LaunchRequest,
        reason: StartReason,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        match self.start_with_config(cfg, launch, reason, ticket).await {
            // The stop that cancelled this start decides the final state.
            Ok(()) | Err(CoreError::StartCancelled) => Ok(self.status().await),
            Err(err) => Err(err),
        }
    }

    pub async fn apply(&self, patch: ConfigPatch) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        let ticket = self.stop_ticket();
        Self::run_detached(async move { core.apply_transition(patch, ticket).await }).await
    }

    async fn apply_transition(
        &self,
        patch: ConfigPatch,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let mut inner = self.inner.lock().await;
            if self.is_closed() {
                return Err(CoreError::SessionClosed);
            }
            let patch = self.oriented_patch(patch, &inner.launch);
            let cfg = validate_config_with_presets(patch, &inner.active_config, &inner.presets)?;
            if cfg == inner.active_config || self.stop_ticket() != ticket {
                return Ok(self.status_from_inner(&inner));
            }
            if !inner.is_live() {
                inner.active_config = cfg.clone();
                inner.baseline_config = cfg.clone();
                inner.reset_adaptation();
                let status = self.status_from_inner(&inner);
                drop(inner);
                let _ = config_store::persist_config(&self.runtime_config_path, &cfg)
                    .map_err(|e| tracing::warn!("persist config: {e}"));
                return Ok(status);
            }
            inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
            (cfg, inner.launch.clone())
        };
        self.finish_requested_start(cfg, launch, StartReason::ApplyRequest, ticket)
            .await
    }

    /// Validate `patch` against a stored session config and store the result,
    /// for a device that has no session yet. The next /start loads it.
    pub fn save_config_for_next_start(
        root: &Path,
        session_label: &str,
        patch: ConfigPatch,
    ) -> Result<ActiveConfig, CoreError> {
        let path = runtime_config_path_for_session(root, Some(session_label));
        let presets = wbeamd_api::presets();
        let current = config_store::load_runtime_config_with_presets(&path, &presets)
            .unwrap_or_else(|| default_config_from_presets(&presets));
        let cfg = validate_config_with_presets(patch, &current, &presets)?;
        config_store::persist_config(&path, &cfg).map_err(CoreError::Io)?;
        Ok(cfg)
    }

    pub async fn update_tuning_status(&self, patch: TuningStatusPatch) -> StatusResponse {
        let mut inner = self.inner.lock().await;

        if patch.clear.unwrap_or(false) {
            inner.metrics.tuning = None;
            return StatusResponse {
                base: self.base_from_inner(&inner),
                ok: true,
            };
        }

        let mut tuning = inner.metrics.tuning.clone().unwrap_or_default();
        if let Some(active) = patch.active {
            tuning.active = active;
        }
        if let Some(codec) = patch.codec {
            tuning.codec = codec.trim().to_string();
        }
        if let Some(phase) = patch.phase {
            tuning.phase = phase.trim().to_string();
        }
        if let Some(generation) = patch.generation {
            tuning.generation = generation;
        }
        if let Some(total_generations) = patch.total_generations {
            tuning.total_generations = total_generations;
        }
        if let Some(child) = patch.child {
            tuning.child = child;
        }
        if let Some(children_per_generation) = patch.children_per_generation {
            tuning.children_per_generation = children_per_generation;
        }
        if let Some(score) = patch.score {
            tuning.score = score;
        }
        if let Some(best_score) = patch.best_score {
            tuning.best_score = best_score;
        }
        if let Some(note) = patch.note {
            tuning.note = note.trim().to_string();
        }
        tuning.updated_unix_ms = now_unix_ms().min(u128::from(u64::MAX)) as u64;
        inner.metrics.tuning = Some(tuning);

        StatusResponse {
            base: self.base_from_inner(&inner),
            ok: true,
        }
    }

    fn log_client_metrics(client: &ClientMetricsRequest) {
        debug!(
            "client-metrics trace_id={} recv={:.1}fps decode={:.1}fps present={:.1}fps recv≈{:.2}Mb/s decode_p95={:.1}ms e2e_p95={:.1}ms e2e_available={}",
            client
                .trace_id
                .map(|t| format!("{:#018x}", t))
                .unwrap_or_else(|| "-".to_string()),
            client.recv_fps,
            client.decode_fps,
            client.present_fps,
            (client.recv_bps as f64 * 8.0) / 1_000_000.0,
            client.decode_time_ms_p95,
            client.e2e_latency_ms_p95,
            client.e2e_latency_available,
        );
    }

    fn fill_client_timestamp(client: &mut ClientMetricsRequest) {
        if client.timestamp_ms != 0 {
            return;
        }
        client.timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
    }

    fn can_adapt(inner: &Inner) -> bool {
        inner.state == STATE_STREAMING
            && inner.current_pid.is_some()
            && inner
                .stream_started_at
                .map(|started| started.elapsed() >= Duration::from_secs(8))
                .unwrap_or(false)
    }

    fn update_client_kpis(inner: &mut Inner, client: &ClientMetricsRequest) {
        inner.metrics.latest_client_metrics = Some(client.clone());
        inner.metrics.kpi = KpiSnapshot {
            target_fps: inner.active_config.fps,
            recv_fps: client.recv_fps,
            decode_fps: client.decode_fps,
            present_fps: client.present_fps,
            frametime_ms_p95: client.frametime_ms_p95,
            e2e_latency_available: client.e2e_latency_available,
            e2e_latency_ms_p50: client.e2e_latency_ms_p50,
            e2e_latency_ms_p95: client.e2e_latency_ms_p95,
            decode_time_ms_p95: client.decode_time_ms_p95,
            render_time_ms_p95: client.render_time_ms_p95,
        };
        if let Some(started) = inner.stream_started_at {
            let elapsed = started.elapsed().as_secs_f64().max(1.0);
            inner.metrics.frame_in = (client.recv_fps * elapsed) as u64;
            inner.metrics.frame_out = (client.present_fps * elapsed) as u64;
            inner.metrics.frame_counts_estimated = true;
            inner.metrics.drops = client.dropped_frames.saturating_add(client.too_late_frames);
        }
        inner.metrics.bitrate_actual_bps = client.recv_bps.saturating_mul(8);
        inner.metrics.bitrate_estimated = false;
    }

    fn decode_starved_with_traffic(client: &ClientMetricsRequest) -> bool {
        client.recv_bps > 150_000 && client.recv_fps <= 0.5 && client.present_fps <= 0.5
    }

    fn update_decode_starvation(
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        previous_client: Option<&ClientMetricsRequest>,
    ) {
        let decode_starved_with_traffic =
            inner.state == STATE_STREAMING && Self::decode_starved_with_traffic(client);
        let prev_decode_starved = previous_client
            .map(Self::decode_starved_with_traffic)
            .unwrap_or(false);
        if !decode_starved_with_traffic || prev_decode_starved {
            return;
        }

        warn!(
            run_id = inner.run_id,
            recv_bps = client.recv_bps,
            recv_fps = client.recv_fps,
            decode_fps = client.decode_fps,
            present_fps = client.present_fps,
            "client has transport traffic but decoder/presenter output is stalled"
        );
    }

    fn append_client_telemetry(inner: &mut Inner, client: &ClientMetricsRequest) {
        let telemetry_run_id = inner.run_id;
        if let Some(ref mut file) = inner.telemetry_file {
            let mut rec = serde_json::to_value(client).unwrap_or_default();
            if let serde_json::Value::Object(ref mut map) = rec {
                map.insert(
                    "run_id".to_string(),
                    serde_json::Value::from(telemetry_run_id),
                );
            }
            let _ = writeln!(file, "{rec}");
        }
    }

    fn update_no_present_streak(inner: &mut Inner, client: &ClientMetricsRequest) {
        let no_present_stream = inner.state == STATE_STREAMING
            && inner.current_pid.is_some()
            && client.recv_fps >= NO_PRESENT_MIN_RECV_FPS
            && client.present_fps <= NO_PRESENT_MAX_PRESENT_FPS;
        if no_present_stream {
            inner.no_present_streak = inner.no_present_streak.saturating_add(1);
        } else {
            inner.no_present_streak = 0;
        }
    }

    fn maybe_schedule_no_present_restart(
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        now: Instant,
    ) -> Option<ActiveConfig> {
        let restart_ready = inner
            .last_no_present_recovery_at
            .map(|t| now.duration_since(t) >= NO_PRESENT_RESTART_COOLDOWN)
            .unwrap_or(true)
            && inner
                .run_started_at
                .map(|t| now.duration_since(t) >= METRICS_RESTART_MIN_RUN)
                .unwrap_or(true);
        if !restart_ready || inner.no_present_streak < NO_PRESENT_RESTART_STREAK_REQUIRED {
            return None;
        }

        inner.no_present_streak = 0;
        inner.last_no_present_recovery_at = Some(now);
        inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
        inner.metrics.adaptive_level = inner.adaptation_level;
        inner.metrics.adaptive_action = "recover-restart".to_string();
        inner.metrics.adaptive_reason = format!(
            "present_fps={:.1} recv_fps={:.1} q={}/{}/{}",
            client.present_fps,
            client.recv_fps,
            client.transport_queue_depth,
            client.decode_queue_depth,
            client.render_queue_depth
        );
        warn!(
            "triggering no-present recovery restart run_id={} reason={}",
            inner.run_id, inner.metrics.adaptive_reason
        );
        Some(inner.active_config.clone())
    }

    fn set_warmup_hold(inner: &mut Inner) {
        inner.high_pressure_streak = 0;
        inner.low_pressure_streak = 0;
        inner.metrics.adaptive_level = inner.adaptation_level;
        inner.metrics.adaptive_action = "hold-warmup".to_string();
        inner.metrics.adaptive_reason = "waiting for stable STREAMING warmup".to_string();
    }

    fn update_pressure_streaks(inner: &mut Inner, client: &ClientMetricsRequest) -> (bool, bool) {
        let high = is_high_pressure(inner.active_config.fps, client);
        let low = is_low_pressure(inner.active_config.fps, client);
        if high {
            inner.high_pressure_streak = inner.high_pressure_streak.saturating_add(1);
            inner.low_pressure_streak = 0;
            inner.metrics.backpressure_high_events =
                inner.metrics.backpressure_high_events.saturating_add(1);
        } else if low {
            inner.low_pressure_streak = inner.low_pressure_streak.saturating_add(1);
            inner.high_pressure_streak = 0;
            inner.metrics.backpressure_recover_events =
                inner.metrics.backpressure_recover_events.saturating_add(1);
        } else {
            inner.high_pressure_streak = 0;
            inner.low_pressure_streak = 0;
        }
        (high, low)
    }

    fn apply_adaptation_level(inner: &mut Inner, now: Instant) -> bool {
        let profile = inner.baseline_config.profile.as_str();
        let cooldown = Duration::from_secs(adaptation_cooldown_secs(profile));
        let high_streak_required = high_pressure_streak_required(profile);
        let low_streak_required = low_pressure_streak_required(profile);
        let cooldown_ready = inner
            .last_adaptation_at
            .map(|t| now.duration_since(t) >= cooldown)
            .unwrap_or(true);
        if cooldown_ready && inner.high_pressure_streak >= high_streak_required {
            if inner.adaptation_level < MAX_ADAPTATION_LEVEL {
                inner.adaptation_level = inner.adaptation_level.saturating_add(1);
                inner.metrics.adaptive_action = "degrade".to_string();
                inner.high_pressure_streak = 0;
                return true;
            }
            inner.metrics.adaptive_action = "degrade-clamped".to_string();
            inner.high_pressure_streak = 0;
            return false;
        }
        if cooldown_ready && inner.low_pressure_streak >= low_streak_required {
            if inner.adaptation_level > 0 {
                inner.adaptation_level = inner.adaptation_level.saturating_sub(1);
                inner.metrics.adaptive_action = "recover".to_string();
                inner.low_pressure_streak = 0;
                return true;
            }
            inner.metrics.adaptive_action = "recover-clamped".to_string();
            inner.low_pressure_streak = 0;
            return false;
        }
        inner.metrics.adaptive_action = "hold".to_string();
        false
    }

    fn finalize_adaptation(
        &self,
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        high: bool,
        low: bool,
        now: Instant,
    ) -> Option<ActiveConfig> {
        if !Self::apply_adaptation_level(inner, now) {
            inner.metrics.adaptive_level = inner.adaptation_level;
            return None;
        }

        inner.last_adaptation_at = Some(now);
        inner.metrics.adaptive_events = inner.metrics.adaptive_events.saturating_add(1);
        inner.metrics.adaptive_level = inner.adaptation_level;

        let reason = adaptation_reason(client, high, low);
        inner.metrics.adaptive_reason = reason.clone();
        info!(
            run_id = inner.run_id,
            level = inner.adaptation_level,
            action = %inner.metrics.adaptive_action,
            reason = %reason,
            "adaptation level changed"
        );

        let target_cfg = config_for_level(&inner.baseline_config, inner.adaptation_level);
        if target_cfg == inner.active_config || inner.current_pid.is_none() {
            return None;
        }
        if self.allow_live_adaptive_restart {
            inner.active_config = target_cfg.clone();
            inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
            return Some(target_cfg);
        }

        inner.metrics.adaptive_action = format!("{}-pending", inner.metrics.adaptive_action);
        inner.metrics.adaptive_reason = format!(
            "{} | pending size={} fps={} bitrate={}",
            reason, target_cfg.size, target_cfg.fps, target_cfg.bitrate_kbps
        );
        None
    }

    fn adaptive_action(inner: &Inner) -> String {
        format!(
            "{}:L{}",
            inner.metrics.adaptive_action, inner.metrics.adaptive_level
        )
    }

    pub async fn ingest_client_metrics(
        &self,
        mut client: ClientMetricsRequest,
    ) -> Result<ClientMetricsResponse, CoreError> {
        client.normalize_timing_measurements();
        Self::log_client_metrics(&client);
        Self::fill_client_timestamp(&mut client);

        let restart_cfg;
        let run_id;
        let action;
        let base;
        {
            let mut inner = self.inner.lock().await;
            if inner.state != STATE_STREAMING {
                // Without a stream this can only be a late report about an
                // earlier run; it must not pass for the first one of the next.
                return Ok(ClientMetricsResponse {
                    base: self.base_from_inner(&inner),
                    ok: true,
                    action: "ignored:not-streaming".to_string(),
                });
            }
            run_id = inner.run_id;
            let now = Instant::now();
            let can_adapt = Self::can_adapt(&inner);
            let previous_client = inner.metrics.latest_client_metrics.clone();

            Self::update_client_kpis(&mut inner, &client);
            Self::update_decode_starvation(&mut inner, &client, previous_client.as_ref());
            Self::append_client_telemetry(&mut inner, &client);
            Self::update_no_present_streak(&mut inner, &client);

            let mut next_restart_cfg =
                Self::maybe_schedule_no_present_restart(&mut inner, &client, now);
            if next_restart_cfg.is_none() {
                if !can_adapt {
                    Self::set_warmup_hold(&mut inner);
                } else {
                    let (high, low) = Self::update_pressure_streaks(&mut inner, &client);
                    next_restart_cfg =
                        self.finalize_adaptation(&mut inner, &client, high, low, now);
                }
            }

            action = Self::adaptive_action(&inner);
            base = self.base_from_inner(&inner);
            restart_cfg = next_restart_cfg;
        }

        if let Some(cfg) = restart_cfg {
            let core = self.clone();
            let ticket = self.stop_ticket();
            tokio::spawn(async move {
                core.restart_run(run_id, Some(cfg), StartReason::AdaptiveRestart, ticket)
                    .await;
            });
        }

        Ok(ClientMetricsResponse {
            base,
            ok: true,
            action,
        })
    }

    pub async fn stop(&self) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        Self::run_detached(async move { Ok(core.stop_transition(false).await) }).await
    }

    /// A rejected Preview start must not reserve a transport indefinitely.
    /// Leave any concurrent start, active stream or pending stop untouched.
    #[cfg(windows)]
    pub async fn discard_failed_preview_start(&self) {
        if WindowsProfile::current() != WindowsProfile::Preview || self.target_serial.is_none() {
            return;
        }
        let Ok(_transition) = self.lifecycle.try_lock() else {
            return;
        };
        {
            let inner = self.inner.lock().await;
            if self.is_closed() || !inner.is_inactive() {
                return;
            }
        }
        self.tear_down(true).await;
    }

    /// Stop for good: a start that reaches this session later is refused with
    /// `SessionClosed`, so it cannot run a stream nobody can look up.
    pub async fn close(&self) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        Self::run_detached(async move { Ok(core.stop_transition(true).await) }).await
    }

    async fn stop_transition(&self, close: bool) -> StatusResponse {
        // Cancel a start that holds the lifecycle lock instead of waiting for it.
        self.stop_requests.send_modify(|count| *count += 1);
        {
            let mut inner = self.inner.lock().await;
            if inner.is_live() {
                inner.state = STATE_STOPPING.to_string();
                inner.metrics.stop_count = inner.metrics.stop_count.saturating_add(1);
                inner.suppress_auto_start_until = Some(Instant::now() + self.stop_cooldown);
            }
        }

        let _transition = self.lifecycle.lock().await;
        self.tear_down(close).await
    }

    /// End the streamer and its display. The caller holds the lifecycle lock.
    async fn tear_down(&self, close: bool) -> StatusResponse {
        let process = {
            let mut inner = self.inner.lock().await;
            if self.is_closed() {
                return self.status_from_inner(&inner);
            }
            inner.state = STATE_STOPPING.to_string();
            inner.stream_process()
        };
        if let Some(process) = process {
            process.terminate().await;
        }
        self.stop_virtual_display_if_any().await;
        #[cfg(windows)]
        self.windows_reverse.revoke().await;

        let mut inner = self.inner.lock().await;
        #[cfg(windows)]
        {
            self.remove_windows_touch_session(&inner.launch);
            inner.touch_session_epoch_ms = None;
        }
        if close {
            self.closed.send_replace(true);
        }
        self.clear_run(&mut inner);
        inner.state = STATE_IDLE.to_string();
        inner.auto_restarts = 0;
        inner.launch.explicit_size = None;
        inner.metrics.tuning = None;
        inner.last_error.clear();
        self.status_from_inner(&inner)
    }

    /// Drop everything that belongs to the streamer process of the last run.
    fn clear_run(&self, inner: &mut Inner) {
        inner.current_pid = None;
        #[cfg(windows)]
        {
            inner.child_stop = None;
        }
        // Cancel pipe-reader tasks — the child process is gone so further reads
        // would only delay cleanup or hold DaemonCore refs unnecessarily.
        for h in inner.pipe_reader_handles.drain(..) {
            h.abort();
        }
        inner.client_connected = false;
        inner.run_started_at = None;
        inner.stream_started_at = None;
        inner.last_output_at = None;
        inner.last_streaming_line_at = None;
        inner.telemetry_file = None; // P2.3: flush+close
        inner.no_present_streak = 0;
        inner.stream_error = None;
    }

    pub async fn error_response(&self, error: impl Into<String>) -> ErrorResponse {
        let inner = self.inner.lock().await;
        ErrorResponse {
            base: self.base_from_inner(&inner),
            ok: false,
            error: error.into(),
        }
    }

    async fn mark_start_failed(&self, message: String) {
        #[cfg(windows)]
        {
            // An adaptive restart can fail its ADB preflight while the
            // previous child still runs. Stop it before dropping the lease.
            let process = self.inner.lock().await.stream_process();
            self.stop_existing_process(process).await;
        }
        self.stop_virtual_display_if_any().await;
        #[cfg(windows)]
        self.windows_reverse.revoke().await;
        let mut inner = self.inner.lock().await;
        #[cfg(windows)]
        {
            self.remove_windows_touch_session(&inner.launch);
            inner.touch_session_epoch_ms = None;
        }
        self.clear_run(&mut inner);
        inner.state = STATE_IDLE.to_string();
        inner.last_error = message;
    }

    #[cfg(windows)]
    fn remove_windows_touch_session(&self, launch: &LaunchRequest) {
        if !self.can_use_windows_touch(launch.is_benchmark()) {
            return;
        }
        if let Err(error) = self.invalidate_windows_touch_session() {
            warn!(%error, stream_port = self.stream_port, "could not remove Windows touch session file");
        }
    }

    #[cfg(windows)]
    fn can_use_windows_touch(&self, benchmark_mode: bool) -> bool {
        !benchmark_mode && self.target_serial.as_deref().is_some_and(adb::is_usb_serial)
    }

    #[cfg(windows)]
    fn invalidate_windows_touch_session(&self) -> std::io::Result<()> {
        let path = windows_shared_data_dir()
            .join("sessions")
            .join(format!("wbeam-session-{}", self.stream_port));
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    async fn ensure_start_supported(
        &self,
        benchmark_mode: bool,
        capture_backend: &str,
        requested_mode: display_backends::DisplayMode,
        cursor_mode: &str,
    ) -> Result<(), CoreError> {
        if benchmark_mode {
            return Ok(());
        }
        let probe = self.host.get();
        let reason = if !probe.supports_capture_backend(capture_backend) {
            let hint = if probe.os == host_probe::HostOs::Windows {
                probe.unsupported_reason()
            } else {
                "use an available EVDI or Wayland Portal backend".to_string()
            };
            format!("capture backend '{capture_backend}' is unsupported or unavailable; {hint}")
        } else if capture_backend == "windows" && cursor_mode == "metadata" {
            "Windows capture supports embedded and hidden cursor modes".to_string()
        } else if capture_backend == "windows" && requested_mode.is_virtual() {
            let virtual_probe = display_backends::virtual_monitor_probe(&probe).await;
            if virtual_probe.supported {
                return Ok(());
            }
            virtual_probe.hint
        } else {
            return Ok(());
        };
        let mut inner = self.inner.lock().await;
        // A reconnect has no PID between attempts. A refused Start must
        // leave its scheduled retry and transport reservation intact.
        if inner.is_inactive() {
            inner.state = STATE_IDLE.to_string();
            inner.last_error = reason.clone();
        }
        Err(CoreError::UnsupportedHost(reason))
    }

    async fn resolve_launch_size(
        &self,
        cfg: &ActiveConfig,
        launch: &LaunchRequest,
        capture_backend: &str,
    ) -> (String, Option<u32>) {
        let virtual_mode = launch.mode().is_virtual();
        let serial = self.target_serial.as_deref();
        let (screen, limit) = tokio::join!(
            async {
                if virtual_mode {
                    adb::device_screen(serial).await
                } else {
                    None
                }
            },
            adb::decoder_limit(serial, &cfg.encoder),
        );
        let detected = screen.as_ref().map(|screen| screen.size.as_str());
        if virtual_mode && launch.explicit_size.is_none() && detected.is_none() {
            warn!(
                serial = serial.unwrap_or("auto"),
                configured = %cfg.size,
                "virtual mode: could not detect target device resolution; using configured size"
            );
        }
        let size = select_launch_size(
            &cfg.size,
            launch.explicit_size.as_deref(),
            detected,
            virtual_mode,
            launch.is_landscape_only(capture_backend),
        );
        let wanted = size;
        let size = limit.map_or_else(|| wanted.clone(), |limit| playable_size(&wanted, limit));
        if size != wanted {
            info!(serial = serial.unwrap_or("auto"), %wanted, launch = %size, ?limit,
                "the device cannot play the wanted size");
        }
        if size != cfg.size {
            info!(
                serial = self.target_serial.as_deref().unwrap_or("auto"),
                configured = %cfg.size,
                detected = detected.unwrap_or("-"),
                launch = %size,
                "stream size differs from the configured size"
            );
        }
        let dpi = screen.and_then(|screen| picture_dpi(&size, &screen));
        (size, dpi)
    }

    async fn touch_reverse_refresh(&self) {
        let mut inner = self.inner.lock().await;
        inner.last_reverse_refresh_at = Some(Instant::now());
    }

    #[cfg(not(windows))]
    fn spawn_reverse_refresh(&self, ticket: u64) {
        let core = self.clone();
        tokio::spawn(async move {
            core.refresh_reverse("start", ticket).await;
        });
    }

    async fn refresh_reverse(&self, reason: &str, ticket: u64) {
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            if let Err(error) = self.windows_reverse.refresh(ticket, &self.stop_requests, serial, self.control_port, reason).await {
                warn!(%serial, %error, reason, "could not renew ADB reverse mappings");
            }
        }
        #[cfg(not(windows))]
        {
            let _ = ticket;
            adb::ensure_usb_reverse(&self.root, self.stream_port, self.control_port, reason, self.target_serial.as_deref()).await;
        }
    }

    async fn begin_start_attempt(
        &self,
        cfg: &ActiveConfig,
        launch: &LaunchRequest,
        launch_size: &str,
        capture_backend: &str,
        reason: StartReason,
    ) -> (u64, Option<proc::StreamProcess>) {
        let (run_id, existing_process, provisional_effective, baseline_cfg) = {
            let mut inner = self.inner.lock().await;
            let existing_process = inner.stream_process();
            if reason.is_user_request() {
                inner.baseline_config = cfg.clone();
                inner.reset_adaptation();
                inner.auto_restarts = 0;
            }
            if reason == StartReason::StartRequest {
                inner.metrics.tuning = None;
            }
            if reason.is_user_request() {
                inner.device_missing_since = None;
            }
            // Keep the crash reason readable while the session restarts itself.
            if reason != StartReason::AutoReconnect {
                inner.last_error.clear();
            }
            inner.active_config = cfg.clone();
            inner.launch = launch.clone();
            inner.stream_error = None;
            inner.client_connected = false;
            inner.reset_run_metrics();
            inner.state = STATE_STARTING.to_string();
            inner.metrics.start_count = inner.metrics.start_count.saturating_add(1);
            inner.run_id = inner.run_id.saturating_add(1);
            let run_id = inner.run_id;
            inner.run_started_at = Some(Instant::now());
            inner.stream_started_at = None;
            inner.telemetry_file = telemetry::open_telemetry_file(run_id);
            inner.last_output_at = Some(Instant::now());
            inner.last_streaming_line_at = None;
            inner.no_present_streak = 0;
            inner.pending_runtime_snapshot_reason = reason.as_str().to_string();
            let provisional_effective = EffectiveRuntimeConfig {
                requested_encoder: cfg.encoder.clone(),
                resolved_backend: "unknown".to_string(),
                raw_format: "unknown".to_string(),
                size: launch_size.to_string(),
                fps: cfg.fps,
                bitrate_kbps: cfg.bitrate_kbps,
                cursor_mode: cfg.cursor_mode.clone(),
                gop: if cfg.intra_only {
                    1
                } else {
                    (cfg.fps / 8).max(6)
                },
                intra_only: cfg.intra_only,
                stream_mode: "unknown".to_string(),
                queue_max_buffers: 0,
                queue_max_time_ms: 0,
                appsink_max_buffers: 0,
                appsink_drop: false,
                appsink_sync: false,
                capture_backend: if launch.is_benchmark() {
                    "benchmark_game".to_string()
                } else {
                    capture_backend.to_string()
                },
                parse_mode: "unknown".to_string(),
                timeout_pull_ms: 0,
                timeout_write_ms: 0,
                timeout_disconnect: false,
                videorate_drop_only: false,
                pipewire_keepalive_ms: 0,
                snapshot_unix_ms: now_unix_ms(),
                snapshot_reason: format!("{}:provisional", reason.as_str()),
            };
            inner.effective_runtime_config = Some(provisional_effective.clone());
            (
                run_id,
                existing_process,
                provisional_effective,
                inner.baseline_config.clone(),
            )
        };
        self.persist_effective_runtime_snapshot(run_id, &provisional_effective);

        let _ = config_store::persist_config(&self.runtime_config_path, &baseline_cfg)
            .map_err(|e| tracing::warn!("persist config: {e}"));
        (run_id, existing_process)
    }

    async fn stop_existing_process(&self, existing_process: Option<proc::StreamProcess>) {
        if let Some(process) = existing_process {
            let pid = process.pid;
            process.terminate().await;
            let mut inner = self.inner.lock().await;
            if inner.current_pid == Some(pid) {
                inner.current_pid = None;
                #[cfg(windows)]
                {
                    inner.child_stop = None;
                }
            }
        }
        // The streamer binds its selected address before capture starts. A
        // wildcard preflight would conflict with unrelated interfaces, and
        // owning the same port never grants permission to terminate a process.
    }

    fn rust_streamer_bin_path(&self) -> Result<PathBuf, CoreError> {
        if !wbeam_setting_bool(&self.settings, "WBEAM_USE_RUST_STREAMER", true) {
            warn!("WBEAM_USE_RUST_STREAMER=false is no longer supported; using Rust streamer");
        }
        #[cfg(windows)]
        {
            let configured = wbeam_setting(&self.settings, "WBEAM_RUST_STREAMER_BIN").map(PathBuf::from);
            let path = proc::windows_streamer_bin(&self.root, configured.as_deref());
            if path.is_file() {
                return Ok(path);
            }
            Err(CoreError::Spawn(format!(
                "Windows streamer not found at {}; place wbeamd-streamer.exe beside the daemon or set WBEAM_RUST_STREAMER_BIN",
                path.display()
            )))
        }
        #[cfg(not(windows))]
        {
            let default_streamer_bin = proc::rust_streamer_bin(&self.root);
            let installed_streamer_bin = PathBuf::from(INSTALLED_STREAMER_BIN);
            let rust_streamer_bin = wbeam_setting(&self.settings, "WBEAM_RUST_STREAMER_BIN")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    if default_streamer_bin.exists() {
                        default_streamer_bin.clone()
                    } else if installed_streamer_bin.exists() {
                        installed_streamer_bin.clone()
                    } else {
                        default_streamer_bin.clone()
                    }
                });
            if rust_streamer_bin.exists() {
                return Ok(rust_streamer_bin);
            }

            tracing::error!(
                requested_path = %rust_streamer_bin.display(),
                default_path = %default_streamer_bin.display(),
                installed_path = %installed_streamer_bin.display(),
                "rust streamer binary not found – run `./wbeam host build` to build it"
            );
            Err(CoreError::Spawn(format!(
                "rust streamer binary not found: {} (checked {} and {}; run `./wbeam host build`)",
                rust_streamer_bin.display(),
                default_streamer_bin.display(),
                installed_streamer_bin.display()
            )))
        }
    }

    fn streamer_binary_missing_evdi_feature(path: &Path) -> Result<bool, CoreError> {
        let bytes = std::fs::read(path).map_err(|err| {
            CoreError::Spawn(format!(
                "failed to inspect streamer binary '{}': {err}",
                path.display()
            ))
        })?;
        Ok(contains_subslice(
            &bytes,
            EVDI_FEATURE_MISSING_MARKER.as_bytes(),
        ))
    }

    fn summarize_command_output(output: &std::process::Output) -> String {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            return stderr;
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !stdout.is_empty() {
            return stdout;
        }
        format!("exit status {:?}", output.status.code())
    }

    async fn rebuild_streamer_with_evdi_feature(&self, rust_streamer_bin: &Path) -> Result<(), CoreError> {
        let manifest_path = self.root.join("host/rust/Cargo.toml");
        if !manifest_path.exists() {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' lacks evdi support and manifest '{}' is missing for auto-rebuild",
                rust_streamer_bin.display(),
                manifest_path.display()
            )));
        }

        info!(
            streamer = %rust_streamer_bin.display(),
            manifest = %manifest_path.display(),
            "evdi backend requested with non-evdi streamer; rebuilding with evdi feature"
        );
        let output = Command::new("cargo")
            .arg("build")
            .arg("--release")
            .arg("-p")
            .arg("wbeamd-streamer")
            .arg("--no-default-features")
            .arg("--features")
            .arg("evdi")
            .arg("--manifest-path")
            .arg(&manifest_path)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|err| {
                CoreError::Spawn(format!(
                    "failed to run cargo for evdi streamer rebuild: {err}"
                ))
            })?;
        if !output.status.success() {
            return Err(CoreError::Spawn(format!(
                "failed to rebuild evdi-enabled streamer: {}",
                Self::summarize_command_output(&output)
            )));
        }
        Ok(())
    }

    async fn ensure_streamer_supports_capture_backend(
        &self,
        rust_streamer_bin: &Path,
        capture_backend: &str,
    ) -> Result<(), CoreError> {
        if capture_backend != "evdi" {
            return Ok(());
        }
        if !Self::streamer_binary_missing_evdi_feature(rust_streamer_bin)? {
            return Ok(());
        }

        let default_streamer_bin = self.root.join("host/rust/target/release/wbeamd-streamer");
        if rust_streamer_bin != default_streamer_bin {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' was built without evdi support. Rebuild that binary with `cargo build --release -p wbeamd-streamer --no-default-features --features evdi` or point WBEAM_RUST_STREAMER_BIN to an evdi-enabled binary.",
                rust_streamer_bin.display()
            )));
        }

        self.rebuild_streamer_with_evdi_feature(rust_streamer_bin)
            .await?;
        if Self::streamer_binary_missing_evdi_feature(rust_streamer_bin)? {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' still lacks evdi support after rebuild",
                rust_streamer_bin.display()
            )));
        }
        Ok(())
    }

    fn resolve_start_capture_backend(&self, capture_backend_override: Option<&str>) -> String {
        let host_probe = self.host.get();
        let probed_backend = host_probe.capture_mode_name();
        let env_capture_backend = wbeam_setting(&self.settings, "WBEAM_CAPTURE_BACKEND");
        let known = |name: Option<&str>| {
            name.and_then(|raw| Self::parse_capture_backend(raw).ok())
                .flatten()
        };
        known(capture_backend_override)
            .or_else(|| known(env_capture_backend.as_deref()))
            .unwrap_or(probed_backend)
            .to_string()
    }

    async fn activate_start_display(
        &self,
        requested_mode: display_backends::DisplayMode,
        launch_size: &str,
        capture_backend: &str,
        benchmark_mode: bool,
    ) -> Result<display_backends::Activation, CoreError> {
        let serial_hint = self.target_serial.as_deref().unwrap_or("default");
        self.stop_virtual_display_if_any().await;
        let activation = if benchmark_mode || capture_backend == "evdi" {
            // EVDI allocates DRM devices directly in the streamer. An X11
            // session must never enter the legacy XRandR virtual display
            // activation path merely because EVDI is explicitly selected.
            display_backends::Activation::default()
        } else {
            display_backends::activate_start(
                &self.host.get(),
                requested_mode,
                serial_hint,
                launch_size,
            )
            .await
            .map_err(|err| match err {
                display_backends::ActivationError::Unsupported(msg) => CoreError::UnsupportedHost(msg),
                display_backends::ActivationError::Failed(msg) => CoreError::Spawn(msg),
            })?
        };

        info!(
            serial = serial_hint,
            requested_mode = requested_mode.as_str(),
            benchmark_mode,
            capture_backend,
            x11_display = activation.display_override.as_deref().unwrap_or("-"),
            x11_region = activation
                .capture_region
                .map(|(x, y, w, h)| format!("{x},{y} {w}x{h}"))
                .unwrap_or_else(|| "-".to_string()),
            virtual_x11 = activation.using_virtual_x11,
            runtime_handle = activation.runtime_handle.is_some(),
            "display backend activation"
        );
        Ok(activation)
    }

    async fn store_display_runtime(&self, runtime_handle: Option<display_backends::RuntimeHandle>) {
        if let Some(runtime_handle) = runtime_handle {
            let mut inner = self.inner.lock().await;
            inner.display_runtime = Some(runtime_handle);
        }
    }

    /// File for the portal token that lets a restart skip the consent dialog.
    /// A token for a virtual display is useless for a monitor and vice versa.
    fn restore_token_file(&self, virtual_source: bool) -> PathBuf {
        let session_suffix = self
            .target_serial
            .as_deref()
            .unwrap_or("default")
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let source = if virtual_source { "virtual" } else { "monitor" };
        user_runtime_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join(format!(
                "wbeam-portal-restore-token-{session_suffix}-{}-{source}",
                self.stream_port
            ))
    }

    fn build_streamer_command(
        &self,
        rust_streamer_bin: PathBuf,
        cfg: &ActiveConfig,
        launch_size: &str,
        dpi: Option<u32>,
        benchmark_mode: bool,
        capture_backend: &str,
        wayland_virtual_source: bool,
        restore_token_file: &Path,
        x11_display_override: Option<&str>,
        x11_capture_region: Option<(i32, i32, u32, u32)>,
        using_virtual_x11: bool,
        monitor_handle: Option<std::num::NonZeroU64>,
    ) -> Command {
        let mut cmd = Command::new(rust_streamer_bin);
        #[cfg(windows)]
        {
            cmd.creation_flags(proc::CREATE_NO_WINDOW);
            if WindowsProfile::current() == WindowsProfile::Preview {
                cmd.env("WBEAM_STREAM_BIND_ADDR", "127.0.0.1")
                    .env("WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM", "0");
            }
            if !self.can_use_windows_touch(benchmark_mode) {
                cmd.env("WBEAM_TOUCH_DISABLED", "1");
            }
        }
        cmd.arg("--capture-backend")
            .arg(match capture_backend {
                "x11_gst" => "x11",
                "wayland_portal" => "wayland-portal",
                "evdi" => "evdi",
                "windows" => "windows",
                _ => "auto",
            })
            .arg("--port")
            .arg(self.stream_port.to_string())
            .arg("--encoder")
            .arg(&cfg.encoder)
            .arg("--cursor-mode")
            .arg(&cfg.cursor_mode)
            .arg("--size")
            .arg(launch_size)
            .arg("--fps")
            .arg(cfg.fps.to_string())
            .arg("--bitrate-kbps")
            .arg(cfg.bitrate_kbps.to_string())
            .arg("--debug-fps")
            .arg(cfg.debug_fps.to_string());
        if capture_backend == "windows" {
            if let Some(handle) = monitor_handle {
                cmd.arg("--monitor-handle").arg(handle.to_string());
            }
            #[cfg(windows)]
            cmd.arg("--debug-dir").arg(windows_user_data_dir().join("debug-frames"));
        } else {
            cmd.arg("--restore-token-file")
                .arg(restore_token_file)
                .arg("--portal-persist-mode")
                .arg("2")
                .arg("--wayland-source-type")
                .arg(if wayland_virtual_source { "virtual" } else { "monitor" });
            #[cfg(not(windows))]
            cmd.arg("--debug-dir").arg("/tmp/wbeam-frames");
        }
        if let Some(dpi) = dpi {
            cmd.arg("--dpi").arg(dpi.to_string());
        }
        if benchmark_mode {
            cmd.arg("--benchmark-game");
        }
        cmd.env_remove("WBEAM_OVERLAY_TEXT_FILE");
        if cfg.intra_only {
            cmd.arg("--intra-only");
        }
        self.apply_start_x11_environment(
            &mut cmd,
            benchmark_mode,
            capture_backend,
            x11_display_override,
            x11_capture_region,
            using_virtual_x11,
        );
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn apply_start_x11_environment(
        &self,
        cmd: &mut Command,
        benchmark_mode: bool,
        capture_backend: &str,
        x11_display_override: Option<&str>,
        x11_capture_region: Option<(i32, i32, u32, u32)>,
        using_virtual_x11: bool,
    ) {
        if benchmark_mode || capture_backend != "x11_gst" {
            return;
        }

        if let Some(display) = x11_display_override {
            cmd.env("DISPLAY", display);
        }
        if let Some((x, y, w, h)) = x11_capture_region {
            cmd.env("WBEAM_X11_CAPTURE_X", x.to_string());
            cmd.env("WBEAM_X11_CAPTURE_Y", y.to_string());
            cmd.env("WBEAM_X11_CAPTURE_W", w.to_string());
            cmd.env("WBEAM_X11_CAPTURE_H", h.to_string());
        } else {
            cmd.env_remove("WBEAM_X11_CAPTURE_X");
            cmd.env_remove("WBEAM_X11_CAPTURE_Y");
            cmd.env_remove("WBEAM_X11_CAPTURE_W");
            cmd.env_remove("WBEAM_X11_CAPTURE_H");
        }
        if using_virtual_x11 {
            cmd.env_remove("XAUTHORITY");
        } else if let Some(xauth) = resolve_xauthority_for_capture() {
            cmd.env("XAUTHORITY", xauth);
        }
    }

    async fn spawn_stream_child(&self, run_id: u64, mut cmd: Command) -> Result<(), CoreError> {
        #[cfg(windows)]
        cmd.kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let err = CoreError::Spawn(err.to_string());
                self.mark_start_failed(err.to_string()).await;
                return Err(err);
            }
        };

        #[cfg(windows)]
        let job = match proc::windows_job::own_streamer(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill().await;
                let error = CoreError::Spawn(format!("Create streamer job: {error}"));
                self.mark_start_failed(error.to_string()).await;
                return Err(error);
            }
        };

        let pid = if let Some(pid) = child.id() {
            pid
        } else {
            let err = CoreError::Spawn("child process has no pid".to_string());
            self.mark_start_failed(err.to_string()).await;
            return Err(err);
        };

        let mut inner = self.inner.lock().await;
        if inner.run_id != run_id || inner.state != STATE_STARTING {
            // Tracking this child would overwrite the pid of the current run.
            drop(inner);
            warn!(run_id, pid, "run was superseded; killing its stream process");
            let _ = child.kill().await;
            return Err(CoreError::StartCancelled);
        }
        let pipe_readers = self.spawn_stream_pipe_readers(run_id, &mut child);
        #[cfg(windows)]
        let (child_stop, stop_requested, exited) = proc::ChildStop::new();
        #[cfg(windows)]
        {
            inner.child_stop = Some(child_stop);
        }
        inner.current_pid = Some(pid);
        // The start timeout covers the streamer, not the preparations before it.
        inner.run_started_at = Some(Instant::now());
        inner.pipe_reader_handles = pipe_readers.iter().map(|h| h.abort_handle()).collect();
        drop(inner);
        info!(run_id, pid, "stream process started");

        let exit_tx = self.exit_tx.clone();
        tokio::spawn(async move {
            #[cfg(windows)]
            let exit = proc::ChildStop::wait(&mut child, stop_requested, exited).await;
            #[cfg(windows)]
            drop(job);
            #[cfg(not(windows))]
            let exit = child.wait().await;
            let exit_code = exit
                .ok()
                .and_then(|status| status.code())
                .unwrap_or(-1);
            // The line that explains the exit is the last one written.
            let _ = tokio::time::timeout(PIPE_DRAIN_TIMEOUT, async {
                for reader in pipe_readers {
                    let _ = reader.await;
                }
            })
            .await;
            let _ = exit_tx.send((run_id, exit_code));
        });
        Ok(())
    }

    fn spawn_stream_pipe_readers(
        &self,
        run_id: u64,
        child: &mut tokio::process::Child,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let mut pipe_handles: Vec<tokio::task::JoinHandle<()>> = Vec::with_capacity(2);
        if let Some(stdout) = child.stdout.take() {
            let core = self.clone();
            pipe_handles.push(tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if is_periodic_status_line(&line) {
                        debug!(run_id, "stream: {line}");
                    } else if !line.starts_with("WBEAM_EVENT:") {
                        info!(run_id, "stream: {line}");
                    }
                    core.on_stream_output(run_id, &line).await;
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let core = self.clone();
            pipe_handles.push(tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.starts_with("WBEAM_EVENT:") {
                        warn!(run_id, "stream: {line}");
                    }
                    core.on_stream_output(run_id, &line).await;
                }
            }));
        }
        pipe_handles
    }

    /// Replace the running streamer. The caller holds the lifecycle lock.
    async fn start_with_config(
        &self,
        cfg: ActiveConfig,
        launch: LaunchRequest,
        reason: StartReason,
        ticket: u64,
    ) -> Result<(), CoreError> {
        let benchmark_mode = launch.is_benchmark();
        let requested_mode = launch.mode();
        let capture_backend =
            self.resolve_start_capture_backend(launch.capture_backend.as_deref());
        self.ensure_start_supported(benchmark_mode, &capture_backend, requested_mode, &cfg.cursor_mode)
            .await?;
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            if !WindowsProfile::current().accepts_session_port(self.stream_port) {
                return Err(CoreError::Io(format!("Windows stream port {} is reserved", self.stream_port)));
            }
            self.windows_reverse.reserve(self.stream_port, ticket, serial).await.map_err(|error| {
                CoreError::Io(format!("Reserve Windows video port {}: {error}", self.stream_port))
            })?;
        } else if !adb::windows_reverse_port_available(self.stream_port) {
            return Err(CoreError::Io(format!("Windows video port {} is reserved for a previous ADB session", self.stream_port)));
        }
        #[cfg(windows)]
        if reason.is_user_request() {
            // End the old child before publishing a new touch epoch. Its input
            // listener must never accept a file provisioned for the new run.
            let process = self.inner.lock().await.stream_process();
            self.stop_existing_process(process).await;
        }
        if self.stop_ticket() != ticket {
            return Err(CoreError::StartCancelled);
        }
        {
            // adb can take seconds; callers polling meanwhile must not see IDLE.
            let mut inner = self.inner.lock().await;
            #[cfg(windows)]
            if reason.is_user_request()
                && (self.can_use_windows_touch(benchmark_mode) || inner.touch_session_epoch_ms.is_some())
            {
                // Invalidate a file left by an interrupted session before the
                // UI sees STARTING and provisions the key for this run.
                if let Err(error) = self.invalidate_windows_touch_session() {
                    let error = format!("Windows touch session cleanup failed: {error}");
                    drop(inner);
                    self.mark_start_failed(error.clone()).await;
                    return Err(CoreError::Io(error));
                }
                inner.touch_session_epoch_ms = self.can_use_windows_touch(benchmark_mode).then(now_unix_ms);
            }
            #[cfg(windows)]
            if benchmark_mode {
                inner.touch_session_epoch_ms = None;
            }
            inner.state = STATE_STARTING.to_string();
            inner.run_started_at = Some(Instant::now());
        }
        self.touch_reverse_refresh().await;
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            // The server already detaches long-running starts. Do not begin
            // capture until all device ports have been checked and reserved.
            if let Err(error) = self.windows_reverse.refresh(ticket, &self.stop_requests, serial, self.control_port, "start").await {
                let message = format!("Windows ADB reverse failed: {error}");
                self.mark_start_failed(message.clone()).await;
                return Err(CoreError::Io(message));
            }
        }
        // Do not block /start HTTP response on adb reverse, because Android API17
        // client timeout is short (~1.5s) and reverse may fail/lag on tethered links.
        #[cfg(not(windows))]
        self.spawn_reverse_refresh(ticket);

        let (launch_size, dpi) = tokio::select! {
            biased;
            _ = self.stop_requested(ticket) => return Err(CoreError::StartCancelled),
            size = self.resolve_launch_size(&cfg, &launch, &capture_backend) => size,
        };

        let (run_id, existing_process) = self
            .begin_start_attempt(&cfg, &launch, &launch_size, &capture_backend, reason)
            .await;
        self.stop_existing_process(existing_process).await;

        let rust_streamer_bin = match self.rust_streamer_bin_path() {
            Ok(path) => path,
            Err(err) => {
                self.mark_start_failed(err.to_string()).await;
                return Err(err);
            }
        };
        let supported = tokio::select! {
            biased;
            _ = self.stop_requested(ticket) => return Err(CoreError::StartCancelled),
            supported = self
                .ensure_streamer_supports_capture_backend(&rust_streamer_bin, &capture_backend) => supported,
        };
        if let Err(err) = supported {
            self.mark_start_failed(err.to_string()).await;
            return Err(err);
        }
        info!(
            streamer = %rust_streamer_bin.display(),
            capture_backend,
            "starting streamer process"
        );
        let wayland_virtual_source =
            !benchmark_mode && capture_backend == "wayland_portal" && requested_mode.is_virtual();
        let activation = tokio::select! {
            biased;
            _ = self.stop_requested(ticket) => return Err(CoreError::StartCancelled),
            activation = self.activate_start_display(
                requested_mode, &launch_size, &capture_backend, benchmark_mode,
            ) => activation,
        };
        let activation = match activation {
            Ok(activation) => activation,
            Err(err) => {
                self.mark_start_failed(err.to_string()).await;
                return Err(err);
            }
        };
        let x11_display_override = activation.display_override.clone();
        let x11_capture_region = activation.capture_region;
        let using_virtual_x11 = activation.using_virtual_x11;
        let monitor_handle = activation.monitor_handle;
        self.store_display_runtime(activation.runtime_handle).await;

        let restore_token_file = self.restore_token_file(wayland_virtual_source);
        if capture_backend == "wayland_portal" && !benchmark_mode {
            // Who asks for a mirror may want another screen than last time.
            // Automatic restarts and changed settings keep the choice.
            let choose_again = reason == StartReason::StartRequest && !wayland_virtual_source;
            if let Err(err) = prepare_restore_token_file(&restore_token_file, choose_again) {
                warn!(path = %restore_token_file.display(), error = %err, "cannot prepare the portal token file");
            }
        }
        let cmd = self.build_streamer_command(
            rust_streamer_bin,
            &cfg,
            &launch_size,
            dpi,
            benchmark_mode,
            &capture_backend,
            wayland_virtual_source,
            &restore_token_file,
            x11_display_override.as_deref(),
            x11_capture_region,
            using_virtual_x11,
            monitor_handle,
        );
        #[cfg(windows)]
        let cmd = {
            let mut cmd = cmd;
            cmd.env_remove("WBEAM_TOUCH_SESSION_EPOCH_MS");
            if self.can_use_windows_touch(benchmark_mode) {
                if let Some(epoch) = self.inner.lock().await.touch_session_epoch_ms {
                    cmd.env("WBEAM_TOUCH_SESSION_EPOCH_MS", epoch.to_string());
                }
            }
            cmd
        };
        self.spawn_stream_child(run_id, cmd).await
    }

    // NOSONAR S3776 - Event dispatch logic requires conditional branching
    async fn on_stream_output(&self, run_id: u64, line: &str) {
        let now = Instant::now();

        // ── Structured event dispatch (preferred) ────────────────────────────
        // Lines from the streamer prefixed `WBEAM_EVENT:` carry JSON payloads.
        // Handling these here keeps human-readable log parsing as a fallback only.
        if let Some(json) = line.strip_prefix("WBEAM_EVENT:") {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.last_output_at = Some(now);
            Self::handle_structured_stream_event(&mut inner, run_id, json.trim());
            // Do not fall through to the legacy string-match block for event lines.
            return;
        }

        let trimmed = line.trim_start();
        let streaming_started = Self::is_streaming_started_line(line);
        let needs_effective_runtime_snapshot = trimmed.starts_with(EFFECTIVE_RUNTIME_PREFIX);

        // Single-pass: lowercase once, then scan for all patterns.
        let lower = line.to_ascii_lowercase();
        let bitrate_actual_bps = lower
            .contains("kb/s:")
            .then(|| proc::parse_kbps_line_to_bps(line))
            .flatten();
        let transport_runtime = (lower.contains("pipeline_fps=")
            && lower.contains("[wbeam-framed]"))
        .then(|| proc::parse_transport_runtime_line(line))
        .flatten();
        let maybe_error_line = lower.contains("error")
            || lower.contains("failed")
            || lower.contains("panic")
            || lower.contains("cannot")
            || lower.contains("property '");
        let detected_last_error = maybe_error_line
            .then(|| Self::detect_last_error_from_log_line(line))
            .flatten();
        let mut effective_reason: Option<String> = None;

        {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.last_output_at = Some(now);

            if streaming_started {
                Self::mark_streaming_started(&mut inner);
            }
            if let Some(bps) = bitrate_actual_bps {
                inner.metrics.bitrate_actual_bps = bps;
                inner.metrics.bitrate_estimated = false;
            }
            // Transport stats are now primarily delivered via structured WBEAM_EVENT;
            // this call is retained as a belt-and-suspenders fallback for streamer
            // builds that predate the structured event emission.
            if let Some(transport) = transport_runtime {
                inner.metrics.transport_runtime = transport;
            }
            if let Some(error) = detected_last_error {
                Self::note_stream_error(&mut inner, error);
            }
            if needs_effective_runtime_snapshot {
                effective_reason = Some(inner.pending_runtime_snapshot_reason.clone());
            }
        } // end legacy fallback block

        let mut effective_snapshot = effective_reason
            .as_deref()
            .and_then(|reason| parse_effective_runtime_line(line, reason));
        if let Some(snapshot) = effective_snapshot.as_mut() {
            snapshot.snapshot_unix_ms = now_unix_ms();
        }
        if let Some(snapshot) = effective_snapshot {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.effective_runtime_config = Some(snapshot.clone());
            drop(inner);
            self.persist_effective_runtime_snapshot(run_id, &snapshot);
        }
    }

    /// Remember why the streamer may exit. While it runs on, a line about a
    /// failure is no current error, so `last_error` only takes it at the exit.
    fn note_stream_error(inner: &mut Inner, line: String) {
        let is_final = |line: &str| line.starts_with(STREAMER_ERROR_PREFIX);
        // The closing line explains the exit; log lines around it do not.
        if is_final(&line) || !inner.stream_error.as_deref().is_some_and(is_final) {
            inner.stream_error = Some(line);
        }
    }

    fn handle_structured_stream_event(inner: &mut Inner, run_id: u64, event_json: &str) {
        if event_json.contains("\"streaming_started\"") {
            Self::mark_streaming_started(inner);
            info!(run_id, stream_event = "streaming-started");
            return;
        }
        if event_json.contains("\"client_connected\"") {
            info!(run_id, stream_event = "client-connected");
            inner.client_connected = true;
            inner.device_missing_since = None;
            inner.last_error.clear();
            return;
        }
        if event_json.contains("\"client_disconnected\"") {
            // The stream goes on and the device may reconnect at any time.
            inner.client_connected = false;
            // What the client last reported is no longer what the device shows.
            inner.metrics.latest_client_metrics = None;
            inner.metrics.kpi.present_fps = 0.0;
            warn!(
                run_id,
                stream_event = "client-disconnected",
                detail = event_json
            );
            return;
        }
        if event_json.contains("\"transport_stats\"") {
            if let Some(transport) = proc::parse_transport_event(event_json) {
                inner.metrics.transport_runtime = transport;
            }
        }
    }

    async fn handle_child_exit(&self, run_id: u64, exit_code: i32) {
        info!(run_id, exit_code, "stream process exited");
        #[cfg(windows)]
        let _transition = self.lifecycle.lock().await;
        #[cfg(windows)]
        let runtime;
        let delay = {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            #[cfg(windows)]
            if inner.current_pid.is_none() {
                return;
            }
            let delay = self.settle_child_exit(&mut inner, run_id, exit_code);
            #[cfg(windows)]
            {
                runtime = inner.display_runtime.take();
                if delay.is_none() {
                    self.remove_windows_touch_session(&inner.launch);
                    inner.touch_session_epoch_ms = None;
                }
            }
            delay
        };
        #[cfg(windows)]
        if let Some(runtime) = runtime {
            display_backends::stop_runtime(runtime).await;
        }
        #[cfg(windows)]
        if delay.is_none() {
            self.windows_reverse.revoke().await;
        }

        if let Some(delay) = delay {
            let core = self.clone();
            let ticket = self.stop_ticket();
            tokio::spawn(async move {
                sleep(delay).await;
                core.restart_run(run_id, None, StartReason::AutoReconnect, ticket)
                    .await;
            });
        }
    }

    /// Record the exit of the current run. Returns the delay before an
    /// automatic restart, or `None` when the session stays down.
    fn settle_child_exit(
        &self,
        inner: &mut Inner,
        run_id: u64,
        exit_code: i32,
    ) -> Option<Duration> {
        let streamed_for = inner.stream_started_at.map(|started| started.elapsed());
        let exited_while_starting = inner.state == STATE_STARTING;
        // The panel shows what follows the prefixes below as it is.
        let reported_error = inner.stream_error.take().map(|line| {
            line.strip_prefix(STREAMER_ERROR_PREFIX)
                .map(str::to_string)
                .unwrap_or(line)
        });
        self.clear_run(inner);

        if inner.state == STATE_STOPPING || inner.state == STATE_IDLE {
            inner.state = STATE_IDLE.to_string();
            info!(run_id, "stream exit ignored in stopping/idle state");
            return None;
        }
        inner.metrics.reconnects = inner.metrics.reconnects.saturating_add(1);

        // A run started by hand that never streamed is reported, not retried.
        if streamed_for.is_none() && inner.auto_restarts == 0 {
            inner.state = STATE_IDLE.to_string();
            inner.last_error = match reported_error {
                Some(error) => format!("stream start aborted (code={exit_code}): {error}"),
                None => {
                    format!("stream start aborted (code={exit_code}); waiting for explicit /start")
                }
            };
            info!(
                run_id,
                exit_code,
                exited_while_starting,
                "stream exited before STREAMING; auto-restart suppressed"
            );
            return None;
        }

        inner.last_error = match reported_error {
            Some(error) => format!("stream exited with code={exit_code}: {error}"),
            None => format!("stream exited with code={exit_code}"),
        };
        self.plan_auto_restart(inner, streamed_for)
    }

    fn plan_auto_restart(
        &self,
        inner: &mut Inner,
        streamed_for: Option<Duration>,
    ) -> Option<Duration> {
        inner.state = STATE_ERROR.to_string();
        let cooldown_expired = inner
            .suppress_auto_start_until
            .map(|until| Instant::now() >= until)
            .unwrap_or(true);
        if !self.auto_start || !cooldown_expired {
            return None;
        }
        if streamed_for.is_some_and(|duration| duration >= STABLE_STREAM) {
            inner.auto_restarts = 0;
        }
        if inner.auto_restarts >= MAX_AUTO_RESTARTS {
            inner.last_error = format!(
                "gave up after {MAX_AUTO_RESTARTS} automatic restarts; {}",
                inner.last_error
            );
            return None;
        }

        let delay = self
            .reconnect_backoff
            .saturating_mul(1 << inner.auto_restarts)
            .min(MAX_RESTART_BACKOFF);
        inner.auto_restarts += 1;
        inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
        inner.state = STATE_RECONNECTING.to_string();
        Some(delay)
    }

    /// Restart run `run_id`, unless a stop or a newer start came first.
    async fn restart_run(
        &self,
        run_id: u64,
        cfg: Option<ActiveConfig>,
        reason: StartReason,
        ticket: u64,
    ) {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let inner = self.inner.lock().await;
            let expected_state = if reason == StartReason::AutoReconnect {
                STATE_RECONNECTING
            } else {
                STATE_STREAMING
            };
            if inner.run_id != run_id
                || inner.state != expected_state
                || self.stop_ticket() != ticket
            {
                return;
            }
            (
                cfg.unwrap_or_else(|| inner.active_config.clone()),
                inner.launch.clone(),
            )
        };
        match self.start_with_config(cfg, launch, reason, ticket).await {
            Ok(()) | Err(CoreError::StartCancelled) => {}
            Err(err) => {
                warn!(run_id, reason = reason.as_str(), error = %err, "restart failed");
                if reason == StartReason::AutoReconnect {
                    let mut inner = self.inner.lock().await;
                    #[cfg(windows)]
                    {
                        self.remove_windows_touch_session(&inner.launch);
                        inner.touch_session_epoch_ms = None;
                    }
                    inner.state = STATE_ERROR.to_string();
                    inner.last_error = err.to_string();
                }
            }
        }
    }

    fn is_streaming_started_line(line: &str) -> bool {
        line.contains("Streaming Wayland screencast")
            || line.contains("Streaming X11 screencast")
            || line.contains("Streaming EVDI capture")
            || line.contains("Streaming Windows desktop")
            || line.contains("Streaming benchmark game source")
    }

    fn mark_streaming_started(inner: &mut Inner) {
        inner.state = STATE_STREAMING.to_string();
        inner.last_error.clear();
        inner.stream_error = None;
        inner.stream_started_at = Some(Instant::now());
        inner.last_streaming_line_at = Some(Instant::now());
        inner.metrics.bitrate_actual_bps = u64::from(inner.active_config.bitrate_kbps) * 1000;
        inner.metrics.bitrate_estimated = true;
        inner.no_present_streak = 0;
    }

    fn detect_last_error_from_log_line(line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        if contains_ascii_case_insensitive(trimmed, "panic")
            || contains_ascii_case_insensitive(trimmed, "error")
            || contains_ascii_case_insensitive(trimmed, "failed")
            || contains_ascii_case_insensitive(trimmed, "cannot")
            || contains_ascii_case_insensitive(trimmed, "property '")
        {
            return Some(trimmed.to_string());
        }
        None
    }

    /// Look after a stream without a client: keep the way to its device open,
    /// and close the session once the device is gone for good. The reverse
    /// mappings die with the connection, so a device that was unplugged for a
    /// moment needs them again. adb is asked without holding any lock.
    async fn check_device(&self, now: Instant) {
        let Some(serial) = self.target_serial.as_deref() else {
            return;
        };
        let (run_id, ticket) = {
            let mut inner = self.inner.lock().await;
            let due = inner.last_device_check_at.is_none_or(|last| {
                now.saturating_duration_since(last) >= DEVICE_CHECK_INTERVAL
            });
            if !due || !inner.awaits_client() {
                return;
            }
            inner.last_device_check_at = Some(now);
            (inner.run_id, self.stop_ticket())
        };
        let present = adb::device_ready(serial).await;
        let (gone, renew) = {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id || !inner.awaits_client() {
                return;
            }
            let renew = present == Some(true) && inner.state == STATE_STREAMING;
            (device_gone(&mut inner.device_missing_since, present, now), renew)
        };
        if renew {
            self.refresh_reverse("awaiting_client", ticket).await;
        }
        if gone {
            self.close_abandoned(run_id).await;
        }
    }

    /// Close the session the way /v1/stop does, unless something happened since
    /// the last look. A transition in progress is left to decide for itself.
    async fn close_abandoned(&self, run_id: u64) {
        let Ok(_transition) = self.lifecycle.try_lock() else {
            return;
        };
        {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id || !inner.awaits_client() {
                return;
            }
            inner.metrics.stop_count = inner.metrics.stop_count.saturating_add(1);
        }
        info!(
            run_id,
            serial = self.target_serial.as_deref().unwrap_or("-"),
            "the device is gone; closing its session"
        );
        #[cfg(windows)]
        self.stop_requests.send_modify(|count| *count += 1);
        self.tear_down(true).await;
    }

    async fn watchdog_tick(&self) {
        let mut failed_process = None;
        let mut refresh_reverse_ticket = None;

        {
            let mut inner = self.inner.lock().await;
            let now = Instant::now();
            let refresh_due = inner
                .last_reverse_refresh_at
                .map(|last| now.duration_since(last) >= REVERSE_REFRESH_BACKSTOP)
                .unwrap_or(true);
            let refresh_state = matches!(inner.state.as_str(), STATE_STARTING | STATE_RECONNECTING);
            if refresh_due && refresh_state {
                inner.last_reverse_refresh_at = Some(now);
                refresh_reverse_ticket = Some(self.stop_ticket());
            }

            if let Some(process) = inner.stream_process() {
                let timed_out = inner.state == STATE_STARTING && inner.run_started_at.is_some_and(|at| {
                    now.duration_since(at) > self.start_timeout
                });
                let stream_error = timed_out.then(|| {
                    format!("No picture arrived within {} seconds.", self.start_timeout.as_secs())
                });
                #[cfg(windows)]
                let stream_error = match &inner.display_runtime {
                    Some(display_backends::RuntimeHandle::WindowsVirtualMonitor(monitor))
                        if inner.is_live() && !monitor.is_alive() => {
                            Some("The WayBeam virtual display was disconnected.".to_string())
                        }
                    _ => stream_error,
                };
                if let Some(reason) = stream_error {
                    inner.state = STATE_ERROR.to_string();
                    // Report the stall as the reason for the streamer's exit.
                    inner.stream_error = Some(format!("{STREAMER_ERROR_PREFIX}{reason}"));
                    inner.last_error = reason;
                    inner.metrics.drops = inner.metrics.drops.saturating_add(1);
                    failed_process = Some(process);
                }
            }
        }

        if let Some(ticket) = refresh_reverse_ticket {
            self.refresh_reverse("watchdog_backstop", ticket).await;
        }

        if let Some(process) = failed_process {
            warn!(pid = process.pid, "watchdog terminating failed stream process");
            process.terminate().await;
        }

        self.check_device(Instant::now()).await;
    }

    fn effective_runtime_log_path(&self) -> Option<PathBuf> {
        #[cfg(windows)]
        let base = windows_user_data_dir().join("logs/effective-runtime");
        #[cfg(not(windows))]
        let base = {
            let xdg_state_home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
            let user_home = std::env::var_os("HOME").map(PathBuf::from);
            resolve_effective_runtime_log_dir(
                &self.root,
                self.root.join("VERSION.txt").is_file(),
                xdg_state_home.as_deref(),
                user_home.as_deref(),
            )?
        };
        let serial = self
            .target_serial
            .as_deref()
            .unwrap_or("default")
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        Some(base.join(format!("{serial}-{}.jsonl", self.stream_port)))
    }

    fn persist_effective_runtime_snapshot(&self, run_id: u64, snapshot: &EffectiveRuntimeConfig) {
        let Some(path) = self.effective_runtime_log_path() else {
            warn!(
                "effective runtime: cannot resolve an absolute user state path; set XDG_STATE_HOME or HOME"
            );
            return;
        };
        if let Some(parent) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                warn!(error = %err, path = %path.display(), "effective runtime: mkdir failed");
                return;
            }
        }
        let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
            warn!(path = %path.display(), "effective runtime: open jsonl failed");
            return;
        };
        let line = serde_json::json!({
            "run_id": run_id,
            "stream_port": self.stream_port,
            "serial": self.target_serial,
            "snapshot": snapshot,
        });
        if let Err(err) = writeln!(file, "{line}") {
            warn!(error = %err, path = %path.display(), "effective runtime: append jsonl failed");
        }
    }

    fn base_from_inner(&self, inner: &Inner) -> BaseResponse {
        BaseResponse {
            state: inner.state.clone(),
            active_config: inner.active_config.clone(),
            effective_runtime_config: inner.effective_runtime_config.clone(),
            host_name: inner.host_name.clone(),
            uptime: inner.started_at.elapsed().as_secs(),
            run_id: inner.run_id,
            last_error: inner.last_error.clone(),
            target_serial: self.target_serial.clone(),
            stream_port: self.stream_port,
            control_port: self.control_port,
        }
    }

    async fn base_response(&self) -> BaseResponse {
        let inner = self.inner.lock().await;
        self.base_from_inner(&inner)
    }
}

#[cfg(all(test, unix))]
mod lifecycle_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // ── helpers ─────────────────────────────────────────────────────────────

    fn default_inner() -> Inner {
        let presets = wbeamd_api::presets();
        Inner::new(
            "test-host".to_string(),
            ActiveConfig::balanced_default(),
            presets,
        )
    }

    #[test]
    fn refused_start_can_release_only_an_inactive_transport() {
        let mut inner = default_inner();
        for state in [STATE_RECONNECTING, STATE_STARTING, STATE_STREAMING, STATE_STOPPING] {
            inner.state = state.into();
            assert!(!inner.is_inactive(), "{state} without a PID is still reserved");
        }
        for state in [STATE_IDLE, STATE_ERROR] {
            inner.state = state.into();
            inner.current_pid = None;
            assert!(inner.is_inactive());
            inner.current_pid = Some(42);
            assert!(!inner.is_inactive());
        }
    }

    #[cfg(windows)]
    #[test]
    fn preview_without_a_mode_never_turns_a_reconnect_into_desktop_capture() {
        let launch = LaunchRequest::default();
        let preview = WindowsProfile::current() == WindowsProfile::Preview;
        assert_eq!(launch.is_benchmark(), preview);
        assert_eq!(StartOverrides::default().apply_to(&launch).unwrap(), launch);
        let invalid = StartOverrides { display_mode: Some("bad-mode".into()), ..Default::default() };
        assert_eq!(invalid.apply_to(&launch).is_err(), preview);
        let mirror = StartOverrides { display_mode: Some("duplicate".into()), ..Default::default() };
        assert!(!mirror.apply_to(&launch).unwrap().is_benchmark());
    }

    #[cfg(windows)]
    #[test]
    fn synthetic_device_sessions_repair_reverse_mappings_on_disconnect() {
        let mut inner = default_inner();
        inner.launch.display_mode = "benchmark_game".into();
        inner.state = STATE_STREAMING.into();
        assert!(inner.awaits_client());
        inner.client_connected = true;
        assert!(!inner.awaits_client());
        inner.client_connected = false;
        assert!(inner.awaits_client());
        inner.state = STATE_STOPPING.into();
        assert!(!inner.awaits_client());
    }

    #[cfg(windows)]
    #[test]
    fn windows_lock_ignores_stale_pid_and_holds_an_exclusive_handle() {
        let path = std::env::temp_dir().join(format!("wbeamd-test-{}.lock", std::process::id()));
        std::fs::write(&path, "stale pid").unwrap();
        let lock = DaemonCore::acquire_lock(&path).unwrap();
        assert!(matches!(DaemonCore::acquire_lock(&path), Err(CoreError::LockHeld(_))));
        drop(lock);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), std::process::id().to_string());
        drop(DaemonCore::acquire_lock(&path).unwrap());
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn stream_start_leaves_other_interface_listeners_untouched() {
        use std::net::{TcpListener, TcpStream};

        // This is the false conflict caused by the former wildcard preflight:
        // the same port is available on the streamer's default loopback address.
        let unrelated = TcpListener::bind(("127.0.0.2", 0)).unwrap();
        let unrelated_address = unrelated.local_addr().unwrap();
        let port = unrelated_address.port();
        assert!(TcpListener::bind(("0.0.0.0", port)).is_err());
        let core = DaemonCore::new(std::env::temp_dir().join("waybeam-port-test"), port, 0);

        core.stop_existing_process(None).await;

        let streamer = TcpListener::bind(("127.0.0.1", port))
            .expect("an unrelated interface must not block the streamer's actual bind");
        let connection = TcpStream::connect(unrelated_address)
            .expect("starting a stream must leave the unrelated listener alive");
        let (accepted, _) = unrelated.accept().unwrap();
        assert_eq!(accepted.local_addr().unwrap(), unrelated_address);
        assert_eq!(streamer.local_addr().unwrap().port(), port);
        drop(connection);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn streamer_bind_failure_preserves_listener_and_reports_child_error() {
        use std::net::{TcpListener, TcpStream};

        let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = occupied.local_addr().unwrap();
        let bind_error = TcpListener::bind(address).unwrap_err();
        let core = DaemonCore::new(
            std::env::temp_dir().join("waybeam-bind-error-test"),
            address.port(),
            0,
        );
        {
            let mut inner = core.inner.lock().await;
            inner.state = STATE_STARTING.to_string();
            inner.run_id = 1;
        }

        core.stop_existing_process(None).await;
        // Model the streamer's actual bind error through its real child/stderr
        // lifecycle, without requiring GStreamer or duplicating bind policy.
        let expected_error = format!("bind video listener at {address}: {bind_error}");
        let mut child = Command::new("sh");
        child
            .arg("-c")
            .arg("printf '%s\\n' \"$1\" >&2; exit 1")
            .arg("mock-streamer")
            .arg(format!("Error: {expected_error}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        core.spawn_stream_child(1, child).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let inner = core.inner.lock().await;
                if inner.current_pid.is_none()
                    && inner.state == STATE_IDLE
                    && inner.last_error.contains(&expected_error)
                {
                    assert_eq!(inner.metrics.restart_count, 0);
                    break;
                }
                drop(inner);
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a failed bind must surface through the existing child-error path");
        let connection = TcpStream::connect(address)
            .expect("the failed stream start must not kill the port's existing owner");
        let (accepted, _) = occupied.accept().unwrap();
        assert_eq!(accepted.local_addr().unwrap(), address);
        drop(connection);
    }

    #[test]
    fn observed_client_timing_is_preserved_and_estimates_are_labelled() {
        let mut inner = default_inner();
        inner.stream_started_at = Some(Instant::now() - Duration::from_secs(10));
        let client = ClientMetricsRequest {
            recv_fps: 60.0,
            present_fps: 50.0,
            recv_bps: 1_500_000,
            frametime_ms_p95: Some(27.5),
            ..Default::default()
        };

        DaemonCore::update_client_kpis(&mut inner, &client);

        assert_eq!(inner.metrics.kpi.frametime_ms_p95, Some(27.5));
        assert!(!inner.metrics.kpi.e2e_latency_available);
        assert!(inner.metrics.frame_counts_estimated);
        assert!(inner.metrics.frame_in >= 600);
        assert!(inner.metrics.frame_out >= 500);
        assert_eq!(inner.metrics.bitrate_actual_bps, 12_000_000);
        assert!(!inner.metrics.bitrate_estimated);
    }

    #[tokio::test]
    async fn observed_zero_rates_are_not_replaced_by_configured_targets() {
        let core = streaming_core_ready().await;
        {
            let mut inner = core.inner.lock().await;
            inner.metrics.bitrate_actual_bps = 12_000_000;
            DaemonCore::update_client_kpis(&mut inner, &ClientMetricsRequest::default());
        }

        let metrics = core.metrics().await.metrics;
        assert_eq!(metrics.frame_in, 0);
        assert_eq!(metrics.frame_out, 0);
        assert!(metrics.frame_counts_estimated);
        assert_eq!(metrics.bitrate_actual_bps, 0);
        assert!(!metrics.bitrate_estimated);
        assert_eq!(metrics.kpi.frametime_ms_p95, None);
    }

    #[test]
    fn contains_subslice_matches_expected_markers() {
        assert!(contains_subslice(b"abcdef", b"cde"));
        assert!(!contains_subslice(b"abcdef", b"xyz"));
    }

    #[test]
    fn contains_subslice_rejects_empty_marker() {
        assert!(!contains_subslice(b"abcdef", b""));
    }

    /// Client metrics indicating high decode pressure (decode_p95 > 12 ms).
    fn high_pressure_client() -> ClientMetricsRequest {
        ClientMetricsRequest {
            decode_time_ms_p95: 15.0,
            render_time_ms_p95: 3.0,
            present_fps: 60.0,
            recv_fps: 60.0,
            ..Default::default()
        }
    }

    /// Client metrics that satisfy all low-pressure conditions.
    fn low_pressure_client() -> ClientMetricsRequest {
        // balanced_default fps = 60; target * 0.98 = 58.8
        ClientMetricsRequest {
            decode_time_ms_p95: 4.0,
            render_time_ms_p95: 2.0,
            present_fps: 60.0,
            recv_fps: 60.0,
            transport_queue_depth: 0,
            decode_queue_depth: 0,
            render_queue_depth: 0,
            too_late_frames: 0,
            ..Default::default()
        }
    }

    /// Build a DaemonCore whose inner state looks like it's been streaming
    /// for 10 seconds (satisfies can_adapt) with adaptation cooldown cleared.
    async fn streaming_core_ready() -> DaemonCore {
        let core = DaemonCore::new(PathBuf::from("/tmp/test-wbeam-b2"), 15000, 15001);
        {
            let mut inner = core.inner.lock().await;
            inner.state = STATE_STREAMING.to_string();
            inner.current_pid = Some(99999);
            // stream started 10 s ago – passes the 8 s warmup guard
            inner.stream_started_at = Some(Instant::now() - Duration::from_secs(10));
            inner.last_adaptation_at = None; // cooldown clear
            inner.adaptation_level = 0;
            inner.high_pressure_streak = 0;
            inner.low_pressure_streak = 0;
        }
        core
    }

    // ── is_high_pressure ────────────────────────────────────────────────────

    #[test]
    fn test_high_pressure_decode_p95() {
        let inner = default_inner();
        let client = ClientMetricsRequest {
            decode_time_ms_p95: 13.0, // > 12.0
            present_fps: 60.0,
            ..Default::default()
        };
        assert!(is_high_pressure(inner.active_config.fps, &client));
    }

    #[test]
    fn test_high_pressure_fps_drop() {
        let inner = default_inner(); // fps target = 60
        let client = ClientMetricsRequest {
            present_fps: 50.0, // < 60 * 0.90 = 54
            decode_time_ms_p95: 5.0,
            ..Default::default()
        };
        assert!(is_high_pressure(inner.active_config.fps, &client));
    }

    #[test]
    fn test_high_pressure_too_late_frames() {
        let inner = default_inner();
        let client = ClientMetricsRequest {
            too_late_frames: 1,
            present_fps: 60.0,
            decode_time_ms_p95: 5.0,
            ..Default::default()
        };
        assert!(is_high_pressure(inner.active_config.fps, &client));
    }

    #[test]
    fn test_not_high_pressure_healthy() {
        let inner = default_inner();
        let client = ClientMetricsRequest {
            decode_time_ms_p95: 8.0, // ≤ 12.0
            render_time_ms_p95: 5.0, // ≤ 7.0
            present_fps: 59.0,       // 59 >= 60 * 0.90 = 54
            ..Default::default()
        };
        assert!(!is_high_pressure(inner.active_config.fps, &client));
    }

    // ── is_low_pressure ─────────────────────────────────────────────────────

    #[test]
    fn test_low_pressure_all_healthy() {
        let inner = default_inner();
        assert!(is_low_pressure(
            inner.active_config.fps,
            &low_pressure_client()
        ));
    }

    #[test]
    fn test_low_pressure_blocked_by_decode_queue() {
        let inner = default_inner();
        let mut c = low_pressure_client();
        c.decode_queue_depth = 1;
        assert!(!is_low_pressure(inner.active_config.fps, &c));
    }

    #[test]
    fn test_low_pressure_blocked_by_fps() {
        let inner = default_inner(); // fps = 60, min = 58.8
        let mut c = low_pressure_client();
        c.present_fps = 58.0; // < 60 * 0.98 = 58.8
        assert!(!is_low_pressure(inner.active_config.fps, &c));
    }

    #[test]
    fn test_low_pressure_blocked_by_zero_decode() {
        // decode_time_ms_p95 must be > 0 for low_pressure to be true
        let inner = default_inner();
        let mut c = low_pressure_client();
        c.decode_time_ms_p95 = 0.0;
        assert!(!is_low_pressure(inner.active_config.fps, &c));
    }

    #[test]
    fn test_parse_effective_runtime_line_without_hashmap_parser() {
        let line = "[wbeam-effective] requested_encoder=nvenc264 resolved_backend=wayland_portal raw_format=NV12 size=1920 height=1080 fps=60 bitrate_kbps=12000 cursor_mode=embedded gop=8 intra_only=true stream_mode=ultra queue_max_buffers=6 queue_max_time_ms=10 appsink_max_buffers=3 appsink_drop=yes appsink_sync=off capture_backend=wayland_portal parse_mode=h264_au timeout_pull_ms=12 timeout_write_ms=34 timeout_disconnect=1 videorate_drop_only=false pipewire_keepalive_ms=250";
        let parsed = parse_effective_runtime_line(line, "runtime_refresh").expect("parsed");
        assert_eq!(parsed.requested_encoder, "nvenc264");
        assert_eq!(parsed.resolved_backend, "wayland_portal");
        assert_eq!(parsed.raw_format, "NV12");
        assert_eq!(parsed.size, "1920x1080");
        assert_eq!(parsed.fps, 60);
        assert_eq!(parsed.bitrate_kbps, 12000);
        assert_eq!(parsed.cursor_mode, "embedded");
        assert_eq!(parsed.gop, 8);
        assert!(parsed.intra_only);
        assert_eq!(parsed.stream_mode, "ultra");
        assert_eq!(parsed.queue_max_buffers, 6);
        assert_eq!(parsed.queue_max_time_ms, 10);
        assert_eq!(parsed.appsink_max_buffers, 3);
        assert!(parsed.appsink_drop);
        assert!(!parsed.appsink_sync);
        assert_eq!(parsed.capture_backend, "wayland_portal");
        assert_eq!(parsed.parse_mode, "h264_au");
        assert_eq!(parsed.timeout_pull_ms, 12);
        assert_eq!(parsed.timeout_write_ms, 34);
        assert!(parsed.timeout_disconnect);
        assert!(!parsed.videorate_drop_only);
        assert_eq!(parsed.pipewire_keepalive_ms, 250);
        assert_eq!(parsed.snapshot_unix_ms, 0);
        assert_eq!(parsed.snapshot_reason, "runtime_refresh");
    }

    #[test]
    fn test_detect_last_error_from_log_line_matches_case_insensitively() {
        assert_eq!(
            DaemonCore::detect_last_error_from_log_line(" ERROR: property 'foo' failed "),
            Some("ERROR: property 'foo' failed".to_string())
        );
        assert_eq!(
            DaemonCore::detect_last_error_from_log_line("all good"),
            None
        );
    }

    // ── adaptation state machine ─────────────────────────────────────────────

    #[tokio::test]
    async fn test_adaptation_degrade_after_streak() {
        let core = streaming_core_ready().await;
        // Two consecutive high-pressure samples should push level 0 → 1
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(inner.adaptation_level, 1, "level should degrade to 1");
    }

    #[tokio::test]
    async fn test_adaptation_single_high_no_degrade() {
        // Only one high-pressure sample (streak < HIGH_PRESSURE_STREAK_REQUIRED=2)
        let core = streaming_core_ready().await;
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(inner.adaptation_level, 0, "one sample should not degrade");
    }

    #[tokio::test]
    async fn test_adaptation_cooldown_blocks_rapid_degrade() {
        let core = streaming_core_ready().await;
        // First degrade: level 0 → 1
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        // Immediately after degrade, cooldown should block further degrade
        // (last_adaptation_at = Some(Instant::now()), delta < 4s)
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(
            inner.adaptation_level, 1,
            "cooldown should block second degrade"
        );
    }

    #[tokio::test]
    async fn test_adaptation_cooldown_cleared_allows_degrade() {
        let core = streaming_core_ready().await;
        // Simulate first degrade manually, then back-date last_adaptation_at
        {
            let mut inner = core.inner.lock().await;
            inner.adaptation_level = 1;
            // back-date cooldown beyond 4 seconds
            inner.last_adaptation_at = Some(Instant::now() - Duration::from_secs(5));
            inner.high_pressure_streak = 0;
        }
        // Two more high-pressure → level 1 → 2
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(
            inner.adaptation_level, 2,
            "back-dated cooldown should allow degrade 1→2"
        );
    }

    #[tokio::test]
    async fn test_adaptation_clamps_at_max() {
        let core = streaming_core_ready().await;
        // Drive to max (3) then try to go further
        {
            let mut inner = core.inner.lock().await;
            inner.adaptation_level = MAX_ADAPTATION_LEVEL;
            inner.last_adaptation_at = Some(Instant::now() - Duration::from_secs(5));
        }
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(
            inner.adaptation_level, MAX_ADAPTATION_LEVEL,
            "must not exceed MAX (3)"
        );
    }

    #[tokio::test]
    async fn test_adaptation_recover_after_low_pressure_streak() {
        // Start at level 1, send LOW_PRESSURE_STREAK_REQUIRED (8) low samples
        let core = streaming_core_ready().await;
        {
            let mut inner = core.inner.lock().await;
            inner.adaptation_level = 1;
            inner.last_adaptation_at = Some(Instant::now() - Duration::from_secs(5));
        }
        for _ in 0..domain::policy::LOW_PRESSURE_STREAK_REQUIRED {
            core.ingest_client_metrics(low_pressure_client())
                .await
                .expect("ingest");
        }
        let inner = core.inner.lock().await;
        assert_eq!(
            inner.adaptation_level, 0,
            "8 low-pressure samples should recover level 1→0"
        );
    }

    #[tokio::test]
    async fn test_adaptation_clamps_at_zero() {
        // Already at 0, send 8 low-pressure samples → stays 0
        let core = streaming_core_ready().await;
        {
            let mut inner = core.inner.lock().await;
            inner.adaptation_level = 0;
            inner.last_adaptation_at = Some(Instant::now() - Duration::from_secs(5));
        }
        for _ in 0..domain::policy::LOW_PRESSURE_STREAK_REQUIRED {
            core.ingest_client_metrics(low_pressure_client())
                .await
                .expect("ingest");
        }
        let inner = core.inner.lock().await;
        assert_eq!(inner.adaptation_level, 0, "cannot recover below 0");
    }

    #[tokio::test]
    async fn test_adaptation_hold_during_warmup() {
        // stream_started_at < 8s → can_adapt = false → level stays 0
        let core = DaemonCore::new(PathBuf::from("/tmp/test-wbeam-b2"), 15002, 15003);
        {
            let mut inner = core.inner.lock().await;
            inner.state = STATE_STREAMING.to_string();
            inner.current_pid = Some(99999);
            inner.stream_started_at = Some(Instant::now() - Duration::from_secs(3));
            // < 8s
        }
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        core.ingest_client_metrics(high_pressure_client())
            .await
            .expect("ingest");
        let inner = core.inner.lock().await;
        assert_eq!(
            inner.adaptation_level, 0,
            "warmup guard must block early adaptation"
        );
    }

    // ── telemetry (unit tests are in infra::telemetry) ─────────────────────
}

#[cfg(test)]
mod effective_runtime_log_location_tests {
    use super::resolve_effective_runtime_log_dir;
    use std::path::Path;

    #[test]
    fn source_checkout_retains_repo_runtime_snapshots() {
        let root = Path::new("/home/test/WBeam");
        assert_eq!(
            resolve_effective_runtime_log_dir(root, false, None, None),
            Some(root.join("logs/effective-runtime"))
        );
    }

    #[test]
    fn installed_runtime_snapshots_use_xdg_state_not_package_root() {
        let root = Path::new("/usr/share/wbeam");
        let home = std::env::temp_dir().join("wbeam-test-home");
        let state = home.join(".local/state");
        assert_eq!(
            resolve_effective_runtime_log_dir(
                root,
                true,
                Some(&state),
                Some(&home)
            ),
            Some(state.join("wbeam/logs/effective-runtime"))
        );
    }

    #[test]
    fn installed_runtime_snapshots_fall_back_to_home_for_bad_xdg() {
        let root = Path::new("/usr/share/wbeam");
        let home = std::env::temp_dir().join("wbeam-test-home");
        for xdg in [None, Some(Path::new("relative")), Some(Path::new(""))] {
            assert_eq!(
                resolve_effective_runtime_log_dir(
                    root,
                    true,
                    xdg,
                    Some(&home)
                ),
                Some(home.join(".local/state/wbeam/logs/effective-runtime"))
            );
        }
    }

    #[test]
    fn installed_runtime_snapshots_do_not_fall_back_to_read_only_root() {
        let root = Path::new("/usr/share/wbeam");
        assert_eq!(resolve_effective_runtime_log_dir(root, true, None, None), None);
        assert_eq!(
            resolve_effective_runtime_log_dir(root, true, None, Some(Path::new("relative/home"))),
            None
        );
    }
}
