//! What each endpoint may do to a session, driven through the real handlers
//! with a stub streamer and a stub adb.

use std::os::unix::fs::PermissionsExt;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use serde_json::{json, Value};

use super::*;

const CONTROL_PORT: u16 = 7001;
const BASE_STREAM_PORT: u16 = 7000;

/// Streams nothing: reports that it streams, records its arguments, waits.
const STUB_STREAMER: &str = r#"#!/bin/sh
args="$*"
while [ $# -gt 0 ]; do [ "$1" = "--port" ] && port="$2"; shift; done
echo "$args" >> "$(dirname "$0")/args-$port"
echo 'WBEAM_EVENT:{"event":"streaming_started","backend":"stub","port":0}'
# With a client, the session does not look for its device.
echo 'WBEAM_EVENT:{"event":"client_connected"}'
exec sleep 30
"#;

/// `adb -s <WxH>[-slow] shell wm size` reports that size, late when asked to.
const STUB_ADB: &str = r#"#!/bin/sh
case "$*" in
  *"wm size"*)
    case "$2" in *-slow) sleep 3;; esac
    echo "Physical size: ${2%-slow}";;
esac
"#;

fn stub_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("wbeam-server-tests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("streamer", STUB_STREAMER),
            ("adb", STUB_ADB),
            // Never touch the display layout of the machine running the tests.
            ("kscreen-doctor", "#!/bin/sh\nexit 1\n"),
            // Nor ask its desktop what it can do.
            ("busctl", "#!/bin/sh\nexit 1\n"),
            // Files from a device go here, not to the user's downloads.
            ("xdg-user-dir", "#!/bin/sh\necho \"$(dirname \"$0\")/downloads\"\n"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{path}", dir.display()));
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("XDG_STATE_HOME", dir.join("state"));
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
        std::env::set_var("WBEAM_RUST_STREAMER_BIN", dir.join("streamer"));
        dir
    })
}

pub(crate) fn new_state() -> AppState {
    let root = stub_dir().join("root");
    let core = Arc::new(DaemonCore::new(root.clone(), BASE_STREAM_PORT, CONTROL_PORT));
    AppState {
        sessions: Arc::new(SessionRegistry::new(
            root,
            BASE_STREAM_PORT,
            CONTROL_PORT,
            core,
        )),
        kscreen: Arc::default(),
        access: Arc::new(ApiAccess {
            token: "a".repeat(32),
            runtime_dir: stub_dir().clone(),
        }),
        usb: usb::new(),
    }
}

fn session(serial: &str, port: u16) -> SessionQuery {
    SessionQuery {
        serial: Some(serial.to_string()),
        stream_port: Some(port),
        ..Default::default()
    }
}

