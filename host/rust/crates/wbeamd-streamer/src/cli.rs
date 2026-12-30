//! CLI argument parser and default configuration resolution for wbeamd-streamer.

use anyhow::{Context, Result};
use ashpd::desktop::screencast::CursorMode;
use clap::{Parser, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StreamMode {
    Ultra,
    Stable,
    Quality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CaptureBackend {
    Auto,
    WaylandPortal,
    Evdi,
    /// A new display from GNOME itself.
    Gnome,
    /// A new display from KDE itself.
    Kde,
    /// A new display from Sway.
    Wlroots,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WaylandSourceType {
    Monitor,
    Virtual,
}

#[derive(Debug, Parser, Clone)]
#[command(
    name = "wbeamd-streamer",
    about = "Host screencast (Wayland Portal/EVDI) -> WBTP framed sender"
)]
pub struct Args {
    /// Print whether KDE lets this program add a display (kde=yes or kde=no).
    #[arg(long)]
    pub probe_kde: bool,
    /// The video is served on this port of 127.0.0.1.
    #[arg(long, default_value_t = 5000)]
    pub port: u16,
    #[arg(long)]
    pub size: Option<String>,
    /// What the desktop calls the device, as in its sound settings.
    #[arg(long)]
    pub device_name: Option<String>,
    /// Pixels per inch of the picture on the device's screen.
    #[arg(long, value_parser = clap::value_parser!(u32).range(30..=2_000))]
    pub dpi: Option<u32>,
    #[arg(long)]
    pub fps: Option<u32>,
    #[arg(long)]
    pub bitrate_kbps: Option<u32>,
    #[arg(long, default_value = "h265",
            value_parser = ["h264", "h265"])]
    pub encoder: String,
    #[arg(long, default_value = "hidden", value_parser = ["hidden", "embedded", "metadata"])]
    pub cursor_mode: String,
    #[arg(long, default_value_t = true)]
    pub framed: bool,
    #[arg(long, value_enum)]
    pub stream_mode: Option<StreamMode>,
    #[arg(long, default_value_t = false)]
    pub skip_videoscale: bool,
    #[arg(long, value_enum, default_value_t = CaptureBackend::Auto)]
    pub capture_backend: CaptureBackend,
    /// All-Intra mode: every frame is a full keyframe (gop-size=1).
    /// Mathematically eliminates P-frame reference artifacts at the cost of
    /// ~3-4x higher bitrate vs. P-frame HEVC — well within 300 Mbps USB.
    #[arg(long, default_value_t = false)]
    pub intra_only: bool,
    #[arg(long)]
    pub restore_token_file: Option<String>,
    #[arg(long, default_value_t = 2)]
    pub portal_persist_mode: u32,
    /// The screen to mirror on GNOME, such as DP-1; without it the main one.
    #[arg(long)]
    pub monitor: Option<String>,

    #[arg(long, value_enum, default_value_t = WaylandSourceType::Monitor)]
    pub wayland_source_type: WaylandSourceType,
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
    /// Always false; pipeline/ still sets it.
    #[allow(dead_code)]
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
    pub restore_token_file: Option<String>,
    pub portal_persist_mode: u32,
    pub wayland_source_type: WaylandSourceType,
    /// Serial number of the EVDI display. The desktop remembers the position
    /// of a display by it, and a touch screen is tied to it.
    pub display_id: u32,
    /// The desktop chooses the size of text and buttons by it.
    pub dpi: u32,
    /// How much a new display enlarges, for text as large as in the device's own
    /// apps: Android draws at 1 with 160 pixels per inch. None: the desktop's way.
    pub scale: Option<f64>,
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
        h264_gop: 0,
    }
}

