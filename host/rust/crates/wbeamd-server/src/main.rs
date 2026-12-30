use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use clap::Parser;
use serde::Deserialize;
use tracing::{error, info, warn};
use tracing_appender::rolling::{InitError, RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use wbeamd_api::{
    ClientMetricsRequest, ClientMetricsResponse, ConfigPatch, StatusResponse, TuningStatusPatch,
};
use wbeamd_core::{CoreError, DaemonCore, StartOverrides};
#[cfg(windows)]
use wbeamd_core::infra::windows_profile::WindowsProfile;

mod server;
use server::kscreen_layout::{Arrange, Before, Kscreen};
use server::routes::build_router;
use server::runtime_utils::{
    core_error_response, default_daemon_root, fill_pseudorandom, shutdown_signal,
};
use server::session_registry::{SessionQuery, SessionRegistry};

#[cfg(all(test, unix))]
mod session_tests;

/// How long a lifecycle request waits before it answers with the current
/// status. The transition continues; the Android client gives up after 1.5 s.
const TRANSITION_RESPONSE_BUDGET: Duration = Duration::from_millis(1000);
/// How long KDE may take to show the display of a start.
const NEW_OUTPUT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Parser)]
#[command(name = "wbeamd-rust", about = "WayBeam host daemon in Rust")]
struct Args {
    #[cfg_attr(windows, arg(long, default_value_t = WindowsProfile::current().control_port()))]
    #[cfg_attr(not(windows), arg(long, default_value_t = 5001))]
    control_port: u16,
    // ADB reverse connects from Android to 127.0.0.1 on the host, so a
    // public listener is unnecessary for the supported USB workflow.
    #[arg(long, default_value = "127.0.0.1")]
    control_bind_address: IpAddr,
    // There is no authentication layer on /v1/start, /v1/stop or /v1/apply.
    // A non-loopback listener therefore requires deliberately opting in.
    #[arg(long, default_value_t = false)]
    allow_unauthenticated_lan_control: bool,
    #[cfg_attr(windows, arg(long, default_value_t = WindowsProfile::current().stream_port()))]
    #[cfg_attr(not(windows), arg(long, default_value_t = 5000))]
    stream_port: u16,
    #[arg(long)]
    lock_file: Option<PathBuf>,
    #[arg(long)]
    root: Option<PathBuf>,
    #[arg(long)]
    log_dir: Option<PathBuf>,
}

fn validate_control_bind_address(
    address: IpAddr,
    allow_unauthenticated_lan_control: bool,
) -> Result<IpAddr, &'static str> {
    if !address.is_loopback() && !allow_unauthenticated_lan_control {
        return Err(
            "Refusing to expose the unauthenticated control API beyond localhost. \
             For an explicitly trusted LAN only, pass both --control-bind-address IP \
             and --allow-unauthenticated-lan-control.",
        );
    }
    Ok(address)
}

