//! Stream-process lifecycle management.
//!
//! Handles spawning and terminating the `wbeamd-streamer` binary (or the
//! legacy Python fallback), monitoring stdout/stderr and waiting for the
//! child to exit.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[cfg(unix)]
use nix::sys::signal::{kill, Signal};
#[cfg(unix)]
use nix::unistd::Pid;
use tokio::process::Command;
#[cfg(windows)]
use tokio::sync::watch;
#[cfg(unix)]
use tokio::time::sleep;
use wbeamd_api::ActiveConfig;
use wbeamd_api::TransportRuntimeSnapshot;

/// Build the command to launch the streamer for `cfg`.
///
/// Uses the compiled Rust binary at `<root>/host/rust/target/release/wbeamd-streamer`.
pub fn build_streamer_command(
    root: &Path,
    cfg: &ActiveConfig,
    stream_port: u16,
) -> (Command, bool) {
    let rust_bin = rust_streamer_bin(root);
    let mut cmd = Command::new(&rust_bin);
    cmd.arg("--port")
        .arg(stream_port.to_string())
        .arg("--encoder")
        .arg(&cfg.encoder)
        .arg("--cursor-mode")
        .arg(&cfg.cursor_mode)
        .arg("--size")
        .arg(&cfg.size)
        .arg("--fps")
        .arg(cfg.fps.to_string())
        .arg("--bitrate-kbps")
        .arg(cfg.bitrate_kbps.to_string())
        .arg("--debug-fps")
        .arg(cfg.debug_fps.to_string());
    if cfg.intra_only {
        cmd.arg("--intra-only");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    (cmd, true)
}

/// Send SIGTERM then SIGKILL to `pid` with a short delay in between.
#[cfg(unix)]
pub async fn terminate_pid(pid: u32) {
    let p = Pid::from_raw(pid as i32);
    let _ = kill(p, Signal::SIGTERM);
    sleep(Duration::from_millis(300)).await;
    let _ = kill(p, Signal::SIGKILL);
}

#[derive(Clone, Debug)]
pub(crate) struct StreamProcess {
    pub pid: u32,
    #[cfg(windows)]
    pub stop: ChildStop,
}

impl StreamProcess {
    pub async fn terminate(self) {
        #[cfg(unix)]
        terminate_pid(self.pid).await;
        #[cfg(windows)]
        self.stop.terminate().await;
    }
}

/// Tell the task that owns the actual Windows child handle to stop it.
#[cfg(windows)]
#[derive(Clone, Debug)]
pub(crate) struct ChildStop {
    request: watch::Sender<bool>,
    exited: watch::Receiver<()>,
}

#[cfg(windows)]
impl ChildStop {
    pub fn new() -> (Self, watch::Receiver<bool>, watch::Sender<()>) {
        let (request, requested) = watch::channel(false);
        let (exited_sender, exited) = watch::channel(());
        (Self { request, exited }, requested, exited_sender)
    }

    async fn terminate(mut self) {
        self.request.send_replace(true);
        if tokio::time::timeout(Duration::from_secs(3), self.exited.changed())
            .await
            .is_err()
        {
            tracing::warn!("streamer did not exit within 3 seconds of a stop request");
        }
    }

    pub async fn wait(
        child: &mut tokio::process::Child,
        mut requested: watch::Receiver<bool>,
        exited: watch::Sender<()>,
    ) -> std::io::Result<std::process::ExitStatus> {
        let exit = tokio::select! {
            exit = child.wait() => exit,
            _ = async { let _ = requested.wait_for(|requested| *requested).await; } => {
                let _ = child.start_kill();
                child.wait().await
            }
        };
        drop(exited);
        exit
    }
}

/// Parse a GStreamer/libx264 bitrate output line such as
/// `[libx264 @ 0x…] kb/s:58.61` and return bits per second.
pub fn parse_kbps_line_to_bps(line: &str) -> Option<u64> {
    let marker = "kb/s:";
    let idx = line.find(marker)?;
    let part = line[idx + marker.len()..].trim();
    let value = part.split_whitespace().next()?;
    let kbps: f64 = value.parse().ok()?;
    Some((kbps * 1000.0) as u64)
}

/// Parse streamer transport line:
/// `[wbeam-framed] pipeline_fps=.. sender_fps=.. ... queue_depth=.. queue_peak=.. queue_drops=.. seq=..`
pub fn parse_transport_runtime_line(line: &str) -> Option<TransportRuntimeSnapshot> {
    if !line.contains("[wbeam-framed]") || !line.contains("pipeline_fps=") {
        return None;
    }
    let mut out = TransportRuntimeSnapshot::default();
    for token in line.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "pipeline_fps" => out.pipeline_fps = value.parse().ok()?,
            "sender_fps" => out.sender_fps = value.parse().ok()?,
            "timeout_misses" => out.timeout_misses = value.parse().ok()?,
            "send_timeouts" => out.send_timeouts = value.parse().ok()?,
            "timeout_key" => out.timeout_key = value.parse().ok()?,
            "timeout_delta" => out.timeout_delta = value.parse().ok()?,
            "key_retry_ok" => out.key_retry_ok = value.parse().ok()?,
            "key_retry_fail" => out.key_retry_fail = value.parse().ok()?,
            "queue_depth" => out.queue_depth = value.parse().ok()?,
            "queue_peak" => out.queue_peak = value.parse().ok()?,
            "queue_drops" => out.queue_drops = value.parse().ok()?,
            "seq" => out.seq = value.parse().ok()?,
            _ => {}
        }
    }
    Some(out)
}

