//! Start, stop and restart of one session, with a stub streamer and a stub adb.

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::OnceLock;

use super::host_probe::{
    DefaultHostBackendResolver, DesktopFlavor, HostFacts, HostOs, HostProbe, KnownHost, SessionKind,
};
use super::infra::cable;
use super::*;

const STARTED: &str = r#"echo 'WBEAM_EVENT:{"event":"streaming_started"}'"#;
const STREAMS: &str = "exec sleep 30";
const CONTROL_PORT: u16 = 5901;

fn gnome_wayland() -> HostFacts {
    HostFacts {
        os: HostOs::Linux,
        session: SessionKind::Wayland,
        desktop: DesktopFlavor::Gnome,
        is_remote: false,
        display: None,
        wayland_display: None,
        gnome_display: false,
        kde_display: false,
        sway_display: false,
    }
}

fn test_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("wbeam-core-tests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // `adb -s <WxH>[-slow|-limited] shell wm size` reports that size. The
        // decoder of a limited device stops at 2560x1440. `adb devices` lists
        // the files in `devices`, unless `adb-fails` or `adb-hangs` is there.
        std::fs::create_dir(dir.join("devices")).unwrap();
        write_script(
            &dir.join("adb"),
            "dir=$(dirname \"$0\")\n\
             case \"$*\" in\n\
             devices)\n\
             [ -e \"$dir/adb-hangs\" ] && exec sleep 30\n\
             [ -e \"$dir/adb-fails\" ] && exit 1\n\
             echo 'List of devices attached'\n\
             cat \"$dir\"/devices/* 2>/dev/null\n\
             true;; # a device unplugged while this lists is no failure\n\
             *' reverse '*) echo \"$*\" >> \"$dir/reverses\"\n\
             case \"$2\" in *-hangs) exec sleep 120;; esac;;\n\
             *'adb-'*'wm size'*)\n\
             [ -e \"$dir/devices/$2\" ] || exit 1\n\
             printf 'Physical size: 1440x900\\nPhysical density: 320\\n';;\n\
             *getprop*ro.product.model*) echo 'Testpad 11';;\n\
             *'wm size'*)\n\
             case \"$2\" in *-slow) sleep 3;; esac\n\
             printf 'Physical size: %s\\nPhysical density: 320\\n' \"${2%%-*}\";;\n\
             *-limited*media.player*) printf '%s\\n' \"Media type 'video/avc':\" \\\n\
             'Decoder \"d\" supports' 'string size-range = \"64x64-2560x1440\"';; esac",
        );
        let path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{path}", dir.display()));
        // Keep session configs and telemetry out of the user's directories.
        for name in [
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            std::fs::create_dir(dir.join(name)).unwrap();
            std::env::set_var(name, dir.join(name));
        }
        dir
    })
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Session {
    core: DaemonCore,
    dir: PathBuf,
}

impl Session {
    /// `body` is what the stub streamer does; `$runs` is the number of this run.
    fn new(name: &str, serial: &str, body: &str) -> Self {
        let session = Self::build(name, Some(serial), body);
        session.plug(serial, "device");
        session
    }

    fn build(name: &str, serial: Option<&str>, body: &str) -> Self {
        Self::on(gnome_wayland(), name, serial, body)
    }

    fn on(host: HostFacts, name: &str, serial: Option<&str>, body: &str) -> Self {
        static PORT: AtomicU16 = AtomicU16::new(17_000);
        let dir = test_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        write_script(
            &dir.join("streamer"),
            &format!(
                "cd \"$(dirname \"$0\")\"\n\
                 echo \"$*\" >> launches\n\
                 echo $$ >> pids\n\
                 runs=$(wc -l < launches)\n\
                 {body}"
            ),
        );
        let settings = HashMap::from([(
            "WBEAM_RUST_STREAMER_BIN".to_string(),
            dir.join("streamer").display().to_string(),
        )]);
        let core = DaemonCore::with_environment(
            dir.clone(),
            PORT.fetch_add(1, Ordering::Relaxed),
            CONTROL_PORT,
            Some(format!("test-{name}-{}", std::process::id())),
            serial.map(str::to_string),
            settings,
            KnownHost::fixed(HostProbe::from_facts(&host, &DefaultHostBackendResolver)),
            Duration::from_millis(10),
        );
        Self { core, dir }
    }

    /// What `adb devices` says about `serial`.
    fn plug(&self, serial: &str, state: &str) {
        let line = format!("{serial}\t{state}\n");
        std::fs::write(test_dir().join("devices").join(serial), line).unwrap();
    }

    fn unplug(&self, serial: &str) {
        std::fs::remove_file(test_dir().join("devices").join(serial)).unwrap();
    }

    /// Start a stream and wait for it.
    async fn stream(&self) {
        self.start(ConfigPatch::default()).await;
        self.wait(1, STATE_STREAMING).await;
    }

    /// Check on the device as if `seconds` from a moment far ahead had passed,
    /// which also keeps the watchdog's own checks out of the way.
    async fn check_at(&self, far: Instant, seconds: u64) {
        self.core.check_device(far + Duration::from_secs(seconds)).await;
    }

    async fn event(&self, event: &str) {
        let run_id = self.core.inner.lock().await.run_id;
        let line = format!("WBEAM_EVENT:{{\"event\":\"{event}\"}}");
        self.core.on_stream_output(run_id, &line).await;
    }

    async fn start(&self, patch: ConfigPatch) -> StatusResponse {
        self.core.start(patch).await.unwrap()
    }

    async fn start_virtual(&self, patch: ConfigPatch) -> StatusResponse {
        let overrides = StartOverrides {
            display_mode: Some("virtual_monitor".to_string()),
            ..Default::default()
        };
        self.core.start_with(patch, overrides).await.unwrap()
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn launched_sizes(&self) -> Vec<String> {
        self.lines("launches")
            .iter()
            .map(|args| {
                let mut args = args.split(' ').skip_while(|arg| *arg != "--size");
                args.nth(1).unwrap().to_string()
            })
            .collect()
    }

    fn running_streamers(&self) -> usize {
        self.lines("pids")
            .iter()
            .filter(|pid| {
                // A killed child may stay a zombie until its wait task ran.
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|stat| !stat.contains(") Z "))
            })
            .count()
    }

    /// Wait for `launches` starts of the streamer and for `state` after them.
    async fn wait(&self, launches: usize, state: &str) -> StatusResponse {
        // Generous: only a failing test waits this long, also on a busy machine.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = self.core.status().await;
            let launched = self.lines("launches").len();
            if launched >= launches && status.base.state == state {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "expected {launches} launches and {state}, got {launched} and {status:?}"
            );
            sleep(Duration::from_millis(10)).await;
        }
    }
}