// A standalone streamer has no host daemon to choose a backend for it.
// AUTO is safe only when a Wayland session can use Portal; DISPLAY may
// describe XWayland and says nothing about what can be captured.
fn resolve_release_capture_backend(
    requested: CaptureBackend,
    session: Option<&str>,
    has_wayland_display: bool,
) -> Result<CaptureBackend> {
    match requested {
        CaptureBackend::Evdi => Ok(CaptureBackend::Evdi),
        CaptureBackend::WaylandPortal => Ok(CaptureBackend::WaylandPortal),
        CaptureBackend::Gnome => Ok(CaptureBackend::Gnome),
        CaptureBackend::Kde => Ok(CaptureBackend::Kde),
        CaptureBackend::Wlroots => Ok(CaptureBackend::Wlroots),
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

#[cfg(test)]
mod release_capture_backend_tests {
    use super::*;

    #[test]
    fn auto_uses_portal_on_wayland_even_with_xwayland_display() {
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Auto, Some("wayland"), true).unwrap(),
            CaptureBackend::WaylandPortal
        );
    }

    #[test]
    fn x11_and_unknown_sessions_have_no_automatic_capture() {
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, Some("x11"), false).is_err());
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, Some("x11"), true).is_err());
        assert!(resolve_release_capture_backend(CaptureBackend::Auto, None, false).is_err());
    }

    #[test]
    fn explicit_evdi_is_allowed_independent_of_session_type() {
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Evdi, Some("x11"), false).unwrap(),
            CaptureBackend::Evdi
        );
        assert_eq!(
            resolve_release_capture_backend(CaptureBackend::Auto, None, true).unwrap(),
            CaptureBackend::WaylandPortal
        );
    }

    #[test]
    fn nobody_can_be_let_in_from_another_computer_or_given_debug_frames() {
        for removed in [
            &["--stream-bind-address", "0.0.0.0"][..],
            &["--allow-unauthenticated-lan-stream"],
            &["--debug-fps", "1"],
            &["--debug-dir", "/tmp/frames"],
            &["--benchmark-game"],
            &["--capture-backend", "x11"],
            &["--encoder", "rawpng"],
        ] {
            let args = ["wbeamd-streamer"].iter().chain(removed);
            assert!(Args::try_parse_from(args).is_err(), "{removed:?}");
        }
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
    // The encoders need even numbers, and the desktop makes a display of exactly this.
    let (w, h) = match args.capture_backend {
        CaptureBackend::Gnome | CaptureBackend::Kde | CaptureBackend::Wlroots => (w & !1, h & !1),
        _ => (w, h),
    };

    let cursor_mode = match args.cursor_mode.as_str() {
        "hidden" => CursorMode::Hidden,
        "embedded" => CursorMode::Embedded,
        _ => CursorMode::Metadata,
    };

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
        capture_backend: resolve_release_capture_backend(
            args.capture_backend,
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
        )?,
        benchmark_game: false,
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
        restore_token_file: args
            .restore_token_file
            .as_ref()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
        portal_persist_mode: args.portal_persist_mode.min(2),
        wayland_source_type: args.wayland_source_type,
        display_id: crate::input::session::read(args.port)
            .and_then(|session| session.display_id)
            .unwrap_or(1),
        dpi: args.dpi.unwrap_or(96),
        scale: args.dpi.map(|dpi| (f64::from(dpi) / 160.0).max(1.0)),
    })
}

#[cfg(test)]
mod bitrate_tests {
    use super::*;

    fn bitrate(args: &[&str]) -> u32 {
        // Named, so that no desktop session has to be there.
        let base = ["wbeamd-streamer", "--capture-backend", "evdi"];
        let args = Args::parse_from(base.iter().chain(args));
        resolve_profile(&args).unwrap().bitrate_kbps
    }

    #[test]
    fn a_new_display_enlarges_as_android_does_on_the_device() {
        let scale = |args: &[&str]| {
            let base = ["wbeamd-streamer", "--capture-backend", "evdi"];
            resolve_profile(&Args::parse_from(base.iter().chain(args))).unwrap().scale
        };
        assert_eq!(scale(&["--dpi", "288"]), Some(1.8));
        assert_eq!(scale(&["--dpi", "120"]), Some(1.0));
        assert_eq!(scale(&[]), None);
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