#[cfg(windows)]
fn validate_windows_ports(args: &Args, profile: WindowsProfile) -> Result<(), &'static str> {
    match profile {
        WindowsProfile::Standard
            if [args.stream_port, args.control_port].iter().any(|port| (25000..=25999).contains(port)) =>
        {
            Err("Ports 25000–25999 are reserved for WayBeam Preview.")
        }
        WindowsProfile::Preview
            if args.stream_port != profile.stream_port()
                || args.control_port != profile.control_port()
                || !args.control_bind_address.is_loopback() =>
        {
            Err("Preview requires loopback control on 25001 and base video port 25000.")
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod control_bind_policy_tests {
    use super::{validate_control_bind_address, Args};
    use clap::Parser;
    use std::net::IpAddr;

    fn ip(raw: &str) -> IpAddr {
        raw.parse().expect("valid test IP")
    }

    #[test]
    fn cli_defaults_to_loopback_without_unsafe_lan_acknowledgement() {
        let args = Args::parse_from(["wbeamd-rust"]);
        assert_eq!(args.control_bind_address, ip("127.0.0.1"));
        assert!(!args.allow_unauthenticated_lan_control);
    }

    #[cfg(windows)]
    #[test]
    fn standard_and_preview_do_not_share_listener_ports() {
        use super::{validate_windows_ports, WindowsProfile};
        let profile = WindowsProfile::current();
        let mut args = Args::parse_from(["wbeamd-rust"]);
        assert_eq!((args.stream_port, args.control_port), (profile.stream_port(), profile.control_port()));
        assert!(validate_windows_ports(&args, profile).is_ok());
        args.stream_port = 25000;
        args.control_port = 25001;
        assert!(validate_windows_ports(&args, WindowsProfile::Standard).is_err());
        assert!(validate_windows_ports(&args, WindowsProfile::Preview).is_ok());
        args.control_bind_address = ip("0.0.0.0");
        assert!(validate_windows_ports(&args, WindowsProfile::Preview).is_err());
        args.control_bind_address = ip("127.0.0.1");
        args.control_port = 5001;
        assert!(validate_windows_ports(&args, WindowsProfile::Preview).is_err());
    }

    #[test]
    fn cli_rejects_invalid_ip_addresses() {
        let invalid = Args::try_parse_from([
            "wbeamd-rust",
            "--control-bind-address",
            "hostname-not-an-ip",
        ]);
        assert!(invalid.is_err());
    }

    #[test]
    fn ipv4_and_ipv6_loopback_are_safe_by_default() {
        assert_eq!(validate_control_bind_address(ip("127.0.0.1"), false), Ok(ip("127.0.0.1")));
        assert_eq!(validate_control_bind_address(ip("::1"), false), Ok(ip("::1")));
    }

    #[test]
    fn remote_ipv4_and_ipv6_require_explicit_acknowledgement() {
        for candidate in ["0.0.0.0", "192.168.1.10", "10.0.0.2", "::", "2001:db8::1"] {
            assert!(validate_control_bind_address(ip(candidate), false).is_err(), "{candidate}");
        }
    }

    #[test]
    fn non_loopback_is_allowed_only_after_explicit_opt_in() {
        assert_eq!(
            validate_control_bind_address(ip("0.0.0.0"), true),
            Ok(ip("0.0.0.0"))
        );
        assert_eq!(
            validate_control_bind_address(ip("192.168.1.10"), true),
            Ok(ip("192.168.1.10"))
        );
    }
}

// A packaged WayBeam root under /usr/share/wbeam is deliberately read-only.
// Resolve mutable daemon logs to the user's XDG state directory. Keep source
// builds and explicit --log-dir overrides backwards-compatible.
#[cfg(any(not(windows), test))]
fn resolve_daemon_log_dir(
    root: &Path,
    packaged: bool,
    requested: Option<PathBuf>,
    xdg_state_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(path) = requested {
        return Ok(path);
    }
    if !packaged {
        return Ok(root.join("host/rust/logs"));
    }
    if let Some(xdg) = xdg_state_home.filter(|path| path.is_absolute()) {
        return Ok(xdg.join("wbeam/logs"));
    }
    if let Some(user_home) = home.filter(|path| path.is_absolute()) {
        return Ok(user_home.join(".local/state/wbeam/logs"));
    }
    Err(
        "Cannot resolve writable daemon log location for installed WayBeam. \
         Set XDG_STATE_HOME or HOME to an absolute path, or pass --log-dir."
            .to_string(),
    )
}

#[cfg(test)]
mod daemon_log_dir_tests {
    use super::resolve_daemon_log_dir;
    use std::path::{Path, PathBuf};

    #[test]
    fn source_checkout_keeps_previous_relative_log_location() {
        let root = Path::new("/home/test/src/WBeam");
        assert_eq!(
            resolve_daemon_log_dir(root, false, None, None, None).unwrap(),
            root.join("host/rust/logs")
        );
    }

    #[test]
    fn installed_runtime_uses_xdg_state_not_read_only_package_root() {
        let root = Path::new("/usr/share/wbeam");
        let home = std::env::temp_dir().join("wbeam-test-home");
        let state = home.join(".local/state");
        assert_eq!(
            resolve_daemon_log_dir(
                root, true, None,
                Some(&state),
                Some(&home)
            ).unwrap(),
            state.join("wbeam/logs")
        );
    }

    #[test]
    fn installed_runtime_falls_back_to_home_when_xdg_is_missing_or_relative() {
        let root = Path::new("/usr/share/wbeam");
        let home = std::env::temp_dir().join("wbeam-test-home");
        for xdg in [None, Some(Path::new("relative/path"))] {
            assert_eq!(
                resolve_daemon_log_dir(root, true, None, xdg, Some(&home)).unwrap(),
                home.join(".local/state/wbeam/logs")
            );
        }
    }

    #[test]
    fn explicit_log_dir_takes_precedence_in_all_installation_modes() {
        let root = Path::new("/usr/share/wbeam");
        let requested = PathBuf::from("/mnt/approved/logs");
        assert_eq!(
            resolve_daemon_log_dir(root, true, Some(requested.clone()), None, None).unwrap(),
            requested
        );
    }

    #[test]
    fn installed_runtime_without_writable_state_home_fails_clearly() {
        let root = Path::new("/usr/share/wbeam");
        let error = resolve_daemon_log_dir(root, true, None, None, None).unwrap_err();
        assert!(error.contains("XDG_STATE_HOME"));
        assert!(error.contains("--log-dir"));
    }
}

/// One file a day, named `wbeamd-rust.log.DATE`, and no more than a week of them.
fn daemon_log_appender(log_dir: &Path) -> Result<RollingFileAppender, InitError> {
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("wbeamd-rust.log")
        .max_log_files(7)
        .build(log_dir)
}

#[cfg(test)]
mod daemon_log_appender_tests {
    use super::daemon_log_appender;
    use std::io::Write;

    #[test]
    fn a_week_of_logs_is_kept_under_the_known_names() {
        let dir = std::env::temp_dir().join(format!("wbeam-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for day in 1..=10 {
            std::fs::write(dir.join(format!("wbeamd-rust.log.2020-01-{day:02}")), "old").unwrap();
        }
        std::fs::write(dir.join("streamer.log"), "another program's").unwrap();

        writeln!(daemon_log_appender(&dir).unwrap(), "today").unwrap();

        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert!(names.contains(&"streamer.log".to_string()), "{names:?}");
        names.retain(|name| name.starts_with("wbeamd-rust.log."));
        assert_eq!(names.len(), 7, "{names:?}");
        let today = &names[6];
        assert_eq!(today.len(), "wbeamd-rust.log.2020-01-01".len(), "{today}");
        assert_eq!(std::fs::read_to_string(dir.join(today)).unwrap(), "today\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[derive(Clone)]
struct AppState {
    sessions: Arc<SessionRegistry>,
    kscreen: Arc<Kscreen>,
}

#[tokio::main]
async fn main() {
    #[cfg(windows)]
    let profile = WindowsProfile::from_env().unwrap_or_else(|message| {
        eprintln!("[wbeam] {message}");
        std::process::exit(2);
    });
    let args = Args::parse();
    #[cfg(windows)]
    if let Err(message) = validate_windows_ports(&args, profile) {
        eprintln!("[wbeam] {message}");
        std::process::exit(2);
    }

    // Fail before creating logs, taking the daemon lock or starting sessions.
    let bind_ip = match validate_control_bind_address(
        args.control_bind_address,
        args.allow_unauthenticated_lan_control,
    ) {
        Ok(ip) => ip,
        Err(message) => {
            eprintln!("[wbeam] {message} Requested: {}", args.control_bind_address);
            std::process::exit(2);
        }
    };

    let root = args.root.unwrap_or_else(default_daemon_root);
    #[cfg(windows)]
    let log_dir = args.log_dir.unwrap_or_else(|| wbeamd_core::windows_user_data_dir().join("logs"));
    #[cfg(not(windows))]
    let log_dir = {
        let state_home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        let user_home = std::env::var_os("HOME").map(PathBuf::from);
        match resolve_daemon_log_dir(
            &root,
            root.join("VERSION.txt").is_file(),
            args.log_dir,
            state_home.as_deref(),
            user_home.as_deref(),
        ) {
            Ok(path) => path,
            Err(message) => {
                eprintln!("[wbeam] {message}");
                std::process::exit(2);
            }
        }
    };

    if let Err(err) = std::fs::create_dir_all(&log_dir) {
        eprintln!(
            "failed to create log directory {}: {err}",
            log_dir.display()
        );
        std::process::exit(1);
    }

    let file_appender = match daemon_log_appender(&log_dir) {
        Ok(appender) => appender,
        Err(err) => {
            eprintln!("failed to write logs in {}: {err}", log_dir.display());
            std::process::exit(1);
        }
    };
    let (non_blocking, _guard) = tracing_appender::non_blocking(file_appender);

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse().unwrap()))
        .with_writer(non_blocking)
        .with_ansi(false)
        .init();

    let lock_path = args.lock_file.unwrap_or_else(|| {
        #[cfg(windows)]
        return wbeamd_core::windows_user_data_dir().join("wbeamd.lock");
        #[cfg(not(windows))]
        PathBuf::from("/tmp/wbeamd.lock")
    });
    #[cfg(windows)]
    if let Some(parent) = lock_path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            eprintln!("failed to create lock directory {}: {err}", parent.display());
            std::process::exit(1);
        }
    }
    let _lock_guard = match DaemonCore::acquire_lock(&lock_path) {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };

    let core = Arc::new(DaemonCore::new(
        root.clone(),
        args.stream_port,
        args.control_port,
    ));
    let sessions = Arc::new(SessionRegistry::new(
        root.clone(),
        args.stream_port,
        args.control_port,
        core.clone(),
    ));
    let app_state = AppState {
        sessions,
        kscreen: Arc::default(),
    };

    let app = build_router(app_state.clone());

    if !bind_ip.is_loopback() {
        eprintln!(
            "[wbeam] WARNING: unauthenticated, unencrypted control API exposed at {}; restrict access to a trusted LAN",
            bind_ip
        );
        warn!(
            bind_address = %bind_ip,
            "INSECURE LAN CONTROL: WayBeam HTTP start/stop/apply endpoints have no authentication or TLS; restrict access with a firewall and use only on a trusted network"
        );
    }
    let addr = SocketAddr::new(bind_ip, args.control_port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            error!(error = %err, "failed to bind control server");
            std::process::exit(1);
        }
    };

    info!(
        control_port = args.control_port,
        control_bind_address = %bind_ip,
        stream_port = args.stream_port,
        root = %root.display(),
        "wbeamd-rust started"
    );

    let shutdown_sessions = app_state.sessions.clone();
    let server =
        axum::serve(listener, app.into_make_service()).with_graceful_shutdown(async move {
            shutdown_signal().await;
            shutdown_sessions.stop_all().await;
        });

    if let Err(err) = server.await {
        error!(error = %err, "server terminated with error");
    }
}

async fn get_status(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    Json(pending_status(&state, &query, "IDLE").await)
}

async fn get_host_probe(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    Json(core.host_probe().await)
}

async fn get_health(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    Json(core.health().await)
}

async fn get_presets(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    Json(core.presets().await)
}

async fn get_metrics(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    let payload =
        serde_json::to_value(core.metrics().await).unwrap_or_else(|_| serde_json::json!({}));
    Json(payload)
}

#[derive(Debug, Deserialize)]
struct SpeedtestQuery {
    mb: Option<u32>,
}

async fn get_speedtest(Query(query): Query<SpeedtestQuery>) -> impl IntoResponse {
    let mb = query.mb.unwrap_or(64).clamp(1, 256);
    let total = (mb as usize) * 1024 * 1024;
    let mut payload = vec![0u8; total];
    fill_pseudorandom(&mut payload);
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        payload,
    )
}