/// Parse a `transport_stats` structured WBEAM_EVENT JSON payload.
///
/// The payload is the JSON object stripped of the `WBEAM_EVENT:` prefix, e.g.
/// `{"event":"transport_stats","pipeline_fps":30,"sender_fps":30.0,...}`.
/// Uses simple key-value extraction (no serde dependency in this crate) for
/// performance — the payload has a flat, known schema.
pub fn parse_transport_event(json: &str) -> Option<TransportRuntimeSnapshot> {
    if !json.contains("\"transport_stats\"") {
        return None;
    }
    let mut out = TransportRuntimeSnapshot::default();
    // Walk key:"value" and key:number pairs.
    for chunk in json.split(',') {
        let chunk = chunk.trim_matches(|c| matches!(c, '{' | '}' | ' '));
        let Some((raw_key, raw_val)) = chunk.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().trim_matches('"');
        let val = raw_val.trim().trim_matches('"');
        match key {
            "pipeline_fps" => out.pipeline_fps = val.parse().ok()?,
            "sender_fps" => out.sender_fps = val.parse().ok()?,
            "timeout_misses" => out.timeout_misses = val.parse().ok()?,
            "send_timeouts" => out.send_timeouts = val.parse().ok()?,
            "timeout_key" => out.timeout_key = val.parse().ok()?,
            "timeout_delta" => out.timeout_delta = val.parse().ok()?,
            "key_retry_ok" => out.key_retry_ok = val.parse().ok()?,
            "key_retry_fail" => out.key_retry_fail = val.parse().ok()?,
            "queue_depth" => out.queue_depth = val.parse().ok()?,
            "queue_peak" => out.queue_peak = val.parse().ok()?,
            "queue_drops" => out.queue_drops = val.parse().ok()?,
            "seq" => out.seq = val.parse().ok()?,
            _ => {}
        }
    }
    Some(out)
}

/// compile time, or a default placeholder).
pub fn build_revision() -> String {
    if let Ok(runtime) = std::env::var("WBEAM_BUILD_REV") {
        let trimmed = runtime.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    option_env!("WBEAM_BUILD_REV")
        .unwrap_or("0.1.3.dev00")
        .to_string()
}

/// Resolve the path to the Rust streamer binary.
pub fn rust_streamer_bin(root: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        return root.join("host/rust/target/release/wbeamd-streamer.exe");
    }
    #[cfg(not(windows))]
    root.join("host/rust/target/release/wbeamd-streamer")
}

