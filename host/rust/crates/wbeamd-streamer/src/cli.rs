//! CLI argument parser and default configuration resolution for wbeamd-streamer.

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};

#[cfg(target_os = "linux")]
pub(crate) use ashpd::desktop::screencast::CursorMode;

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorMode {
    Hidden,
    Embedded,
    Metadata,
}

#[cfg(windows)]
const DEFAULT_ENCODER: &str = "h264";
#[cfg(not(windows))]
const DEFAULT_ENCODER: &str = "h265";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StreamMode {
    Ultra,
    Stable,
    Quality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CaptureBackend {
    Auto,
    #[cfg(target_os = "linux")]
    WaylandPortal,
    /// Retained for legacy source compatibility, disabled in release builds.
    #[cfg(target_os = "linux")]
    #[value(hide = true)]
    X11,
    #[cfg(target_os = "linux")]
    Evdi,
    #[cfg(windows)]
    Windows,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WaylandSourceType {
    Monitor,
    Virtual,
}

#[derive(Debug, Parser, Clone)]
#[command(
    name = "wbeamd-streamer",
    about = "Host screencast -> WBTP framed sender"
)]
pub struct Args {
    #[arg(long, default_value_t = 5000)]
    pub port: u16,
    /// Video listener address; defaults to WBEAM_STREAM_BIND_ADDR or 127.0.0.1.
    #[arg(long)]
    pub stream_bind_address: Option<std::net::IpAddr>,
    /// Allow an unauthenticated stream on an explicitly trusted non-loopback interface.
    #[arg(long, default_value_t = false)]
    pub allow_unauthenticated_lan_stream: bool,
    #[arg(long)]
    pub size: Option<String>,
    /// Pixels per inch of the picture on the device's screen.
    #[arg(long, value_parser = clap::value_parser!(u32).range(30..=2_000))]
    pub dpi: Option<u32>,
    #[arg(long)]
    pub fps: Option<u32>,
    #[arg(long, default_value_t = 0)]
    pub debug_fps: u32,
    #[arg(long)]
    pub bitrate_kbps: Option<u32>,
    #[arg(long, default_value = DEFAULT_ENCODER,
            value_parser = ["h264", "h265", "rawpng"])]
    pub encoder: String,
    #[arg(long, default_value = "hidden", value_parser = ["hidden", "embedded", "metadata"])]
    pub cursor_mode: String,
    #[arg(long, default_value_t = default_debug_dir())]
    pub debug_dir: String,
    #[arg(long, default_value_t = true)]
    pub framed: bool,
    #[arg(long, value_enum)]
    pub stream_mode: Option<StreamMode>,
    #[arg(long, default_value_t = false)]
    pub skip_videoscale: bool,
    #[arg(long, value_enum, default_value_t = CaptureBackend::Auto)]
    pub capture_backend: CaptureBackend,
    /// Zero-based DXGI monitor index. The default is the primary monitor.
    #[cfg(windows)]
    #[arg(long, value_parser = clap::value_parser!(i32).range(0..), conflicts_with = "monitor_handle")]
    pub monitor_index: Option<i32>,
    /// Decimal HMONITOR of a specific monitor in the Windows desktop session.
    #[cfg(windows)]
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub monitor_handle: Option<u64>,
    /// Check if the Windows capture and encoder elements can build a pipeline.
    #[cfg(windows)]
    #[arg(long, conflicts_with = "benchmark_game")]
    pub probe_windows: bool,
    /// Use built-in synthetic benchmark scene instead of desktop capture.
    #[arg(long, default_value_t = false)]
    pub benchmark_game: bool,
    /// All-Intra mode: every frame is a full keyframe (gop-size=1).
    /// Mathematically eliminates P-frame reference artifacts at the cost of
    /// ~3-4x higher bitrate vs. P-frame HEVC — well within 300 Mbps USB.
    #[arg(long, default_value_t = false)]
    pub intra_only: bool,
    #[cfg(target_os = "linux")]
    #[arg(long)]
    pub restore_token_file: Option<String>,
    #[cfg(target_os = "linux")]
    #[arg(long, default_value_t = 2)]
    pub portal_persist_mode: u32,
    #[cfg(target_os = "linux")]
    #[arg(long, value_enum, default_value_t = WaylandSourceType::Monitor)]
    pub wayland_source_type: WaylandSourceType,
}

fn default_debug_dir() -> String {
    #[cfg(windows)]
    return std::env::temp_dir().join("wbeam-frames").to_string_lossy().into_owned();
    #[cfg(not(windows))]
    return "/tmp/wbeam-frames".to_string();
}