async fn get_virtual_probe(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    Json(core.virtual_probe().await)
}

async fn get_virtual_doctor(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let serial = query.serial.as_deref();
    let core = state
        .sessions
        .resolve_core_readonly(serial, query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    Json(core.virtual_doctor().await)
}

/// Wait briefly for a transition that runs in its own task, so that neither a
/// slow adb nor an impatient client leaves it half done.
async fn within_response_budget<T: Send + 'static>(
    transition: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    let task = tokio::spawn(transition);
    match tokio::time::timeout(TRANSITION_RESPONSE_BUDGET, task).await {
        Ok(Ok(result)) => Some(result),
        Ok(Err(err)) => {
            error!(error = %err, "session transition task failed");
            None
        }
        Err(_) => None,
    }
}

/// Answer for a device that has no session: the usual shape, state IDLE.
async fn sessionless_status(state: &AppState, query: &SessionQuery) -> StatusResponse {
    let mut resp = state.sessions.default_core().status().await;
    resp.base.state = "IDLE".to_string();
    resp.base.effective_runtime_config = None;
    resp.base.run_id = 0;
    resp.base.last_error = String::new();
    resp.base.target_serial = query
        .serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(port) = query.stream_port.filter(|port| *port > 0) {
        resp.base.stream_port = port;
    }
    resp
}