#[cfg(windows)]
pub(crate) fn sibling_executable(name: &str) -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let candidate = executable.parent()?.join(name);
    candidate.is_file().then_some(candidate)
}

#[cfg(windows)]
pub(crate) fn windows_streamer_bin(root: &Path, configured: Option<&Path>) -> PathBuf {
    configured
        .map(Path::to_path_buf)
        .or_else(|| sibling_executable("wbeamd-streamer.exe"))
        .unwrap_or_else(|| rust_streamer_bin(root))
}

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub(crate) mod windows_job {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr;

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        process_cpu_time: i64,
        job_cpu_time: i64,
        flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: i32,
            data: *const c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    }

    pub fn own_streamer(child: &tokio::process::Child) -> io::Result<OwnedHandle> {
        let process = child.raw_handle().ok_or_else(|| io::Error::other("streamer has no process handle"))?;
        // SAFETY: CreateJobObjectW returns a non-inherited handle owned by this
        // daemon. The borrowed process handle stays valid for this call.
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let limits = ExtendedLimits {
                basic: BasicLimits { flags: KILL_ON_JOB_CLOSE, ..BasicLimits::default() },
                ..ExtendedLimits::default()
            };
            let handle = job.as_raw_handle();
            if SetInformationJobObject(handle, EXTENDED_LIMIT_INFORMATION, ptr::from_ref(&limits).cast(), std::mem::size_of_val(&limits) as u32) == 0
                || AssignProcessToJobObject(handle, process) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}

#[cfg(windows)]
pub(crate) fn probe_windows_streamer(path: &Path) -> bool {
    use std::{os::windows::process::CommandExt, process::Command, thread, time::Instant};

    if !path.is_file() {
        return false;
    }
    let Ok(mut child) = Command::new(path)
        .args(["--probe-windows", "--encoder", "h264"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return false;
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < Duration::from_secs(90) => {
                thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_kbps_known_line() {
        let line = "[libx264 @ 0xdeadbeef] kb/s:58.61";
        assert_eq!(parse_kbps_line_to_bps(line), Some(58610));
    }

    #[test]
    fn parse_kbps_no_match() {
        assert_eq!(parse_kbps_line_to_bps("unrelated log line"), None);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_stop_waits_for_the_child_to_exit() {
        let system_root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let shell = system_root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut child = Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30"])
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (stop, requested, exited) = ChildStop::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (exit, ()) = tokio::join!(ChildStop::wait(&mut child, requested, exited), stop.terminate());
            assert!(!exit.unwrap().success());
            assert!(child.try_wait().unwrap().is_some());
        })
        .await
        .expect("owned child must exit promptly");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_closing_the_job_terminates_its_owned_child() {
        let system_root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let shell = system_root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut child = Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30; exit 42"])
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let job = windows_job::own_streamer(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        drop(job);
        let exit = tokio::time::timeout(Duration::from_secs(5), child.wait()).await.unwrap().unwrap();
        // Windows may report success when closing a job kills its members.
        assert_ne!(exit.code(), Some(42));
    }

    #[test]
    fn parse_transport_line_known() {
        let line = "[wbeam-framed] pipeline_fps=59 sender_fps=58.8 timeout_misses=1 send_timeouts=2 timeout_key=0 timeout_delta=2 key_retry_ok=0 key_retry_fail=0 queue_depth=1 queue_peak=2 queue_drops=3 seq=42";
        let parsed = parse_transport_runtime_line(line).expect("transport line should parse");
        assert_eq!(parsed.pipeline_fps, 59);
        assert_eq!(parsed.sender_fps, 58.8);
        assert_eq!(parsed.timeout_misses, 1);
        assert_eq!(parsed.send_timeouts, 2);
        assert_eq!(parsed.queue_depth, 1);
        assert_eq!(parsed.queue_peak, 2);
        assert_eq!(parsed.queue_drops, 3);
        assert_eq!(parsed.seq, 42);
    }
}