fn size(size: &str) -> ConfigPatch {
    ConfigPatch {
        size: Some(size.to_string()),
        ..Default::default()
    }
}

fn fps(fps: u32) -> ConfigPatch {
    ConfigPatch {
        fps: Some(fps),
        ..Default::default()
    }
}

#[test]
fn sizes_become_landscape_and_even() {
    assert_eq!(landscape_size("1600x2560").as_deref(), Some("2560x1600"));
    assert_eq!(landscape_size("2560x1600").as_deref(), Some("2560x1600"));
    assert_eq!(landscape_size("1079x2401").as_deref(), Some("2400x1078"));
    assert_eq!(landscape_size("auto"), None);
    assert_eq!(landscape_size("0x0"), None);
}

#[test]
fn launch_size_prefers_the_named_size_then_the_device() {
    let pick = |explicit, detected, virtual_mode| {
        select_launch_size("1920x1080", explicit, detected, virtual_mode, true)
    };
    assert_eq!(pick(Some("1280x800"), Some("1600x2560"), true), "1280x800");
    assert_eq!(pick(None, Some("1600x2560"), true), "2560x1600");
    assert_eq!(pick(None, None, true), "1920x1080");
    // Mirroring an existing screen does not follow the device.
    assert_eq!(pick(None, Some("1600x2560"), false), "1920x1080");
}

#[test]
fn a_size_shrinks_to_what_the_device_plays() {
    let limit = |width, height, blocks| {
        adb::DecoderLimit { width, height, block: (16, 16), blocks, turns: false }
    };
    let tablet = limit(2560, 1440, 14400);
    assert_eq!(playable_size("2560x1600", tablet), "2304x1440");
    assert_eq!(playable_size("2560x1440", tablet), "2560x1440");
    assert_eq!(playable_size("1920x1080", tablet), "1920x1080");
    assert_eq!(playable_size("3840x2160", tablet), "2560x1440");
    // The number of blocks can be the tighter limit. A block that the picture
    // fills only partly counts too: 1820x1136 has 114 times 71.
    let square = limit(4096, 4096, 8160);
    assert_eq!(playable_size("2560x1600", square), "1820x1136");
    assert_eq!(playable_size("1920x1080", square), "1920x1080");
    assert_eq!(playable_size("1080x1920", square), "1080x1920");
    assert_eq!(playable_size("2560x1600", limit(4096, 4096, 0)), "2560x1600");
    // An upright picture, on a decoder that takes it turned and on one that doesn't.
    let turning = adb::DecoderLimit { turns: true, ..tablet };
    assert_eq!(playable_size("1440x2560", turning), "1440x2560");
    assert_eq!(playable_size("1600x2560", turning), "1440x2304");
    assert_eq!(playable_size("2560x1600", turning), "2304x1440");
    assert_eq!(playable_size("1440x2560", tablet), "810x1440");
    assert_eq!(playable_size("auto", tablet), "auto");
    assert_eq!(playable_size("0x0", tablet), "0x0");
}

#[test]
fn the_picture_gets_the_density_of_the_device() {
    let dpi = |size: &str, dpi| {
        picture_dpi(size, &adb::DeviceScreen { size: "1600x2560".to_string(), dpi })
    };
    assert_eq!(dpi("2560x1600", Some(320)), Some(320));
    assert_eq!(dpi("2304x1440", Some(320)), Some(288));
    // Bars above and below: the width decides.
    assert_eq!(dpi("1920x1080", Some(320)), Some(240));
    assert_eq!(dpi("160x100", Some(320)), Some(30));
    assert_eq!(dpi("2560x1600", None), None);
    assert_eq!(dpi("auto", Some(320)), None);
}

