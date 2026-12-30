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
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, watch, Mutex};
use tokio::time::sleep;
use tracing::{debug, info, warn};
use wbeamd_api::{
    ADAPTIVE_PROFILE, DEFAULT_PROFILE,
    validate_config_with_presets, ActiveConfig, BaseResponse, ClientMetricsRequest,
    ClientMetricsResponse, ConfigPatch, EffectiveRuntimeConfig, ErrorResponse, HealthResponse,
    HostProbeResponse, KpiSnapshot, MetricsResponse, MetricsSnapshot,
    StatusResponse, ValidationError,
};

pub mod domain;
pub mod infra;
mod launch;
mod lifecycle;
mod metrics;
mod reconnect;
mod settings;
mod status;
mod stream_output;
mod streamer;
#[cfg(windows)]
use infra::windows_profile::WindowsProfile;
#[cfg(windows)]
use wbeamd_api::VirtualDisplayProbeResponse;

pub use launch::{LaunchRequest, StartOverrides};
use lifecycle::StartReason;
use settings::{
    default_config_from_presets, load_wbeam_config,
    runtime_config_path_for_session, same_settings,
    wbeam_setting, wbeam_setting_u64,
};
#[cfg(not(windows))]
use settings::{prepare_restore_token_file, user_runtime_dir, user_state_dir};
use stream_output::is_periodic_status_line;
#[cfg(all(test, unix))]
use launch::{landscape_size, picture_dpi, playable_size, select_launch_size};
#[cfg(all(test, unix))]
use reconnect::device_gone;
#[cfg(test)]
use stream_output::parse_effective_runtime_line;

use domain::policy::{congestion, default_bitrate_kbps, parse_size, RateControl};
use domain::state::{
    STATE_ERROR, STATE_IDLE, STATE_RECONNECTING, STATE_STARTING, STATE_STOPPING, STATE_STREAMING,
};
use infra::process as proc;
use infra::{adb, config_store, display_backends, host_probe, monitors, telemetry};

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

// The release package mounts its root under /usr/lib/waybeam (read-only for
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

/// The server checks this before opening its log, lock or credentials. The
/// streamer reads these credentials from the same local Windows profile.
#[cfg(windows)]
pub fn windows_runtime_dir() -> Option<PathBuf> {
    windows_runtime_dir_for(
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(PathBuf::from),
        WindowsProfile::from_env().ok()?,
    )
}