/// Fully-resolved configuration after applying default settings.
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub encoder: String,
    pub nv_preset: String,
    pub cursor_mode: CursorMode,
    pub stream_mode: StreamMode,
    pub skip_videoscale: bool,
    pub capture_backend: CaptureBackend,
    #[cfg(windows)]
    pub monitor_index: Option<i32>,
    #[cfg(windows)]
    pub monitor_handle: Option<u64>,
    pub benchmark_game: bool,
    /// When true, gop-size is forced to 1 — every frame is an IDR.
    pub intra_only: bool,
    pub queue_max_buffers: u32,
    pub queue_max_time_ms: u32,
    pub appsink_max_buffers: u32,
    pub pull_timeout_ms: u32,
    pub write_timeout_ms: u32,
    pub disconnect_on_timeout: bool,
    pub videorate_drop_only: bool,
    pub pipewire_keepalive_ms: i32,
    pub h264_gop: u32,
    #[cfg(target_os = "linux")]
    pub restore_token_file: Option<String>,
    #[cfg(target_os = "linux")]
    pub portal_persist_mode: u32,
    #[cfg(target_os = "linux")]
    pub wayland_source_type: WaylandSourceType,
    /// Serial number of the EVDI display. The desktop remembers the position
    /// of a display by it, and a touch screen is tied to it.
    #[cfg(target_os = "linux")]
    pub display_id: u32,
    /// The desktop chooses the size of text and buttons by it.
    #[cfg(all(target_os = "linux", feature = "evdi"))]
    pub dpi: u32,
}

#[derive(Clone, Copy)]
struct ProfileDefaults {
    size: &'static str,
    fps: u32,
    bitrate_kbps: u32,
    nv_preset: &'static str,
    stream_mode: StreamMode,
    queue_max_buffers: u32,
    queue_max_time_ms: u32,
    appsink_max_buffers: u32,
    pull_timeout_ms: u32,
    write_timeout_ms: u32,
    disconnect_on_timeout: bool,
    videorate_drop_only: bool,
    pipewire_keepalive_ms: i32,
    h264_gop: u32,
}

fn defaults() -> ProfileDefaults {
    ProfileDefaults {
        size: "1280x800",
        fps: 60,
        bitrate_kbps: 10_000,
        nv_preset: "p2",
        stream_mode: StreamMode::Ultra,
        queue_max_buffers: 1,
        queue_max_time_ms: 8,
        appsink_max_buffers: 1,
        pull_timeout_ms: 20,
        write_timeout_ms: 40,
        disconnect_on_timeout: false,
        videorate_drop_only: false,
        // Repeats sharpen a still screen and keep the client connected. Below the
        // time of one frame they would only double the frame rate.
        pipewire_keepalive_ms: 100,
        h264_gop: 30,
    }
}

// A standalone streamer has no host daemon to choose a backend for it.
// AUTO is safe only when a Wayland session can use Portal; DISPLAY may
// describe XWayland and is never evidence that X11 capture is supported.
#[cfg(target_os = "linux")]
fn resolve_release_capture_backend(
    requested: CaptureBackend,
    session: Option<&str>,
    has_wayland_display: bool,
    benchmark_game: bool,
) -> Result<CaptureBackend> {
    if benchmark_game {
        // Synthetic benchmark does not capture any real desktop frames.
        return Ok(CaptureBackend::WaylandPortal);
    }
    match requested {
        CaptureBackend::Evdi => Ok(CaptureBackend::Evdi),
        CaptureBackend::WaylandPortal => Ok(CaptureBackend::WaylandPortal),
        CaptureBackend::X11 => anyhow::bail!(
            "legacy X11 capture is disabled; select EVDI or Wayland Portal"
        ),
        CaptureBackend::Auto => {
            if session.is_some_and(|kind| kind.eq_ignore_ascii_case("x11")) {
                anyhow::bail!(
                    "AUTO cannot capture an X11 session; select EVDI explicitly"
                );
            }
            if session.is_some_and(|kind| kind.eq_ignore_ascii_case("wayland"))
                || has_wayland_display
            {
                return Ok(CaptureBackend::WaylandPortal);
            }
            anyhow::bail!(
                "AUTO needs a Wayland session with Portal; select EVDI explicitly on this host"
            )
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod release_capture_backend_tests {
    use super::*;

    #[test]
    fn auto_uses_portal_on_wayland_even_with_xwayland_display() {
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Auto, Some("wayland"), true, false)
                .unwrap(),
            CaptureBackend::WaylandPortal
        );
    }

    #[test]
    fn x11_and_unknown_sessions_never_fall_back_to_legacy() {
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, Some("x11"), false, false).is_err());
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, Some("x11"), true, false).is_err());
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, None, false, false).is_err());
        assert!(resolve_release_capture_backend(CaptureBackend::X11, Some("x11"), false, false).is_err());
    }

    #[test]
    fn explicit_evdi_is_allowed_independent_of_session_type() {
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Evdi, Some("x11"), false, false).unwrap(),
            CaptureBackend::Evdi
        );
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Auto, None, true, false).unwrap(),
            CaptureBackend::WaylandPortal
        );
    }

    #[test]
    fn synthetic_benchmark_still_runs_without_a_desktop_session() {
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Auto, None, false, true).unwrap(),
            CaptureBackend::WaylandPortal
        );
    }
}