#[tokio::test]
async fn a_size_that_the_device_cannot_play_is_never_launched() {
    let session = Session::new("unplayable", "1600x2560-limited", &format!("{STARTED}\n{STREAMS}"));
    session.start_virtual(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    session.core.stop().await.unwrap();
    // Also when the caller names it.
    session.start_virtual(size("2560x1600")).await;
    session.wait(2, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["2304x1440"; 2]);
    assert!(session.lines("launches").iter().all(|args| args.contains(" --dpi 288")));
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_virtual_monitor_matches_the_device_in_landscape() {
    let session = Session::new("detected", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    session.start_virtual(ConfigPatch::default()).await;
    let status = session.wait(1, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["2560x1600"]);
    assert_eq!(
        status.base.effective_runtime_config.unwrap().size,
        "2560x1600"
    );
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_named_size_survives_restarts_until_the_session_stops() {
    let body = format!("{STARTED}\n[ $runs = 1 ] && {{ sleep 0.1; exit 1; }}\n{STREAMS}");
    let session = Session::new("explicit", "1600x2560", &body);
    session.start_virtual(size("1280x800")).await;
    // Restarted by itself after the crash, then by /apply, then asked again by
    // the app, which never names a size.
    session.wait(2, STATE_STREAMING).await;
    session.core.apply(fps(48)).await.unwrap();
    session.wait(3, STATE_STREAMING).await;
    let status = session.start(ConfigPatch::default()).await;
    assert_eq!(
        status.base.effective_runtime_config.unwrap().size,
        "1280x800"
    );
    assert_eq!(session.launched_sizes(), ["1280x800"; 3]);

    session.core.stop().await.unwrap();
    session.start_virtual(ConfigPatch::default()).await;
    session.wait(4, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes()[3], "2560x1600");
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn naming_the_configured_size_still_changes_a_stream_that_matched_the_device() {
    let session = Session::new("renamed", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    let configured = session.core.status().await.base.active_config.size;
    session.start_virtual(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    session.start_virtual(size(&configured)).await;
    session.wait(2, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["2560x1600", configured.as_str()]);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_named_portrait_size_is_turned_before_it_is_clamped() {
    let session = Session::new("portrait", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    let status = session.start_virtual(size("1080x2400")).await;
    assert_eq!(status.base.active_config.size, "2400x1080");
    session.wait(1, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["2400x1080"]);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_crash_loop_ends_in_error_with_the_real_reason() {
    let body = format!("{STARTED}\necho '[gst-error] encoder exploded' >&2\nexit 1");
    let session = Session::new("crash-loop", "1600x2560", &body);
    session.start(ConfigPatch::default()).await;
    let status = session.wait(1 + MAX_AUTO_RESTARTS as usize, STATE_ERROR).await;
    assert!(
        status.base.last_error.contains("encoder exploded"),
        "{}",
        status.base.last_error
    );
    sleep(Duration::from_millis(500)).await;
    assert_eq!(
        session.lines("launches").len(),
        1 + MAX_AUTO_RESTARTS as usize
    );
    assert_eq!(session.core.status().await.base.state, STATE_ERROR);
}

#[tokio::test]
async fn a_restart_that_never_streams_is_retried_up_to_the_same_limit() {
    let body = format!("[ $runs -gt 1 ] && {{ echo 'Error: no device' >&2; exit 1; }}\n{STARTED}\nsleep 0.1\nexit 1");
    let session = Session::new("dead-restart", "1600x2560", &body);
    session.start(ConfigPatch::default()).await;
    let status = session.wait(1 + MAX_AUTO_RESTARTS as usize, STATE_ERROR).await;
    assert!(
        status.base.last_error.contains("no device"),
        "{}",
        status.base.last_error
    );
}

#[tokio::test]
async fn restart_delay_grows_and_a_stable_stream_resets_it() {
    let mut core = Session::new("backoff", "1600x2560", "exit 1").core;
    core.reconnect_backoff = Duration::from_secs(1);
    let mut inner = core.inner.lock().await;
    let brief = Some(Duration::from_secs(2));
    let delays: Vec<_> = (0..MAX_AUTO_RESTARTS + 1)
        .map(|_| core.plan_auto_restart(&mut inner, brief))
        .collect();
    let seconds = |n| Some(Duration::from_secs(n));
    assert_eq!(
        delays,
        [seconds(1), seconds(2), seconds(4), seconds(8), seconds(16), None]
    );
    assert_eq!(inner.state, STATE_ERROR);
    assert_eq!(
        core.plan_auto_restart(&mut inner, Some(STABLE_STREAM)),
        seconds(1)
    );
    assert_eq!(inner.state, STATE_RECONNECTING);
}

#[tokio::test]
async fn a_stop_cancels_a_pending_automatic_restart() {
    let body = format!("{STARTED}\nsleep 0.1\nexit 1");
    let mut session = Session::new("stop-backoff", "1600x2560", &body);
    session.core.reconnect_backoff = Duration::from_millis(400);
    session.start(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    // The supervisor task holds its own copy of the core with a 10 ms backoff,
    // so plan the restart here, where the stop can come first.
    let (run_id, ticket) = {
        let mut inner = session.core.inner.lock().await;
        inner.state = STATE_RECONNECTING.to_string();
        (inner.run_id, session.core.stop_ticket())
    };
    session.core.stop().await.unwrap();
    let launches = session.lines("launches").len();
    session
        .core
        .restart_run(run_id, StartReason::AutoReconnect, ticket)
        .await;
    assert_eq!(session.lines("launches").len(), launches);
    assert_eq!(session.core.status().await.base.state, STATE_IDLE);
}

#[tokio::test]
async fn an_apply_right_after_a_start_reaches_the_streamer() {
    let session = Session::new("early-apply", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    session.start(fps(30)).await;
    session.core.apply(fps(31)).await.unwrap();
    session.core.apply(fps(32)).await.unwrap();
    // A streamer replaced at once may not get as far as recording its launch.
    let status = session.wait(1, STATE_STREAMING).await;
    assert_eq!(status.base.active_config.fps, 32);
    let launches = session.lines("launches");
    assert!(
        launches.last().unwrap().contains("--fps 32"),
        "{launches:?}"
    );
    assert_eq!(session.running_streamers(), 1);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn overlapping_requests_never_leave_an_orphan_streamer() {
    let session = Session::new("overlap", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    let requests: Vec<_> = (30..36)
        .map(|rate| {
            let core = session.core.clone();
            tokio::spawn(async move {
                if rate % 2 == 0 {
                    core.start(fps(rate)).await.unwrap();
                } else {
                    core.apply(fps(rate)).await.unwrap();
                }
            })
        })
        .collect();
    for request in requests {
        request.await.unwrap();
    }
    session.wait(1, STATE_STREAMING).await;
    assert_eq!(session.running_streamers(), 1);

    let applying = tokio::spawn({
        let core = session.core.clone();
        async move { core.apply(fps(50)).await }
    });
    sleep(Duration::from_millis(100)).await;
    session.core.stop().await.unwrap();
    applying.await.unwrap().unwrap();
    assert_eq!(session.core.status().await.base.state, STATE_IDLE);
    assert_eq!(session.running_streamers(), 0);
}

#[tokio::test]
async fn a_stop_does_not_wait_for_a_slow_device() {
    let session = Session::new(
        "slow-stop",
        "1600x2560-slow",
        &format!("{STARTED}\n{STREAMS}"),
    );
    let starting = tokio::spawn({
        let core = session.core.clone();
        async move {
            let overrides = StartOverrides {
                display_mode: Some("virtual_monitor".to_string()),
                ..Default::default()
            };
            core.start_with(ConfigPatch::default(), overrides).await
        }
    });
    sleep(Duration::from_millis(100)).await;
    assert_eq!(session.core.status().await.base.state, STATE_STARTING);

    let asked_at = Instant::now();
    session.core.stop().await.unwrap();
    assert!(asked_at.elapsed() < Duration::from_secs(2));
    starting.await.unwrap().unwrap();
    assert_eq!(session.core.status().await.base.state, STATE_IDLE);
    assert!(session.lines("launches").is_empty());
}

#[tokio::test]
async fn a_streamer_spawned_for_an_old_run_is_killed() {
    let session = Session::new("stale-run", "1600x2560", &format!("{STARTED}\n{STREAMS}"));
    {
        let mut inner = session.core.inner.lock().await;
        inner.state = STATE_STARTING.to_string();
        inner.run_id = 2;
    }
    let mut command = Command::new(session.dir.join("streamer"));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let result = session.core.spawn_stream_child(1, command).await;
    assert!(matches!(result, Err(CoreError::StartCancelled)));
    assert_eq!(session.core.inner.lock().await.current_pid, None);
    assert_eq!(session.running_streamers(), 0);
}

#[tokio::test]
async fn a_new_run_starts_without_the_measurements_of_the_last_one() {
    let session = Session::new("fresh-metrics", "1600x2560", STREAMS);
    {
        let mut inner = session.core.inner.lock().await;
        inner.metrics.transport_runtime.seq = 900;
        inner.metrics.latest_client_metrics = Some(ClientMetricsRequest::default());
        inner.metrics.kpi.present_fps = 60.0;
        inner.metrics.frame_in = 900;
        inner.metrics.frame_out = 890;
        inner.metrics.drops = 10;
    }
    session.start(ConfigPatch::default()).await;
    // A last report of the previous run arrives while the new one starts.
    let late = ClientMetricsRequest {
        present_fps: 60.0,
        ..Default::default()
    };
    let response = session
        .core
        .ingest_client_metrics(late.clone())
        .await
        .unwrap();
    assert_eq!(response.action, "ignored:not-streaming");

    let metrics = session.core.metrics().await.metrics;
    assert_eq!(metrics.transport_runtime.seq, 0);
    assert!(metrics.latest_client_metrics.is_none());
    assert_eq!(metrics.kpi.present_fps, 0.0);
    assert_eq!((metrics.frame_in, metrics.frame_out, metrics.drops), (0, 0, 0));

    let run_id = session.core.inner.lock().await.run_id;
    session
        .core
        .on_stream_output(run_id, "WBEAM_EVENT:{\"event\":\"streaming_started\"}")
        .await;
    session.core.ingest_client_metrics(late).await.unwrap();
    let metrics = session.core.metrics().await.metrics;
    assert!(metrics.latest_client_metrics.is_some());
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_failed_start_shows_the_streamers_own_sentence_until_stop() {
    let body = "echo '[gst] negotiation failed' >&2\n\
                echo 'Error: The camera is on fire.' >&2\n\
                echo 'cleanup failed' >&2\nexit 1";
    let session = Session::new("sentence", "1600x2560", body);
    session.start(ConfigPatch::default()).await;
    let status = session.wait(1, STATE_IDLE).await;
    assert_eq!(
        status.base.last_error,
        "stream start aborted (code=1): The camera is on fire."
    );
    let stopped = session.core.stop().await.unwrap();
    assert_eq!(stopped.base.last_error, "");
}

#[tokio::test]
async fn a_start_without_a_picture_says_how_long_it_waited() {
    let body = "trap 'echo cleanup failed >&2; exit 3' TERM\nwhile :; do sleep 0.05; done";
    let mut session = Session::new("no-picture", "1600x2560", body);
    session.core.start_timeout = Duration::from_secs(1);
    session.start(ConfigPatch::default()).await;
    while session.lines("pids").is_empty() {
        sleep(Duration::from_millis(10)).await;
    }
    sleep(Duration::from_millis(1_200)).await;
    session.core.watchdog_tick().await;
    let status = session.wait(1, STATE_IDLE).await;
    assert_eq!(
        status.base.last_error,
        "stream start aborted (code=3): No picture arrived within 1 seconds."
    );
}

#[tokio::test]
async fn a_running_stream_has_no_error() {
    let body = format!(
        "{STARTED}\n\
         echo 'WBEAM_EVENT:{{\"event\":\"client_disconnected\",\"reason\":\"Broken pipe\"}}'\n\
         echo 'optional probe failed'\n{STREAMS}"
    );
    let session = Session::new("no-error", "1600x2560", &body);
    session.start(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    while session.core.inner.lock().await.stream_error.is_none() {
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(session.core.status().await.base.last_error, "");

    // A device that cannot keep up changes the metrics, not the error.
    {
        let mut inner = session.core.inner.lock().await;
        let long_ago = Instant::now() - Duration::from_secs(120);
        inner.run_started_at = Some(long_ago);
        inner.stream_started_at = Some(long_ago);
    }
    let struggling = ClientMetricsRequest {
        recv_bps: 1_000_000,
        recv_fps: 60.0,
        decode_fps: 20.0,
        present_fps: 10.0,
        decode_queue_depth: 8,
        render_queue_depth: 8,
        transport_queue_depth: 8,
        ..Default::default()
    };
    for _ in 0..20 {
        session
            .core
            .ingest_client_metrics(struggling.clone())
            .await
            .unwrap();
    }
    let metrics = session.core.metrics().await;
    assert!(metrics.metrics.adaptive_events > 0);
    assert_ne!(metrics.metrics.adaptive_reason, "");
    assert_eq!(metrics.base.last_error, "");

    // Neither do a decoder without output and the restart that follows.
    let blank = ClientMetricsRequest {
        decode_fps: 0.0,
        present_fps: 0.0,
        ..struggling
    };
    for _ in 0..10 {
        let response = session
            .core
            .ingest_client_metrics(blank.clone())
            .await
            .unwrap();
        assert_eq!(response.base.last_error, "");
    }
    session.core.stop().await.unwrap();
}

/// A streamer that keeps what it is told on its stdin.
fn listening_stub() -> String {
    format!("{STARTED}\nwhile read line; do echo \"$line\" >> heard; done\n{STREAMS}")
}

/// An "Automatic" start of a 1920x1200 picture at 60 fps.
fn automatic() -> ConfigPatch {
    ConfigPatch {
        profile: Some("adaptive".to_string()),
        size: Some("1920x1200".to_string()),
        ..Default::default()
    }
}

impl Session {
    /// As if the stream ran for a while: the rate moves only then.
    async fn settle(&self) {
        self.core.inner.lock().await.stream_started_at = Some(Instant::now() - Duration::from_secs(10));
    }

    async fn report_queued(&self, frames: u32) {
        let report = ClientMetricsRequest {
            recv_fps: 60.0,
            present_fps: 60.0,
            transport_queue_depth: frames,
            ..Default::default()
        };
        self.core.ingest_client_metrics(report).await.unwrap();
    }

    async fn says(&self, event: &str) {
        let run_id = self.core.inner.lock().await.run_id;
        let line = format!("WBEAM_EVENT:{event}");
        self.core.on_stream_output(run_id, &line).await;
    }

    /// The lines that the streamer got after `attached`, which ties it to the
    /// service and so has to come first.
    async fn heard(&self, lines: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.lines("heard").len() <= lines {
            assert!(Instant::now() < deadline, "{:?}", self.lines("heard"));
            sleep(Duration::from_millis(5)).await;
        }
        let mut heard = self.lines("heard");
        assert_eq!(heard.remove(0), "attached");
        heard
    }
}

#[tokio::test]
async fn automatic_follows_what_gets_through_without_a_restart() {
    let session = Session::new("live-rate", "TESTPAD-rate", &listening_stub());
    session.start(automatic()).await;
    session.wait(1, STATE_STREAMING).await;
    assert!(session.lines("launches")[0].contains("--bitrate-kbps 27648 "));
    session.settle().await;

    for _ in 0..3 {
        session.report_queued(3).await;
    }
    assert_eq!(session.heard(1).await, ["bitrate 19353"]);
    let metrics = session.core.metrics().await;
    assert_eq!(metrics.base.active_config.bitrate_kbps, 19_353);
    assert_eq!(
        (metrics.metrics.adaptive_level, metrics.metrics.adaptive_action.as_str()),
        (3, "degrade")
    );

    // The latency that the streamer measures is shown, and counts too.
    session.core.inner.lock().await.rate = Some(RateControl::new(27_648, 19_353, false));
    for _ in 0..3 {
        session.says(r#"{"event":"latency","p50_ms":40.5,"p95_ms":380.0}"#).await;
        session.report_queued(0).await;
    }
    assert_eq!(session.heard(2).await[1], "bitrate 13547");
    let kpi = session.core.metrics().await.metrics.kpi;
    assert_eq!(
        (kpi.e2e_latency_available, kpi.e2e_latency_ms_p50, kpi.e2e_latency_ms_p95),
        (true, 40.5, 380.0)
    );

    // A smaller picture needs less, in the same proportion.
    session.says(r#"{"event":"size","width":960,"height":600}"#).await;
    assert_eq!(session.heard(3).await[2], "bitrate 5879");
    let status = session.core.status().await.base;
    assert_eq!(status.effective_runtime_config.unwrap().size, "960x600");

    // Asking for the same again is not a reason to start over.
    session.start(automatic()).await;
    assert_eq!(session.lines("launches").len(), 1);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_slow_connection_does_not_get_the_full_rate_again_at_the_next_start() {
    let session = Session::new("carried-rate", "TESTPAD-carried", &listening_stub());
    session.start(automatic()).await;
    session.wait(1, STATE_STREAMING).await;
    session.settle().await;

    // 8 Mbit flow, and even the fastest picture is half a second later than before.
    for smallest in [20, 520] {
        let event = format!(
            r#"{{"event":"latency","min_ms":{smallest},"p50_ms":600,"p95_ms":700,"frames":60}}"#
        );
        session.says(&event).await;
        let report = ClientMetricsRequest {
            recv_bps: 1_000_000,
            recv_fps: 60.0,
            present_fps: 60.0,
            ..Default::default()
        };
        session.core.ingest_client_metrics(report).await.unwrap();
    }
    assert_eq!(session.heard(1).await, ["bitrate 6667"]);

    session.core.stop().await.unwrap();
    session.start(automatic()).await;
    session.wait(2, STATE_STREAMING).await;
    assert!(session.lines("launches")[1].contains("--bitrate-kbps 6667 "));
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_chosen_data_rate_never_changes() {
    let session = Session::new("fixed-rate", "TESTPAD-fixed", &listening_stub());
    let chosen = ConfigPatch {
        bitrate_kbps: Some(9_000),
        ..Default::default()
    };
    session.start(chosen).await;
    session.wait(1, STATE_STREAMING).await;
    session.settle().await;
    for _ in 0..5 {
        session.report_queued(5).await;
    }
    sleep(Duration::from_millis(100)).await;
    assert!(session.heard(0).await.is_empty());
    let metrics = session.core.metrics().await;
    assert_eq!(metrics.base.active_config.bitrate_kbps, 9_000);
    assert_eq!(metrics.metrics.adaptive_action, "fixed");
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_device_on_wifi_starts_with_less() {
    let _adb = ADB_ANSWERS.read().await;
    let [name, _] = wireless_names("TESTPADslow");
    let session = Session::new("wifi-rate", &name, &streaming_stub());
    let patch = ConfigPatch {
        size: Some("2560x1600".to_string()),
        ..automatic()
    };
    session.start(patch).await;
    session.wait(1, STATE_STREAMING).await;
    let launch = &session.lines("launches")[0];
    assert!(launch.contains("--bitrate-kbps 30000 "), "{launch}");
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_mirror_start_forgets_the_chosen_screen_and_a_restart_keeps_it() {
    // Like the portal: read the stored token, then store the one of this run.
    let body = format!(
        "token=$(echo \"$*\" | sed 's/.*--restore-token-file \\([^ ]*\\).*/\\1/')\n\
         echo \"$(basename $token | sed 's/.*-//') [$(cat $token)] $(stat -c %a $token)\" >> tokens\n\
         echo run$runs > $token\n\
         {STARTED}\n[ $runs = 1 ] && {{ sleep 0.1; exit 1; }}\n{STREAMS}"
    );
    let session = Session::new("tokens", "1600x2560", &body);
    session.start(fps(30)).await;
    session.wait(2, STATE_STREAMING).await;
    session.core.apply(fps(31)).await.unwrap();
    session.wait(3, STATE_STREAMING).await;
    session.start(fps(32)).await;
    session.wait(4, STATE_STREAMING).await;
    // A virtual display has nothing to choose, and a token of its own.
    session.start_virtual(fps(33)).await;
    session.wait(5, STATE_STREAMING).await;
    session.start_virtual(fps(34)).await;
    session.wait(6, STATE_STREAMING).await;
    assert_eq!(
        session.lines("tokens"),
        [
            "monitor [] 600",
            "monitor [run1] 600",
            "monitor [run2] 600",
            "monitor [] 600",
            "virtual [] 600",
            "virtual [run5] 600",
        ]
    );
    let file = session.core.restore_token_file(true);
    // It outlives a logout.
    assert!(file.starts_with(test_dir().join("XDG_STATE_HOME")));
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn the_streamer_is_the_installed_one_or_else_the_one_just_built() {
    let root = test_dir().join("streamer-places");
    let installed = root.join("bin/wbeamd-streamer");
    let built = root.join("host/rust/target/release/wbeamd-streamer");
    for path in [&installed, &built] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    let core = DaemonCore::with_environment(
        root,
        5920,
        CONTROL_PORT,
        Some("places".to_string()),
        None,
        HashMap::new(),
        KnownHost::fixed(HostProbe::from_facts(&gnome_wayland(), &DefaultHostBackendResolver)),
        Duration::from_secs(1),
    );
    assert_eq!(core.rust_streamer_bin_path().unwrap(), installed);
    std::fs::remove_file(&installed).unwrap();
    assert_eq!(core.rust_streamer_bin_path().unwrap(), built);
}

#[tokio::test]
async fn on_gnome_the_desktop_itself_adds_the_display_to_extend() {
    let host = HostFacts {
        gnome_display: true,
        ..gnome_wayland()
    };
    let session = Session::on(host, "gnome-display", Some("1600x2560"), &streaming_stub());
    session.plug("1600x2560", "device");
    session.start_virtual(fps(30)).await;
    session.wait(1, STATE_STREAMING).await;
    let mirror = |backend: &str| StartOverrides {
        display_mode: Some("duplicate".to_string()),
        capture_backend: Some(backend.to_string()),
        ..Default::default()
    };
    // It has nothing to mirror: that is still the portal's work.
    session.core.start_with(fps(30), mirror("auto")).await.unwrap();
    session.wait(2, STATE_STREAMING).await;
    let launches = session.lines("launches");
    assert!(launches[0].starts_with("--capture-backend gnome "), "{}", launches[0]);
    // The desktop shows the device under its model.
    assert!(launches[0].contains("--device-name=Testpad 11"), "{}", launches[0]);
    assert!(launches[0].contains("--size 2560x1600"), "{}", launches[0]);
    assert!(launches[1].starts_with("--capture-backend wayland-portal "), "{}", launches[1]);
    // Named for mirroring, GNOME shows the screen itself.
    session.core.start_with(fps(30), mirror("gnome")).await.unwrap();
    session.wait(3, STATE_STREAMING).await;
    let launches = session.lines("launches");
    assert!(launches[2].starts_with("--capture-backend wayland-portal "), "{}", launches[2]);
    assert!(launches[2].contains("--wayland-source-type monitor"), "{}", launches[2]);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn on_sway_the_desktop_adds_the_display_and_the_portal_mirrors() {
    let host = HostFacts {
        desktop: DesktopFlavor::Sway,
        sway_display: true,
        ..gnome_wayland()
    };
    let session = Session::on(host, "sway-display", Some("1600x2560"), &streaming_stub());
    session.plug("1600x2560", "device");
    session.start_virtual(fps(30)).await;
    session.wait(1, STATE_STREAMING).await;
    let mirror = StartOverrides {
        display_mode: Some("duplicate".to_string()),
        capture_backend: Some("wlroots".to_string()),
        ..Default::default()
    };
    session.core.start_with(fps(30), mirror).await.unwrap();
    session.wait(2, STATE_STREAMING).await;
    let launches = session.lines("launches");
    assert!(launches[0].starts_with("--capture-backend wlroots "), "{}", launches[0]);
    assert!(launches[1].starts_with("--capture-backend wayland-portal "), "{}", launches[1]);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn on_kde_that_allows_it_kde_itself_adds_and_mirrors_screens() {
    let host = HostFacts {
        desktop: DesktopFlavor::Kde,
        kde_display: true,
        ..gnome_wayland()
    };
    let session = Session::on(host, "kde-display", Some("1600x2560"), &streaming_stub());
    session.plug("1600x2560", "device");
    session.start_virtual(fps(30)).await;
    session.wait(1, STATE_STREAMING).await;
    let mirror = StartOverrides {
        display_mode: Some("duplicate".to_string()),
        capture_backend: Some("kde".to_string()),
        monitor: Some("DP-2".to_string()),
    };
    session.core.start_with(fps(30), mirror).await.unwrap();
    session.wait(2, STATE_STREAMING).await;
    let launches = session.lines("launches");
    assert!(launches[0].starts_with("--capture-backend kde "), "{}", launches[0]);
    assert!(launches[1].starts_with("--capture-backend wayland-portal "), "{}", launches[1]);
    assert!(launches[1].contains("--wayland-source-type monitor"), "{}", launches[1]);
    assert!(launches[1].ends_with("--monitor DP-2"), "{}", launches[1]);
    // A start that names no screen means the main one.
    let main = StartOverrides {
        display_mode: Some("duplicate".to_string()),
        capture_backend: Some("kde".to_string()),
        monitor: None,
    };
    session.core.start_with(fps(30), main).await.unwrap();
    session.wait(3, STATE_STREAMING).await;
    let launches = session.lines("launches");
    assert!(!launches[2].contains("--monitor"), "{}", launches[2]);
    let option = StartOverrides {
        monitor: Some("--port=1".to_string()),
        ..Default::default()
    };
    let refused = session.core.start_with(fps(30), option).await;
    assert!(refused.unwrap_err().to_string().contains("not the name of a screen"));
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn what_a_session_writes_about_itself_is_private_and_gone_after_a_week() {
    let session = Session::new("week-old", "TESTPAD-week", &streaming_stub());
    let logs = session.dir.join("logs/effective-runtime");
    std::fs::create_dir_all(&logs).unwrap();
    let day = Duration::from_secs(24 * 3600);
    for (name, age) in [("old.jsonl", 8), ("recent.jsonl", 6)] {
        let file = std::fs::File::create(logs.join(name)).unwrap();
        file.set_modified(SystemTime::now() - day * age).unwrap();
    }
    session.stream().await;
    session.core.stop().await.unwrap();
    assert!(!logs.join("old.jsonl").exists());
    assert!(logs.join("recent.jsonl").exists());
    let written = session.core.effective_runtime_log_path().unwrap();
    let mode = std::fs::metadata(written).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn an_existing_token_file_loses_its_wide_permissions() {
    let path = test_dir().join("wide-token");
    std::fs::write(&path, "token").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    prepare_restore_token_file(&path, false).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "token");
}

/// Read by tests that rely on what `adb devices` says, written by the one that
/// breaks it.
static ADB_ANSWERS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn streaming_stub() -> String {
    format!("{STARTED}\n{STREAMS}")
}

fn far_ahead() -> Instant {
    Instant::now() + Duration::from_secs(600)
}

async fn assert_closed(session: &Session) {
    assert!(session.core.is_closed());
    assert_eq!(session.core.status().await.base.state, STATE_IDLE);
    assert_eq!(session.running_streamers(), 0);
    assert!(matches!(
        session.core.start(ConfigPatch::default()).await,
        Err(CoreError::SessionClosed)
    ));
}

async fn assert_streaming(session: &Session) {
    assert!(!session.core.is_closed());
    assert_eq!(session.core.status().await.base.state, STATE_STREAMING);
    assert_eq!(session.running_streamers(), 1);
}

#[test]
fn a_device_is_gone_after_fifteen_seconds_without_interruption() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut since = None;
    assert!(!device_gone(&mut since, Some(false), at(0)));
    assert!(!device_gone(&mut since, Some(false), at(14)));
    assert!(device_gone(&mut since, Some(false), at(16)));

    // Back after 5 s: the next absence counts from its own beginning.
    let mut since = None;
    assert!(!device_gone(&mut since, Some(false), at(0)));
    assert!(!device_gone(&mut since, Some(true), at(5)));
    assert!(!device_gone(&mut since, Some(false), at(8)));
    assert!(!device_gone(&mut since, Some(false), at(22)));
    assert!(device_gone(&mut since, Some(false), at(23)));

    // No answer says nothing: it neither counts nor resets.
    let mut since = None;
    assert!(!device_gone(&mut since, None, at(0)));
    assert!(!device_gone(&mut since, Some(false), at(1)));
    assert!(!device_gone(&mut since, None, at(30)));
    assert!(device_gone(&mut since, Some(false), at(31)));
}

#[tokio::test]
async fn a_stream_whose_device_is_gone_is_closed() {
    let _adb = ADB_ANSWERS.read().await;
    let session = Session::new("gone", "TESTPAD-gone", &streaming_stub());
    session.stream().await;
    let far = far_ahead();
    session.check_at(far, 0).await;
    session.unplug("TESTPAD-gone");
    session.check_at(far, 5).await;
    session.check_at(far, 19).await;
    assert_streaming(&session).await;
    session.check_at(far, 23).await;
    assert_closed(&session).await;
}

#[tokio::test]
async fn a_device_that_comes_back_in_time_keeps_its_stream() {
    let _adb = ADB_ANSWERS.read().await;
    let session = Session::new("back", "TESTPAD-back", &streaming_stub());
    session.stream().await;
    let far = far_ahead();
    session.check_at(far, 0).await;
    session.unplug("TESTPAD-back");
    session.check_at(far, 5).await;
    session.plug("TESTPAD-back", "device");
    session.check_at(far, 10).await;
    session.unplug("TESTPAD-back");
    session.check_at(far, 13).await;
    session.check_at(far, 27).await;
    assert_streaming(&session).await;
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn an_offline_or_unauthorized_device_counts_as_missing() {
    let _adb = ADB_ANSWERS.read().await;
    for state in ["offline", "unauthorized"] {
        let serial = format!("TESTPAD-{state}");
        let session = Session::new(state, &serial, &streaming_stub());
        session.stream().await;
        let far = far_ahead();
        session.check_at(far, 0).await;
        session.plug(&serial, state);
        session.check_at(far, 5).await;
        session.check_at(far, 21).await;
        assert_closed(&session).await;
    }
}

#[tokio::test]
async fn an_adb_that_fails_or_hangs_closes_nothing() {
    let _adb = ADB_ANSWERS.write().await;
    let session = Session::new("broken-adb", "TESTPAD-broken", &streaming_stub());
    session.stream().await;
    let far = far_ahead();
    session.check_at(far, 0).await;
    session.unplug("TESTPAD-broken");
    session.check_at(far, 5).await;

    for (seconds, broken) in [(30, "adb-fails"), (40, "adb-hangs")] {
        std::fs::write(test_dir().join(broken), "").unwrap();
        session.check_at(far, seconds).await;
        std::fs::remove_file(test_dir().join(broken)).unwrap();
        assert_streaming(&session).await;
    }
    // Neither did they restart the count.
    session.check_at(far, 50).await;
    assert_closed(&session).await;
}

#[tokio::test]
async fn a_stream_with_a_client_stays_whatever_adb_says() {
    let _adb = ADB_ANSWERS.read().await;
    let session = Session::new("client", "TESTPAD-client", &streaming_stub());
    session.stream().await;
    session.event("client_connected").await;
    session.unplug("TESTPAD-client");
    let far = far_ahead();
    session.check_at(far, 0).await;
    session.check_at(far, 30).await;
    assert_streaming(&session).await;

    session.event("client_disconnected").await;
    session.check_at(far, 40).await;
    session.check_at(far, 56).await;
    assert_closed(&session).await;
}

#[tokio::test]
async fn sessions_without_a_device_and_starts_are_left_alone() {
    let _adb = ADB_ANSWERS.read().await;
    let nobody = Session::build("nobody", None, &streaming_stub());
    nobody.stream().await;
    let starting = Session::new("starting", "TESTPAD-starting", STREAMS);
    starting.start(ConfigPatch::default()).await;
    starting.wait(1, STATE_STARTING).await;
    starting.unplug("TESTPAD-starting");

    let far = far_ahead();
    for session in [&nobody, &starting] {
        session.check_at(far, 0).await;
        session.check_at(far, 30).await;
        assert!(!session.core.is_closed());
        assert_eq!(session.running_streamers(), 1);
        session.core.stop().await.unwrap();
    }
}

#[tokio::test]
async fn the_watchdog_ends_a_stream_nobody_can_receive() {
    let _adb = ADB_ANSWERS.read().await;
    let session = Session::new("unattended", "TESTPAD-unattended", &streaming_stub());
    session.stream().await;
    session.unplug("TESTPAD-unattended");
    let unplugged = Instant::now();
    while !session.core.is_closed() {
        assert!(unplugged.elapsed() < Duration::from_secs(40), "still streaming");
        sleep(Duration::from_millis(100)).await;
    }
    assert!(unplugged.elapsed() >= Duration::from_secs(15));
    assert_closed(&session).await;
}

/// How often the way to the control port of `serial` was opened.
fn reverses(serial: &str) -> usize {
    std::fs::read_to_string(test_dir().join("reverses"))
        .unwrap_or_default()
        .lines()
        .filter(|call| *call == format!("-s {serial} reverse tcp:{CONTROL_PORT} tcp:{CONTROL_PORT}"))
        .count()
}

#[tokio::test]
async fn the_way_back_is_kept_open_until_the_client_returns() {
    let _adb = ADB_ANSWERS.read().await;
    let serial = "TESTPAD-replug";
    let session = Session::new("replug", serial, &streaming_stub());
    session.stream().await;
    // Once at the start, then again and again.
    let deadline = Instant::now() + Duration::from_secs(30);
    while reverses(serial) < 3 {
        assert!(Instant::now() < deadline, "{} renewals", reverses(serial));
        sleep(Duration::from_millis(100)).await;
    }

    session.event("client_connected").await;
    sleep(Duration::from_secs(1)).await;
    let while_connected = reverses(serial);
    sleep(Duration::from_secs(5)).await;
    assert_eq!(reverses(serial), while_connected);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_client_that_left_takes_its_numbers_with_it() {
    let session = Session::new("old-numbers", "TESTPAD-numbers", &streaming_stub());
    session.stream().await;
    session.event("client_connected").await;
    let report = ClientMetricsRequest {
        present_fps: 60.0,
        ..Default::default()
    };
    session.core.ingest_client_metrics(report).await.unwrap();
    let metrics = session.core.metrics().await.metrics;
    assert_eq!((metrics.kpi.present_fps, metrics.client_connected), (60.0, true));

    session.event("client_disconnected").await;
    let metrics = session.core.metrics().await.metrics;
    assert!(!metrics.client_connected);
    assert!(metrics.latest_client_metrics.is_none());
    assert_eq!(metrics.kpi.present_fps, 0.0);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_hung_device_holds_up_only_itself_and_not_for_ever() {
    let _adb = ADB_ANSWERS.read().await;
    let hung = tokio::spawn(adb::ensure_usb_reverse(5900, CONTROL_PORT, "test", Some("TESTPAD-hangs")));
    sleep(Duration::from_millis(200)).await;
    adb::ensure_usb_reverse(5902, CONTROL_PORT, "test", Some("TESTPAD-beside")).await;
    assert_eq!(reverses("TESTPAD-beside"), 1);
    // Both adb calls are given up on.
    tokio::time::timeout(Duration::from_secs(40), hung)
        .await
        .expect("still waiting for the hung device")
        .unwrap();
}

#[tokio::test]
async fn the_pause_between_renewals_is_per_device() {
    let _adb = ADB_ANSWERS.read().await;
    for serial in ["TESTPAD-first", "TESTPAD-next", "TESTPAD-first"] {
        adb::ensure_usb_reverse(5910, CONTROL_PORT, "test", Some(serial)).await;
    }
    assert_eq!((reverses("TESTPAD-first"), reverses("TESTPAD-next")), (1, 1));
}

#[tokio::test]
async fn a_closed_session_leaves_no_task_behind() {
    let session = Session::new("tasks", "TESTPAD-tasks", &streaming_stub());
    session.stream().await;
    session.core.close().await.unwrap();
    let closed = Instant::now();
    // Only this test still holds the session.
    while Arc::strong_count(&session.core.inner) > 1 {
        assert!(closed.elapsed() < Duration::from_secs(10), "a task goes on");
        sleep(Duration::from_millis(20)).await;
    }
}

/// Keeps what is logged on this thread, with its level.
#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>);

impl Log {
    fn level_of(&self, part: &str) -> Option<tracing::Level> {
        let events = self.0.lock().unwrap();
        events.iter().find(|(_, text)| text.contains(part)).map(|(level, _)| *level)
    }
}

struct Text(String);

impl tracing::field::Visit for Text {
    fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{value:?} "));
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = Text(String::new());
        event.record(&mut text);
        self.0.lock().unwrap().push((*event.metadata().level(), text.0));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn what_repeats_every_second_is_not_logged_at_info() {
    let log = Log::default();
    // With a single subscriber, a test thread without one can switch a log
    // line off for all of them.
    let _second = tracing::Dispatch::new(Log::default());
    let _capture = tracing::subscriber::set_default(log.clone());
    let body = format!(
        "{STARTED}\n\
         echo '[wbeam] Using the capture of this test'\n\
         echo '[wbeam-framed] pipeline_fps=60 sender_fps=60.0 seq=60'\n\
         echo '[wbeam-evdi] frame update: rects=1 published_frames=120'\n\
         echo '[wbeam-evdi] waiting for dirty rects: no updates for 2000 ms'\n\
         echo 'the last line'\n{STREAMS}"
    );
    let session = Session::new("log-levels", "TESTPAD-log", &body);
    session.stream().await;
    while log.level_of("the last line").is_none() {
        sleep(Duration::from_millis(5)).await;
    }
    session.core.ingest_client_metrics(Default::default()).await.unwrap();
    session.core.stop().await.unwrap();

    let debug = Some(tracing::Level::DEBUG);
    assert_eq!(log.level_of("client-metrics"), debug);
    assert_eq!(log.level_of("pipeline_fps=60"), debug);
    assert_eq!(log.level_of("frame update:"), debug);
    assert_eq!(log.level_of("waiting for dirty rects"), debug);
    let info = Some(tracing::Level::INFO);
    assert_eq!(log.level_of("Using the capture"), info);
    assert_eq!(log.level_of("stream process started"), info);
}

/// The two names that one tablet has over Wi-Fi.
fn wireless_names(device: &str) -> [String; 2] {
    ["", " (2)"].map(|copy| format!("adb-{device}-aB3dE9{copy}._adb-tls-connect._tcp"))
}

#[tokio::test]
async fn a_device_that_is_back_under_another_name_keeps_its_stream() {
    let _adb = ADB_ANSWERS.read().await;
    let [before, after] = wireless_names("TESTPADrenamed");
    let session = Session::new("new-adb-name", &before, &streaming_stub());
    session.stream().await;
    let far = far_ahead();
    session.check_at(far, 0).await;
    session.unplug(&before);
    session.check_at(far, 5).await;
    session.plug(&after, "device");
    let (old_way, new_way) = (reverses(&before), reverses(&after));
    for seconds in [10, 20, 40] {
        session.check_at(far, seconds).await;
        sleep(Duration::from_millis(900)).await;
    }
    assert_streaming(&session).await;
    assert!(reverses(&after) > new_way, "no way to the device under its new name");
    assert_eq!(reverses(&before), old_way);

    // A device whose name only looks alike is another one.
    session.unplug(&after);
    let [other, _] = wireless_names("TESTPADrenamedX");
    session.plug(&other, "device");
    session.check_at(far, 50).await;
    session.check_at(far, 66).await;
    assert_closed(&session).await;
}

#[tokio::test]
async fn a_start_asks_the_device_under_the_name_it_has_now() {
    let _adb = ADB_ANSWERS.read().await;
    let [before, after] = wireless_names("TESTPADasked");
    let session = Session::build("asked", Some(&before), &streaming_stub());
    session.plug(&after, "device");
    session.start_virtual(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["1440x900"]);
    session.core.stop().await.unwrap();
}

#[tokio::test]
async fn a_device_without_debugging_is_known_from_its_app_and_missed_like_any() {
    let serial = "usb:TESTPAD-cable";
    let screen = adb::DeviceScreen { size: "1600x2560".to_string(), dpi: Some(320) };
    cable::set(serial, Some(cable::CableDevice { screen, h264: None, h265: None }));
    let session = Session::build("cable", Some(serial), &format!("{STARTED}\n{STREAMS}"));
    session.start_virtual(ConfigPatch::default()).await;
    session.wait(1, STATE_STREAMING).await;
    assert_eq!(session.launched_sizes(), ["2560x1600"]);
    let asked = std::fs::read_to_string(test_dir().join("reverses")).unwrap_or_default();
    assert!(!asked.contains(serial), "{asked}");

    let far = Instant::now() + Duration::from_secs(1000);
    session.check_at(far, 0).await;
    session.check_at(far, 20).await;
    assert!(!session.core.is_closed());
    cable::set(serial, None);
    session.check_at(far, 23).await;
    session.check_at(far, 39).await;
    assert!(session.core.is_closed());
}