/// Current status of the session the query names, for a transition that is
/// still running when the response is due.
async fn pending_status(
    state: &AppState,
    query: &SessionQuery,
    state_without_session: &str,
) -> StatusResponse {
    match state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await
    {
        Some(core) => core.status().await,
        None => {
            let mut resp = sessionless_status(state, query).await;
            resp.base.state = state_without_session.to_string();
            resp
        }
    }
}

async fn session_error_response(
    state: &AppState,
    query: &SessionQuery,
    err: CoreError,
) -> axum::response::Response {
    let core = state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await
        .unwrap_or_else(|| state.sessions.default_core());
    core_error_response(core, err).await
}

async fn post_start(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
    body: Option<Json<ConfigPatch>>,
) -> impl IntoResponse {
    let patch = body.map(|Json(v)| v).unwrap_or_default();
    let overrides = StartOverrides {
        display_mode: query.display_mode.clone(),
        capture_backend: query.capture_backend.clone(),
    };
    // Before a session is created or moved to another port.
    if let Err(err) = overrides.validate() {
        return session_error_response(&state, &query, err).await;
    }
    if names_no_device(&state, &query).await {
        return session_error_response(&state, &query, CoreError::NoDevice).await;
    }
    info!(
        serial = query.serial.as_deref().unwrap_or("default"),
        stream_port = query.stream_port.unwrap_or(0),
        display_mode = query.display_mode.as_deref().unwrap_or("-"),
        capture_backend = query.capture_backend.as_deref().unwrap_or("-"),
        size = patch.size.as_deref().unwrap_or("-"),
        "start requested"
    );

    let started = within_response_budget(start_session(
        state.clone(),
        query.clone(),
        patch,
        overrides,
    ))
    .await;
    match started {
        Some(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Some(Err((core, err))) => core_error_response(core, err).await,
        None => {
            let resp = pending_status(&state, &query, "STARTING").await;
            (StatusCode::OK, Json(resp)).into_response()
        }
    }
}

/// The app opened from its icon does not know which device it runs on. With no
/// session to continue, it would start one that the panel can't show or stop.
async fn names_no_device(state: &AppState, query: &SessionQuery) -> bool {
    let given = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
    if given(&query.serial) || given(&query.display_mode) || given(&query.capture_backend) {
        return false;
    }
    let found = state.sessions.find_session(None, query.stream_port).await;
    let default_core = state.sessions.default_core();
    found.is_none_or(|core| Arc::ptr_eq(&core, &default_core)) && !default_core.is_live().await
}

async fn start_session(
    state: AppState,
    query: SessionQuery,
    patch: ConfigPatch,
    overrides: StartOverrides,
) -> Result<StatusResponse, (Arc<DaemonCore>, CoreError)> {
    let serial = query.serial.as_deref();
    loop {
        let core = match state.sessions.resolve_core(serial, query.stream_port).await {
            Ok(core) => core,
            Err(error) => return Err((state.sessions.default_core(), error)),
        };
        let backend = match core.planned_capture_backend(&overrides).await {
            Ok(backend) => backend,
            Err(err) => {
                #[cfg(windows)]
                core.discard_failed_preview_start().await;
                return Err((core, err));
            }
        };
        let is_wayland_portal = backend == "wayland_portal";
        let is_evdi = backend == "evdi";
        let stopping = core.status().await.base.state == "STOPPING";
        let displays = if is_wayland_portal || is_evdi {
            state.kscreen.before_start().await
        } else {
            None
        };
        // Stopped, or replaced by a newer start, while it waited for its turn.
        if displays.is_some() && !stopping {
            let now = core.status().await;
            let stopped = core.is_closed() || now.base.state == "STOPPING";
            if stopped || !state.sessions.holds(&core).await {
                return Ok(now);
            }
        }
        let result = run_start_with_portal_gate(
            &state,
            &core,
            patch.clone(),
            overrides.clone(),
            is_wayland_portal,
        )
        .await;
        match result {
            Ok(resp) => {
                // Run layout configuration in background — don't block the HTTP response.
                tokio::spawn(async move {
                    post_start_output_layout(
                        &state,
                        query.serial.as_deref(),
                        displays,
                        is_wayland_portal,
                    )
                    .await;
                });
                return Ok(resp);
            }
            // A stop closed this session after the lookup; start a fresh one.
            Err(CoreError::SessionClosed) => state.sessions.forget_core(&core).await,
            Err(err) => {
                #[cfg(windows)]
                core.discard_failed_preview_start().await;
                return Err((core, err));
            }
        }
    }
}

async fn run_start_with_portal_gate(
    state: &AppState,
    core: &Arc<DaemonCore>,
    patch: ConfigPatch,
    overrides: StartOverrides,
    is_wayland_portal: bool,
) -> Result<StatusResponse, CoreError> {
    if is_wayland_portal {
        let _guard = state.sessions.portal_start_gate.lock().await;
        core.start_with(patch, overrides).await
    } else {
        core.start_with(patch, overrides).await
    }
}

/// Places the display that the start added. Changes nothing else.
async fn post_start_output_layout(
    state: &AppState,
    serial: Option<&str>,
    displays: Option<Before>,
    is_wayland_portal: bool,
) {
    let Some(displays) = displays else {
        return;
    };
    let arrange = if is_wayland_portal {
        if !wayland_portal_auto_layout_enabled() {
            return;
        }
        Arrange::Uncover
    } else if evdi_auto_mirror_enabled() {
        Arrange::Mirror
    } else {
        Arrange::Extend
    };
    let kscreen = &state.kscreen;
    let Some(output) = kscreen
        .wait_for_new_output(&displays.outputs, NEW_OUTPUT_WAIT)
        .await
    else {
        info!("no single new display appeared; the layout is left as it is");
        return;
    };
    let serial = serial.map(str::trim).filter(|serial| !serial.is_empty());
    if let Some(serial) = serial.filter(|_| is_wayland_portal) {
        state
            .sessions
            .map_wayland_output_for_serial(serial, &output)
            .await;
        info!(serial, output, "wayland portal output mapped for serial");
    }
    if let Err(err) = kscreen.arrange(&output, arrange).await {
        warn!(error = %err, output, "display auto-layout failed");
    }
}

async fn post_stop(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> impl IntoResponse {
    let Some(core) = state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await
    else {
        let resp = sessionless_status(&state, &query).await;
        return (StatusCode::OK, Json(resp)).into_response();
    };
    let sessions = state.sessions.clone();
    let stopping = core.clone();
    let stopped = within_response_budget(async move {
        // The default session lives as long as the daemon.
        if Arc::ptr_eq(&stopping, &sessions.default_core()) {
            return stopping.stop().await;
        }
        let result = stopping.close().await;
        sessions.forget_core(&stopping).await;
        result
    })
    .await;
    match stopped {
        Some(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Some(Err(err)) => core_error_response(core, err).await,
        None => (StatusCode::OK, Json(core.status().await)).into_response(),
    }
}

async fn post_apply(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
    body: Option<Json<ConfigPatch>>,
) -> impl IntoResponse {
    let patch = body.map(|Json(v)| v).unwrap_or_default();
    let core = state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await;
    if let Some(core) = core {
        let applying = core.clone();
        let session_patch = patch.clone();
        let applied =
            within_response_budget(async move { applying.apply(session_patch).await }).await;
        match applied {
            Some(Ok(resp)) => return (StatusCode::OK, Json(resp)).into_response(),
            Some(Err(CoreError::SessionClosed)) => {}
            Some(Err(err)) => return core_error_response(core, err).await,
            None => return (StatusCode::OK, Json(core.status().await)).into_response(),
        }
    }

    // Kept for the next start of the device instead of opening a session here.
    // Older versions of the app send their settings right before /start.
    match state.sessions.save_config_for_next_start(
        query.serial.as_deref(),
        query.stream_port,
        patch,
    ) {
        Ok(cfg) => {
            let mut resp = sessionless_status(&state, &query).await;
            resp.base.active_config = cfg;
            (StatusCode::OK, Json(resp)).into_response()
        }
        Err(err) => core_error_response(state.sessions.default_core(), err).await,
    }
}

async fn post_tuning(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
    body: Option<Json<TuningStatusPatch>>,
) -> impl IntoResponse {
    let patch = body.map(|Json(v)| v).unwrap_or_default();
    let resp = match state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await
    {
        Some(core) => core.update_tuning_status(patch).await,
        None => sessionless_status(&state, &query).await,
    };
    (StatusCode::OK, Json(resp)).into_response()
}

async fn post_client_metrics(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
    body: Option<Json<ClientMetricsRequest>>,
) -> impl IntoResponse {
    let payload = body.map(|Json(v)| v).unwrap_or_default();
    let Some(core) = state
        .sessions
        .find_session(query.serial.as_deref(), query.stream_port)
        .await
    else {
        // A report can arrive after its session was stopped. That is normal.
        let resp = ClientMetricsResponse {
            base: sessionless_status(&state, &query).await.base,
            ok: true,
            action: "ignored:no-session".to_string(),
        };
        return (StatusCode::OK, Json(resp)).into_response();
    };
    match core.ingest_client_metrics(payload).await {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err(err) => core_error_response(core, err).await,
    }
}

fn wayland_portal_auto_layout_enabled() -> bool {
    let raw = std::env::var("WBEAM_WAYLAND_PORTAL_AUTO_LAYOUT").unwrap_or_else(|_| "1".to_string());
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn evdi_auto_mirror_enabled() -> bool {
    let raw = std::env::var("WBEAM_EVDI_AUTO_MIRROR").unwrap_or_else(|_| "0".to_string());
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}