/// Apply default settings and parse size/fps/bitrate overrides.
pub fn resolve_profile(args: &Args) -> Result<ResolvedConfig> {
    let defaults = defaults();

    let size = args.size.as_deref().unwrap_or(defaults.size);
    let fps = args.fps.unwrap_or(defaults.fps).clamp(24, 120);
    let default_scaled_bitrate = ((defaults.bitrate_kbps as u64)
        .saturating_mul(fps as u64)
        .saturating_add(defaults.fps as u64 - 1)
        / defaults.fps as u64)
        .clamp(1_000, 300_000) as u32;
    let bitrate_kbps = args
        .bitrate_kbps
        .unwrap_or(default_scaled_bitrate)
        .clamp(1_000, 300_000);
    let (w, h) = size
        .to_lowercase()
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .context("--size must be WIDTHxHEIGHT")?;

    let cursor_mode = match args.cursor_mode.as_str() {
        "hidden" => CursorMode::Hidden,
        "embedded" => CursorMode::Embedded,
        _ => CursorMode::Metadata,
    };

    #[cfg(windows)]
    if !args.benchmark_game {
        anyhow::ensure!(
            cursor_mode != CursorMode::Metadata,
            "Windows capture supports hidden or embedded cursor modes"
        );
        anyhow::ensure!(
            args.monitor_handle.is_none_or(|handle| usize::try_from(handle).is_ok()),
            "--monitor-handle does not fit the streamer's architecture"
        );
    }

    Ok(ResolvedConfig {
        width: w,
        height: h,
        fps,
        bitrate_kbps,
        encoder: args.encoder.clone(),
        nv_preset: defaults.nv_preset.to_string(),
        cursor_mode,
        stream_mode: args.stream_mode.unwrap_or(defaults.stream_mode),
        skip_videoscale: args.skip_videoscale,
        #[cfg(target_os = "linux")]
        capture_backend: resolve_release_capture_backend(
            args.capture_backend,
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            args.benchmark_game,
        )?,
        #[cfg(windows)]
        capture_backend: match args.capture_backend {
            CaptureBackend::Auto | CaptureBackend::Windows => CaptureBackend::Windows,
        },
        #[cfg(windows)]
        monitor_index: args.monitor_index,
        #[cfg(windows)]
        monitor_handle: args.monitor_handle,
        benchmark_game: args.benchmark_game,
        intra_only: args.intra_only,
        queue_max_buffers: defaults.queue_max_buffers,
        queue_max_time_ms: defaults.queue_max_time_ms,
        appsink_max_buffers: defaults.appsink_max_buffers,
        pull_timeout_ms: defaults.pull_timeout_ms,
        write_timeout_ms: defaults.write_timeout_ms,
        disconnect_on_timeout: defaults.disconnect_on_timeout,
        videorate_drop_only: defaults.videorate_drop_only,
        pipewire_keepalive_ms: defaults.pipewire_keepalive_ms,
        h264_gop: defaults.h264_gop,
        #[cfg(target_os = "linux")]
        restore_token_file: args
            .restore_token_file
            .as_ref()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
        #[cfg(target_os = "linux")]
        portal_persist_mode: args.portal_persist_mode.min(2),
        #[cfg(target_os = "linux")]
        wayland_source_type: args.wayland_source_type,
        #[cfg(target_os = "linux")]
        display_id: crate::input::session::read(args.port)
            .and_then(|session| session.display_id)
            .unwrap_or(1),
        #[cfg(all(target_os = "linux", feature = "evdi"))]
        dpi: args.dpi.unwrap_or(96),
    })
}

#[cfg(test)]
mod bitrate_tests {
    use super::*;

    fn bitrate(args: &[&str]) -> u32 {
        let base = ["wbeamd-streamer", "--benchmark-game"];
        let args = Args::parse_from(base.iter().chain(args));
        resolve_profile(&args).unwrap().bitrate_kbps
    }

    #[test]
    fn a_chosen_bitrate_down_to_one_megabit_is_kept() {
        assert_eq!(bitrate(&["--bitrate-kbps", "2000"]), 2_000);
        assert_eq!(bitrate(&["--bitrate-kbps", "500"]), 1_000);
    }

    #[test]
    fn the_automatic_bitrate_follows_the_frame_rate() {
        for (fps, expected) in [("24", 4_000), ("30", 5_000), ("60", 10_000), ("120", 20_000)] {
            assert_eq!(bitrate(&["--fps", fps]), expected, "{fps} fps");
        }
    }
}