#[cfg(windows)]
fn windows_runtime_dir_for(
    local: Option<PathBuf>,
    home: Option<PathBuf>,
    profile: WindowsProfile,
) -> Option<PathBuf> {
    use std::path::{Component, Prefix};

    let root = local.filter(|path| path.is_absolute())
        .or_else(|| home.map(|path| path.join("AppData/Local")))?;
    if !root.is_absolute()
        || !matches!(root.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let base = root.join("WayBeam");
    Some(match profile {
        WindowsProfile::Standard => base,
        WindowsProfile::Preview => base.join("Preview"),
    })
}

#[cfg(windows)]
pub fn windows_user_data_dir() -> PathBuf {
    windows_runtime_dir().expect("validate Windows runtime directory before starting the process")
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
    #[error("{0}")]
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
    display_runtime: Option<display_backends::RuntimeHandle>,
    #[cfg(windows)]
    touch_session_epoch_ms: Option<u128>,
    #[cfg(windows)]
    owns_session_key: bool,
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
    /// The data rate of an "Automatic" run.
    rate: Option<RateControl>,
    /// Takes new data rates to the streamer of the current run.
    rate_to_streamer: Option<mpsc::UnboundedSender<u32>>,
    /// When the streamer last measured a latency that was not acted on yet.
    latency_at: Option<Instant>,
    no_present_streak: u8,
    last_no_present_recovery_at: Option<Instant>,
    presets: BTreeMap<String, ActiveConfig>,
    launch: LaunchRequest,
    /// Last error the streamer of the current run reported.
    stream_error: Option<String>,
    /// Automatic restarts since the last user request or stable stream.
    auto_restarts: u32,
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
            active_config,
            effective_runtime_config: None,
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
            display_runtime: None,
            #[cfg(windows)]
            touch_session_epoch_ms: None,
            #[cfg(windows)]
            owns_session_key: false,
            pipe_reader_handles: Vec::new(),
            run_id: 0,
            telemetry_file: None, // P2.3
            suppress_auto_start_until: None,
            last_reverse_refresh_at: None,
            client_connected: false,
            last_device_check_at: None,
            device_missing_since: None,
            rate: None,
            rate_to_streamer: None,
            latency_at: None,
            no_present_streak: 0,
            last_no_present_recovery_at: None,
            presets,
            launch: LaunchRequest::default(),
            stream_error: None,
            auto_restarts: 0,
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
    }

    fn reset_recovery(&mut self) {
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
        self.metrics.adaptive_level = 0;
        self.latency_at = None;
    }

    /// Change the rate of the running stream, without a restart.
    fn send_rate(&mut self, kbps: u32) {
        self.active_config.bitrate_kbps = kbps;
        if let Some(effective) = self.effective_runtime_config.as_mut() {
            effective.bitrate_kbps = kbps;
        }
        if let Some(streamer) = &self.rate_to_streamer {
            let _ = streamer.send(kbps);
        }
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
    reconnect_backoff: Duration,
    stop_cooldown: Duration,
    start_timeout: Duration,
}

impl DaemonCore {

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

    #[cfg(windows)]
    pub async fn virtual_probe(&self) -> VirtualDisplayProbeResponse {
        let host_probe = self.host.get();
        let backend = host_probe.capture_mode_name().to_string();
        let probe = display_backends::windows::probe_virtual_monitor(&host_probe).await;

        VirtualDisplayProbeResponse {
            base: self.base_from_inner(&*self.inner.lock().await),
            ok: true,
            host_backend: backend,
            virtual_supported: probe.supported,
            resolver: probe.resolver,
            missing_deps: probe.missing_deps,
            install_hint: probe.hint,
        }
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
        let day = telemetry::utc_day(SystemTime::now());
        Some(base.join(format!("{serial}-{}-{day}.jsonl", self.stream_port)))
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
            telemetry::remove_week_old(parent, SystemTime::now(), |name| name.ends_with(".jsonl"));
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let Ok(mut file) = options.open(&path) else {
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
    fn windows_credentials_require_a_local_user_directory_and_separate_profiles() {
        let local = PathBuf::from(r"D:\Users\WayBeamTest\AppData\Local");
        let home = PathBuf::from(r"D:\Users\WayBeamTest");
        let standard = windows_runtime_dir_for(Some(local.clone()), None, WindowsProfile::Standard);
        assert_eq!(standard, Some(local.join("WayBeam")));
        let preview = windows_runtime_dir_for(None, Some(home), WindowsProfile::Preview);
        assert_eq!(preview, Some(local.join("WayBeam/Preview")));
        for invalid in [r"relative", r"\rooted", r"\\server\share", r"\\?\UNC\server\share"] {
            assert!(windows_runtime_dir_for(Some(invalid.into()), None, WindowsProfile::Preview).is_none());
        }
        assert!(windows_runtime_dir_for(None, None, WindowsProfile::Standard).is_none());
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

    /// A core whose inner state looks like a stream that runs for a while.
    async fn streaming_core_ready() -> DaemonCore {
        let core = DaemonCore::new(PathBuf::from("/tmp/test-wbeam-b2"), 15000, 15001);
        {
            let mut inner = core.inner.lock().await;
            inner.state = STATE_STREAMING.to_string();
            inner.current_pid = Some(99999);
            inner.stream_started_at = Some(Instant::now() - Duration::from_secs(10));
        }
        core
    }

    #[test]
    fn test_parse_effective_runtime_line_without_hashmap_parser() {
        let line = "[wbeam-effective] requested_encoder=nvenc264 resolved_backend=wayland_portal raw_format=NV12 size=1920 height=1080 fps=60 bitrate_kbps=12000 cursor_mode=embedded gop=8 stream_mode=ultra queue_max_buffers=6 queue_max_time_ms=10 appsink_max_buffers=3 appsink_drop=yes appsink_sync=off capture_backend=wayland_portal parse_mode=h264_au timeout_pull_ms=12 timeout_write_ms=34 timeout_disconnect=1 videorate_drop_only=false pipewire_keepalive_ms=250";
        let parsed = parse_effective_runtime_line(line, "runtime_refresh").expect("parsed");
        assert_eq!(parsed.requested_encoder, "nvenc264");
        assert_eq!(parsed.resolved_backend, "wayland_portal");
        assert_eq!(parsed.raw_format, "NV12");
        assert_eq!(parsed.size, "1920x1080");
        assert_eq!(parsed.fps, 60);
        assert_eq!(parsed.bitrate_kbps, 12000);
        assert_eq!(parsed.cursor_mode, "embedded");
        assert_eq!(parsed.gop, 8);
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
        let root = Path::new("/usr/lib/waybeam");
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
        let root = Path::new("/usr/lib/waybeam");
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
        let root = Path::new("/usr/lib/waybeam");
        assert_eq!(resolve_effective_runtime_log_dir(root, true, None, None), None);
        assert_eq!(
            resolve_effective_runtime_log_dir(root, true, None, Some(Path::new("relative/home"))),
            None
        );
    }
}