async fn read(response: impl IntoResponse) -> (StatusCode, Value) {
    let response = response.into_response();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn start(state: &AppState, query: SessionQuery, patch: Value) -> (StatusCode, Value) {
    let patch = serde_json::from_value(patch).unwrap();
    read(post_start(State(state.clone()), Query(query), Some(Json(patch))).await).await
}

async fn stop(state: &AppState, query: SessionQuery) -> (StatusCode, Value) {
    read(post_stop(State(state.clone()), Query(query)).await).await
}

async fn apply(state: &AppState, query: SessionQuery, patch: Value) -> (StatusCode, Value) {
    let patch = serde_json::from_value(patch).unwrap();
    read(post_apply(State(state.clone()), Query(query), Some(Json(patch))).await).await
}

async fn report(state: &AppState, query: SessionQuery) -> (StatusCode, Value) {
    let sample = ClientMetricsRequest {
        recv_fps: 60.0,
        present_fps: 60.0,
        ..Default::default()
    };
    read(post_client_metrics(State(state.clone()), Query(query), Some(Json(sample))).await).await
}

/// Registered session of `serial`, without any fallback by port.
async fn registered(state: &AppState, serial: &str) -> Option<Arc<DaemonCore>> {
    state
        .sessions
        .resolve_core_readonly(Some(serial), None)
        .await
}

async fn wait_for(state: &AppState, serial: &str, expected: &str) -> Value {
    // Generous: only a failing test waits this long, also on a busy machine.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let mut last = Value::Null;
        if let Some(core) = registered(state, serial).await {
            last = serde_json::to_value(core.health().await).unwrap();
            if last["state"] == expected {
                return last;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{serial} never reached {expected}: {last}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn launches(port: u16) -> Vec<String> {
    std::fs::read_to_string(stub_dir().join(format!("args-{port}")))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn reports_naming_another_port_leave_the_session_running() {
    let state = new_state();
    let (status, _) = start(&state, session("dev-a", 7101), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let before = wait_for(&state, "dev-a", "STREAMING").await;

    // The port baked into the Android build differs from the host's.
    let (status, metrics) = report(&state, session("dev-a", 7199)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metrics["run_id"], before["run_id"]);
    let (status, _) = apply(&state, session("dev-a", 7199), json!({})).await;
    assert_eq!(status, StatusCode::OK);

    let after = wait_for(&state, "dev-a", "STREAMING").await;
    assert_eq!(after["run_id"], before["run_id"]);
    assert_eq!(after["stream_port"], 7101);
    assert_eq!(launches(7101).len(), 1);
    stop(&state, session("dev-a", 7101)).await;
}

#[tokio::test]
async fn late_reports_do_not_bring_a_stopped_session_back() {
    let state = new_state();
    start(&state, session("dev-b", 7111), json!({})).await;
    wait_for(&state, "dev-b", "STREAMING").await;
    stop(&state, session("dev-b", 7111)).await;
    assert!(registered(&state, "dev-b").await.is_none());

    let (status, metrics) = report(&state, session("dev-b", 7111)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metrics["state"], "IDLE");
    assert!(registered(&state, "dev-b").await.is_none());
}

#[tokio::test]
async fn apply_without_a_session_is_kept_for_the_next_start() {
    let state = new_state();
    let (status, resp) = apply(&state, session("dev-c", 7121), json!({"fps": 37})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["state"], "IDLE");
    assert_eq!(resp["active_config"]["fps"], 37);
    assert!(registered(&state, "dev-c").await.is_none());

    let (status, resp) = apply(&state, session("dev-c", 7121), json!({"encoder": "vp9"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");

    // The Android app starts with an empty body right after /apply.
    start(&state, session("dev-c", 7121), json!({})).await;
    wait_for(&state, "dev-c", "STREAMING").await;
    assert!(launches(7121)[0].contains("--fps 37"));
    stop(&state, session("dev-c", 7121)).await;
}

#[tokio::test]
async fn a_report_with_an_unknown_serial_reaches_the_live_stream_on_its_port() {
    let state = new_state();
    let wireless = "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp";
    start(&state, session(wireless, 7131), json!({})).await;
    wait_for(&state, wireless, "STREAMING").await;

    report(&state, session("TESTPAD1", 7131)).await;
    let core = registered(&state, wireless).await.unwrap();
    assert!(core.metrics().await.metrics.latest_client_metrics.is_some());
    assert!(Arc::ptr_eq(&registered(&state, "TESTPAD1").await.unwrap(), &core));
    // A serial that only looks alike is another device.
    let (_, other) = report(&state, session("TESTPAD", 7131)).await;
    assert_eq!(other["action"], "ignored:no-session");

    stop(&state, session(wireless, 7131)).await;
    let (_, metrics) = report(&state, session("TESTPAD1", 7131)).await;
    assert_eq!(metrics["action"], "ignored:no-session");
}

#[tokio::test]
async fn the_app_cannot_start_a_stream_for_nobody() {
    let state = new_state();
    let from_the_icon = || SessionQuery { stream_port: Some(BASE_STREAM_PORT), ..Default::default() };
    let (status, resp) = start(&state, from_the_icon(), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["state"], "IDLE");

    // With one device in use, it continues with that one.
    start(&state, session("dev-n", 7191), json!({})).await;
    wait_for(&state, "dev-n", "STREAMING").await;
    let (status, resp) = start(&state, from_the_icon(), json!({})).await;
    assert_eq!((status, &resp["target_serial"]), (StatusCode::OK, &json!("dev-n")));
    stop(&state, session("dev-n", 7191)).await;
}

#[tokio::test]
async fn a_device_without_a_session_does_not_get_the_status_of_another() {
    let state = new_state();
    let unnamed = SessionQuery {
        display_mode: Some("duplicate".to_string()),
        ..Default::default()
    };
    start(&state, unnamed, json!({})).await;
    let default_core = state.sessions.default_core();
    assert!(default_core.is_live().await);

    let query = Query(session("dev-o", 7201));
    let (_, resp) = read(get_status(State(state.clone()), query).await).await;
    assert_eq!((&resp["state"], &resp["run_id"]), (&json!("IDLE"), &json!(0)));
    assert_eq!(resp["target_serial"], "dev-o");
    stop(&state, SessionQuery::default()).await;
}

#[tokio::test]
async fn start_without_a_backend_keeps_the_one_in_use() {
    let state = new_state();
    let evdi = SessionQuery {
        capture_backend: Some("wayland_portal".to_string()),
        ..session("dev-d", 7141)
    };
    start(&state, evdi, json!({})).await;
    wait_for(&state, "dev-d", "STREAMING").await;

    // What the Android app sends: no backend, no mode, then changed settings.
    start(&state, session("dev-d", 7141), json!({})).await;
    apply(&state, session("dev-d", 7141), json!({"fps": 41})).await;
    wait_for(&state, "dev-d", "STREAMING").await;

    let launches = launches(7141);
    assert_eq!(launches.len(), 2, "{launches:?}");
    for launch in &launches {
        assert!(launch.contains("--capture-backend wayland-portal"), "{launch}");
    }
    stop(&state, session("dev-d", 7141)).await;
}

#[tokio::test]
async fn moving_a_session_to_another_port_keeps_its_backend() {
    let state = new_state();
    let evdi = SessionQuery {
        capture_backend: Some("wayland_portal".to_string()),
        ..session("dev-e", 7151)
    };
    start(&state, evdi, json!({})).await;
    wait_for(&state, "dev-e", "STREAMING").await;

    start(&state, session("dev-e", 7152), json!({})).await;
    let health = wait_for(&state, "dev-e", "STREAMING").await;
    assert_eq!(health["stream_port"], 7152);
    let launch = &launches(7152)[0];
    assert!(launch.contains("--capture-backend wayland-portal"), "{launch}");
    stop(&state, session("dev-e", 7152)).await;
}

#[tokio::test]
async fn an_unknown_backend_is_refused_before_it_touches_a_session() {
    let state = new_state();
    let bogus = |port| SessionQuery {
        capture_backend: Some("foo".to_string()),
        ..session("dev-f", port)
    };
    let (status, resp) = start(&state, bogus(7161), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(resp["error"].as_str().unwrap().contains("'foo'"), "{resp}");
    assert!(registered(&state, "dev-f").await.is_none());

    start(&state, session("dev-f", 7161), json!({})).await;
    let before = wait_for(&state, "dev-f", "STREAMING").await;
    let (status, _) = start(&state, bogus(7162), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let after = wait_for(&state, "dev-f", "STREAMING").await;
    assert_eq!(after["run_id"], before["run_id"]);
    stop(&state, session("dev-f", 7161)).await;
}

#[tokio::test]
async fn a_slow_adb_neither_delays_the_answer_nor_loses_the_start() {
    let state = new_state();
    let serial = "1600x2560-slow";
    let virtual_monitor = SessionQuery {
        display_mode: Some("virtual_monitor".to_string()),
        ..session(serial, 7171)
    };
    let asked_at = Instant::now();
    let (status, resp) = start(&state, virtual_monitor, json!({})).await;
    // adb takes 3 s here.
    assert!(asked_at.elapsed() < Duration::from_millis(2500));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["state"], "STARTING");

    wait_for(&state, serial, "STREAMING").await;
    assert!(launches(7171)[0].contains("--size 2560x1600"));
    stop(&state, session(serial, 7171)).await;
}

#[tokio::test]
async fn a_client_that_hangs_up_does_not_cut_a_restart_in_half() {
    let state = new_state();
    start(&state, session("dev-g", 7181), json!({})).await;
    let before = wait_for(&state, "dev-g", "STREAMING").await;

    // Killing the old streamer takes 300 ms; the client leaves earlier.
    let request = apply(&state, session("dev-g", 7181), json!({"fps": 43}));
    assert!(tokio::time::timeout(Duration::from_millis(100), request)
        .await
        .is_err());

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let health = wait_for(&state, "dev-g", "STREAMING").await;
        if health["run_id"] != before["run_id"] {
            assert_eq!(health["stream_process_alive"], true);
            break;
        }
        assert!(Instant::now() < deadline, "restart was lost: {health}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(launches(7181).last().unwrap().contains("--fps 43"));
    stop(&state, session("dev-g", 7181)).await;
}

#[tokio::test]
async fn a_start_that_loses_the_race_with_stop_gets_a_registered_session() {
    let state = new_state();
    start(&state, session("dev-h", 7191), json!({})).await;
    wait_for(&state, "dev-h", "STREAMING").await;
    // A stop closed the session but has not removed it from the registry yet.
    let closed = registered(&state, "dev-h").await.unwrap();
    closed.close().await.unwrap();

    let (status, _) = start(&state, session("dev-h", 7191), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    wait_for(&state, "dev-h", "STREAMING").await;
    let current = registered(&state, "dev-h").await.unwrap();
    assert!(!Arc::ptr_eq(&current, &closed));
    stop(&state, session("dev-h", 7191)).await;
    assert!(registered(&state, "dev-h").await.is_none());
}

#[tokio::test]
async fn a_second_device_asking_for_a_busy_port_gets_its_own() {
    let state = new_state();
    start(&state, session("dev-p", 7301), json!({})).await;
    let before = wait_for(&state, "dev-p", "STREAMING").await;

    let (status, resp) = start(&state, session("dev-q", 7301), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let health = wait_for(&state, "dev-q", "STREAMING").await;
    assert_ne!(health["stream_port"], 7301);
    assert_ne!(health["stream_port"], CONTROL_PORT);
    // The answer names the port that is really used.
    assert_eq!(resp["stream_port"], health["stream_port"]);

    let first = registered(&state, "dev-p").await.unwrap();
    let second = registered(&state, "dev-q").await.unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    let after = wait_for(&state, "dev-p", "STREAMING").await;
    assert_eq!(
        (&after["run_id"], &after["stream_port"]),
        (&before["run_id"], &json!(7301))
    );
    stop(&state, session("dev-p", 7301)).await;
    stop(&state, SessionQuery { stream_port: None, ..session("dev-q", 0) }).await;
}

#[tokio::test]
async fn a_dead_session_of_another_device_gives_up_its_port() {
    let state = new_state();
    start(&state, session("dev-r", 7311), json!({})).await;
    wait_for(&state, "dev-r", "STREAMING").await;
    let dead = registered(&state, "dev-r").await.unwrap();
    dead.stop().await.unwrap();

    let (status, resp) = start(&state, session("dev-s", 7311), json!({})).await;
    assert_eq!((status, &resp["stream_port"]), (StatusCode::OK, &json!(7311)));
    wait_for(&state, "dev-s", "STREAMING").await;
    let current = registered(&state, "dev-s").await.unwrap();
    assert!(!Arc::ptr_eq(&current, &dead));
    assert!(registered(&state, "dev-r").await.is_none());
    assert!(matches!(
        dead.start(Default::default()).await,
        Err(CoreError::SessionClosed)
    ));
    stop(&state, session("dev-s", 7311)).await;
}

#[tokio::test]
async fn a_session_started_without_a_port_never_takes_one_in_use() {
    let state = new_state();
    let second_port = BASE_STREAM_PORT + 3;
    start(&state, session("dev-t", second_port), json!({})).await;
    wait_for(&state, "dev-t", "STREAMING").await;

    let without_port = SessionQuery {
        stream_port: None,
        ..session("dev-u", 0)
    };
    start(&state, without_port, json!({})).await;
    let health = wait_for(&state, "dev-u", "STREAMING").await;
    assert_eq!(health["stream_port"], BASE_STREAM_PORT + 2);
    stop(&state, session("dev-t", second_port)).await;
    stop(&state, session("dev-u", BASE_STREAM_PORT + 2)).await;
}

#[tokio::test]
async fn a_device_takes_over_the_session_on_its_port_that_has_no_device() {
    let state = new_state();
    let unnamed = SessionQuery {
        serial: None,
        display_mode: Some("duplicate".to_string()),
        ..session("", 7321)
    };
    start(&state, unnamed, json!({})).await;
    let by_port = state.sessions.resolve_core(None, Some(7321)).await.unwrap();

    start(&state, session("dev-v", 7321), json!({})).await;
    let current = registered(&state, "dev-v").await.unwrap();
    assert!(Arc::ptr_eq(&current, &by_port));
    stop(&state, session("dev-v", 7321)).await;
}

#[tokio::test]
async fn a_session_that_closed_by_itself_is_forgotten() {
    let state = new_state();
    start(&state, session("dev-w", 7331), json!({})).await;
    wait_for(&state, "dev-w", "STREAMING").await;
    // What the watchdog does when the device is gone; the registry is not told.
    registered(&state, "dev-w").await.unwrap().close().await.unwrap();

    assert!(registered(&state, "dev-w").await.is_none());
    let query = Query(session("dev-w", 7331));
    let (_, resp) = read(get_status(State(state.clone()), query).await).await;
    assert_eq!((&resp["state"], &resp["run_id"]), (&json!("IDLE"), &json!(0)));
}

#[tokio::test]
async fn an_old_port_never_leads_to_another_devices_stream() {
    let state = new_state();
    start(&state, session("dev-x", 7341), json!({})).await;
    let before = wait_for(&state, "dev-x", "STREAMING").await;
    // The app remembers a port that by now serves another tablet.
    let stale = || session("dev-y", 7341);

    let (status, resp) = read(get_status(State(state.clone()), Query(stale())).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&resp["state"], &resp["run_id"], &resp["target_serial"]),
        (&json!("IDLE"), &json!(0), &json!("dev-y"))
    );
    let (_, metrics) = report(&state, stale()).await;
    assert_eq!(metrics["action"], "ignored:no-session");
    // What health and metrics are read from.
    let seen = state.sessions.resolve_core_readonly(Some("dev-y"), Some(7341)).await;
    assert!(seen.is_none());
    let (status, _) = stop(&state, stale()).await;
    assert_eq!(status, StatusCode::OK);

    let after = wait_for(&state, "dev-x", "STREAMING").await;
    assert_eq!(after["run_id"], before["run_id"]);
    let first = registered(&state, "dev-x").await.unwrap();
    assert!(first.metrics().await.metrics.latest_client_metrics.is_none());
    stop(&state, session("dev-x", 7341)).await;
}

#[tokio::test]
async fn a_stream_of_no_device_is_still_found_by_its_port() {
    let state = new_state();
    let unnamed = SessionQuery {
        serial: None,
        display_mode: Some("duplicate".to_string()),
        ..session("", 7351)
    };
    start(&state, unnamed, json!({})).await;
    let by_port = state.sessions.resolve_core(None, Some(7351)).await.unwrap();

    let found = state.sessions.find_session(Some("dev-z"), Some(7351)).await;
    assert!(found.is_some_and(|core| Arc::ptr_eq(&core, &by_port)));
    let seen = state.sessions.resolve_core_readonly(Some("dev-z"), Some(7351)).await;
    assert!(seen.is_some_and(|core| Arc::ptr_eq(&core, &by_port)));
    by_port.close().await.unwrap();
}

/// The two names that one tablet has over Wi-Fi.
fn wireless_names(device: &str) -> [String; 2] {
    ["", " (2)"].map(|copy| format!("adb-{device}-aB3dE9{copy}._adb-tls-connect._tcp"))
}

#[tokio::test]
async fn a_stream_is_found_under_the_other_name_of_its_device() {
    let state = new_state();
    let [before, after] = wireless_names("TESTPADfound");
    start(&state, session(&before, 7361), json!({})).await;
    wait_for(&state, &before, "STREAMING").await;

    // The panel may ask for another port, or for none.
    let query = Query(session(&after, 7369));
    let (_, resp) = read(get_status(State(state.clone()), query).await).await;
    assert_eq!(
        (&resp["state"], &resp["target_serial"], &resp["stream_port"]),
        (&json!("STREAMING"), &json!(before), &json!(7361))
    );
    let core = registered(&state, &before).await.unwrap();
    assert!(Arc::ptr_eq(&registered(&state, &after).await.unwrap(), &core));

    stop(&state, session(&after, 7369)).await;
    assert!(core.is_closed());
}

#[tokio::test]
async fn a_start_under_a_new_name_replaces_the_stream_of_the_device() {
    for (device, first_port, next_port) in [("TESTPADsame", 7371, 7371), ("TESTPADmoved", 7381, 7389)] {
        let state = new_state();
        let [before, after] = wireless_names(device);
        start(&state, session(&before, first_port), json!({})).await;
        wait_for(&state, &before, "STREAMING").await;
        let old = registered(&state, &before).await.unwrap();

        start(&state, session(&after, next_port), json!({})).await;
        wait_for(&state, &after, "STREAMING").await;
        assert!(old.is_closed(), "two streams for one device");
        let new = registered(&state, &after).await.unwrap();
        assert!(Arc::ptr_eq(&registered(&state, &before).await.unwrap(), &new));
        stop(&state, session(&after, next_port)).await;
    }
}

/// A KDE whose displays are the laptop's and one for every streamer that was
/// launched on one of `ports`.
fn on_kde(name: &str, ports: [u16; 2]) -> AppState {
    let dir = stub_dir();
    let script = dir.join(format!("kscreen-{name}"));
    let output = |name: &str| {
        format!(
            r#"{{"id":1,"name":"{name}","enabled":true,"connected":true,"pos":{{"x":0,"y":0}},"size":{{"width":1920,"height":1080}}}}"#
        )
    };
    let mut body = format!(
        "[ \"$1\" = \"-j\" ] || exit 0\nprintf '{{\"outputs\":[%s' '{}'\n",
        output("eDP-1")
    );
    for port in ports {
        body.push_str(&format!(
            "[ -e '{}/args-{port}' ] && printf ',%s' '{}'\n",
            dir.display(),
            output(&format!("DVI-I-{port}"))
        ));
    }
    body.push_str("printf ']}'\n");
    std::fs::write(&script, body).unwrap();
    let mut state = new_state();
    // Through sh: a file written a moment ago may not start by itself.
    state.kscreen = Arc::new(Kscreen::running(vec!["sh".into(), script.into()]));
    state
}

#[tokio::test]
async fn two_starts_at_once_each_get_their_own_display() {
    let state = on_kde("pair", [7401, 7402]);
    let both = [("TESTPADfirst", 7401), ("TESTPADsecond", 7402)];
    tokio::join!(
        start(&state, session(both[0].0, both[0].1), json!({})),
        start(&state, session(both[1].0, both[1].1), json!({})),
    );
    let expected: HashMap<String, String> = both
        .iter()
        .map(|(serial, port)| (serial.to_string(), format!("DVI-I-{port}")))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(15);
    while *state.sessions.portal_output_by_serial.lock().await != expected {
        let mapped = state.sessions.portal_output_by_serial.lock().await.clone();
        assert!(Instant::now() < deadline, "{mapped:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for (serial, port) in both {
        stop(&state, session(serial, port)).await;
    }
}

#[tokio::test]
async fn a_stop_while_a_start_waits_for_its_turn_wins() {
    let state = on_kde("stopped", [7411, 7412]);
    let turn = state.kscreen.before_start().await.unwrap();
    // The answer does not wait for the turn.
    let asked = Instant::now();
    let (status, _) = start(&state, session("TESTPADqueued", 7411), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(asked.elapsed() < Duration::from_secs(3));
    // Long enough for a streamer that was started after all to say so.
    tokio::time::sleep(Duration::from_millis(500)).await;
    stop(&state, session("TESTPADqueued", 7411)).await;
    drop(turn);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(launches(7411), Vec::<String>::new());
    assert!(registered(&state, "TESTPADqueued").await.is_none());
}

#[tokio::test]
async fn two_starts_at_once_on_a_busy_port_make_one_session() {
    let state = new_state();
    start(&state, session("dev-busy", 7421), json!({})).await;
    wait_for(&state, "dev-busy", "STREAMING").await;

    let paused = state.sessions.paused().await;
    let session_for_start = || async {
        state.sessions.resolve_core(Some("dev-twice"), Some(7421)).await.unwrap()
    };
    // Both wait for the maps, so they go through every step side by side.
    let (first, second, ()) =
        tokio::join!(session_for_start(), session_for_start(), async { drop(paused) });
    assert!(Arc::ptr_eq(&first, &second));
    let busy = registered(&state, "dev-busy").await.unwrap();
    assert!(!Arc::ptr_eq(&first, &busy) && busy.is_live().await);
    stop(&state, session("dev-busy", 7421)).await;
}

#[tokio::test]
async fn two_starts_at_once_on_different_ports_leave_one_session() {
    let state = new_state();
    let paused = state.sessions.paused().await;
    let sessions = &state.sessions;
    let on_port = |port| async move {
        sessions.resolve_core(Some("dev-torn"), Some(port)).await.unwrap()
    };
    let (first, second, ()) = tokio::join!(on_port(7431), on_port(7432), async { drop(paused) });
    let current = registered(&state, "dev-torn").await.unwrap();
    for core in [first, second] {
        assert!(Arc::ptr_eq(&core, &current) != core.is_closed());
    }
}

#[tokio::test]
async fn a_start_that_waits_for_its_turn_does_not_undo_a_stop_in_progress() {
    let state = on_kde("torn-down", [7441, 7442]);
    let query = session("TESTPADtorn", 7441);
    start(&state, query.clone(), json!({})).await;
    wait_for(&state, "TESTPADtorn", "STREAMING").await;
    let started = launches(7441).len();

    let turn = loop {
        // The first start keeps it until it has found its display.
        match tokio::time::timeout(Duration::from_secs(20), state.kscreen.before_start()).await {
            Ok(Some(turn)) => break turn,
            other => panic!("no turn: {}", other.is_ok()),
        }
    };
    start(&state, query, json!({"bitrate_kbps": 5000})).await;
    // A stop closes the session first and takes it out of the list afterwards.
    let core = registered(&state, "TESTPADtorn").await.unwrap();
    core.close().await.unwrap();
    drop(turn);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(launches(7441).len(), started);
}

/// What the API answers to a request with `key`: the status code and the body.
async fn ask(address: SocketAddr, method: &str, target: &str, key: &str) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let authorization = match key {
        "" => String::new(),
        key => format!("Authorization: Bearer {key}\r\n"),
    };
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: {address}\r\n{authorization}\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let code = response.split(' ').nth(1).unwrap().parse().unwrap();
    let body = response.split_once("\r\n\r\n").unwrap().1;
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_request_needs_the_daemons_token_or_the_key_of_its_own_session() {
    let state = new_state();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = build_router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let token = "a".repeat(32);
    let key = "0123456789abcdef0123456789abcdef";
    // hex(HMAC-SHA256(key, "api")), the first half: what the app sends.
    let device = "a4347c0fdf6d7f40c40232dee0f36ae1";
    std::fs::write(
        stub_dir().join("wbeam-session-7501"),
        format!("display_id=1\nkey={key}\ntouch=0\n"),
    )
    .unwrap();
    start(&state, session("dev-key", 7501), json!({})).await;
    start(&state, session("dev-other", 7511), json!({})).await;
    wait_for(&state, "dev-key", "STREAMING").await;
    wait_for(&state, "dev-other", "STREAMING").await;

    // Without a key, only the daemon says that it runs.
    let (code, health) = ask(address, "GET", "/v1/health", "").await;
    assert_eq!(code, 200);
    let mut fields: Vec<&String> = health.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["build_revision", "ok", "service"]);
    for (method, target) in [
        ("GET", "/status?serial=dev-key&stream_port=7501"),
        ("GET", "/v1/metrics"),
        ("POST", "/v1/stop?serial=dev-key&stream_port=7501"),
        ("POST", "/start?serial=dev-key&stream_port=7501"),
        ("GET", "/no-such-route"),
    ] {
        for wrong in ["", "b".repeat(32).as_str()] {
            let (code, body) = ask(address, method, target, wrong).await;
            assert_eq!(code, 401, "{method} {target}");
            assert!(body["error"].is_string(), "{body}");
        }
    }
    let (code, status) = ask(address, "GET", "/v1/status?serial=dev-key", &token).await;
    assert_eq!((code, &status["state"]), (200, &json!("STREAMING")));

    // The device reads and stops its own stream, and nothing else.
    for (method, target, expected) in [
        ("GET", "/v1/status?serial=dev-key&stream_port=7501", 200),
        ("POST", "/v1/client-metrics?serial=dev-key&stream_port=7501", 200),
        ("GET", "/v1/status", 401),
        ("GET", "/v1/status?serial=dev-key", 401),
        ("GET", "/v1/metrics?serial=dev-key&stream_port=7501", 401),
        ("POST", "/v1/start?serial=dev-key&stream_port=7501", 401),
        ("POST", "/v1/apply?serial=dev-key&stream_port=7501", 401),
        ("GET", "/v1/status?serial=dev-other&stream_port=7501", 401),
        ("POST", "/v1/stop?serial=dev-other&stream_port=7501", 401),
        ("POST", "/v1/stop?serial=dev-key&stream_port=7511", 401),
        ("POST", "/v1/stop?serial=dev-key&stream_port=7501", 200),
    ] {
        // The key itself opens nothing here.
        assert_eq!(ask(address, method, target, key).await.0, 401, "{method} {target}");
        let (code, _) = ask(address, method, target, device).await;
        assert_eq!(code, expected, "{method} {target}");
    }
    assert!(registered(&state, "dev-key").await.is_none());
    // The file with the key is still there, its session is not.
    for (method, target) in [
        ("GET", "/v1/status?serial=dev-key&stream_port=7501"),
        ("POST", "/v1/client-metrics?serial=dev-key&stream_port=7501"),
        ("POST", "/v1/stop?serial=dev-key&stream_port=7501"),
    ] {
        assert_eq!(ask(address, method, target, device).await.0, 401, "{method} {target}");
    }
    let other = registered(&state, "dev-other").await.unwrap();
    assert!(other.is_live().await);
    stop(&state, session("dev-other", 7511)).await;
}

#[test]
fn every_start_of_the_daemon_has_a_token_of_its_own_in_a_private_file() {
    let dir = stub_dir().join("api-header");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("wbeam-api-header");
    let mut lines = Vec::new();
    for _ in 0..2 {
        let access = ApiAccess::create(dir.clone()).unwrap();
        let line = std::fs::read_to_string(&file).unwrap();
        assert_eq!(line, format!("Authorization: Bearer {}\n", access.token));
        assert_eq!(access.token.len(), 32);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        lines.push(line);
    }
    assert_ne!(lines[0], lines[1]);
}

#[tokio::test]
async fn a_device_sends_files_only_when_allowed_and_only_whole_ones_arrive() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let state = new_state();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = build_router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let key = "00112233445566778899aabbccddeeff";
    let session_file = |port: u16, clipboard: u8| {
        std::fs::write(
            stub_dir().join(format!("wbeam-session-{port}")),
            format!("key={key}\nclipboard={clipboard}\n"),
        )
        .unwrap();
    };
    session_file(7601, 1);
    session_file(7611, 0);
    for port in [7601, 7611] {
        let serial = format!("dev-files-{port}");
        start(&state, session(&serial, port), json!({})).await;
        wait_for(&state, &serial, "STREAMING").await;
    }

    // The request for `length` bytes, of which `body` are sent before the end.
    let send = |port: u16, key: &'static str, length: u64, body: &'static str| async move {
        let request = format!(
            "POST /v1/files?serial=dev-files-{port}&stream_port={port}&name=..%2Fnote.txt HTTP/1.1\r\n\
             Host: {address}\r\nAuthorization: Bearer {key}\r\n\
             Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        // Ending the sending side is how a body breaks off. Only then: the
        // server drops a connection that closes before its answer.
        let declared_more = length > body.len() as u64 && !body.is_empty();
        if declared_more {
            stream.shutdown().await.unwrap();
        }
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response).await;
        response
    };
    // What the app sends for this key.
    let key: &'static str = "dbe1375568caf4e28bce5dc482d57efc";
    let downloads = stub_dir().join("downloads");

    let answer = send(7601, key, 5, "hello").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with(r#"{"name":"note.txt"}"#), "{answer}");
    assert_eq!(std::fs::read_to_string(downloads.join("note.txt")).unwrap(), "hello");

    assert!(send(7611, key, 5, "hello").await.starts_with("HTTP/1.1 403"));
    let other = "4c680a4774def2158465eb1e1b1c5610";
    assert!(send(7601, other, 5, "hello").await.starts_with("HTTP/1.1 401"));
    assert!(send(7601, key, 3_000_000_000, "").await.starts_with("HTTP/1.1 413"));
    // Broken off in the middle.
    send(7601, key, 100, "only the start").await;
    let names = || -> Vec<String> {
        std::fs::read_dir(&downloads)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while names() != ["note.txt"] {
        assert!(Instant::now() < deadline, "{:?}", names());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The key of a stopped stream brings no file.
    stop(&state, session("dev-files-7601", 7601)).await;
    assert!(send(7601, key, 5, "hello").await.starts_with("HTTP/1.1 401"));
    assert_eq!(names(), ["note.txt"]);
    stop(&state, session("dev-files-7611", 7611)).await;
}

#[tokio::test]
async fn a_device_without_debugging_has_its_session_until_the_stream_stops() {
    let state = new_state();
    let serial = "usb:TESTPAD1";
    let file = stub_dir().join("wbeam-session-7310");
    std::fs::write(file, format!("key={}\ntouch=1\n", "0".repeat(32))).unwrap();
    let (status, _) = start(&state, session(serial, 7310), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    wait_for(&state, serial, "STREAMING").await;
    usb::sweep(&state).await;
    assert_eq!(state.usb.sessions(), [serial]);
    stop(&state, session(serial, 7310)).await;
    usb::sweep(&state).await;
    assert!(state.usb.sessions().is_empty());
}
