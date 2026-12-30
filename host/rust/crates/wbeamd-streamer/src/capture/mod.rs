mod backend;
#[cfg(target_os = "linux")]
mod portal;

use anyhow::Result;
use gstreamer as gst;

use crate::cli::{CaptureBackend, ResolvedConfig};
#[cfg(target_os = "linux")]
use crate::cli::WaylandSourceType;

#[cfg(windows)]
pub(crate) use backend::windows::WindowsMonitor;
#[cfg(target_os = "linux")]
pub(crate) use portal::{request_portal_stream, PortalStream};

// ─── Structured machine-readable event protocol ──────────────────────────────
// Lines prefixed with `WBEAM_EVENT:` carry JSON payloads consumed by wbeamd-core.
// Regular `[wbeam]` lines remain human-readable log output.

#[derive(Debug)]
pub enum PreparedCapture {
    #[cfg(target_os = "linux")]
    Wayland(PortalStream),
    #[cfg(target_os = "linux")]
    X11,
    #[cfg(all(target_os = "linux", feature = "evdi"))]
    Evdi,
    #[cfg(windows)]
    Windows(WindowsMonitor),
    BenchmarkGame,
}

impl PreparedCapture {
    pub fn build_source(&self, cfg: &ResolvedConfig) -> Result<gst::Element> {
        match self {
            #[cfg(target_os = "linux")]
            PreparedCapture::Wayland(stream) => backend::wayland::build_source(stream, cfg),
            #[cfg(target_os = "linux")]
            PreparedCapture::X11 => backend::x11::build_source(),
            #[cfg(all(target_os = "linux", feature = "evdi"))]
            PreparedCapture::Evdi => backend::evdi::build_source(cfg),
            #[cfg(windows)]
            PreparedCapture::Windows(monitor) => monitor.build_source(cfg.cursor_mode),
            PreparedCapture::BenchmarkGame => backend::benchmark_game::build_source(cfg),
        }
    }

    pub fn announce_startup(&self) {
        match self {
            #[cfg(target_os = "linux")]
            PreparedCapture::Wayland(stream) => {
                println!("[wbeam] Got PipeWire node id: {}", stream.node_id);
            }
            #[cfg(target_os = "linux")]
            PreparedCapture::X11 => {
                println!("[wbeam] Using X11 capture source (ximagesrc)");
            }
            #[cfg(all(target_os = "linux", feature = "evdi"))]
            PreparedCapture::Evdi => {
                println!("[wbeam] Using EVDI direct kernel-level capture (bypasses compositor)");
            }
            #[cfg(windows)]
            PreparedCapture::Windows(monitor) => {
                println!("[wbeam] Using Windows monitor capture ({monitor:?})");
            }
            PreparedCapture::BenchmarkGame => {
                println!("[wbeam] Using benchmark game source (synthetic in-memory scene)");
            }
        }
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(_) => "wayland_portal",
            #[cfg(target_os = "linux")]
            Self::X11 => "x11",
            #[cfg(all(target_os = "linux", feature = "evdi"))]
            Self::Evdi => "evdi",
            #[cfg(windows)]
            Self::Windows(_) => "windows",
            Self::BenchmarkGame => "benchmark_game",
        }
    }

    pub fn is_portal(&self) -> bool {
        #[cfg(target_os = "linux")]
        return matches!(self, Self::Wayland(_));
        #[cfg(not(target_os = "linux"))]
        return false;
    }

    /// What to print once video really flows. wbeamd-core turns either line
    /// into STATE_STREAMING: the event, or the text of older streamers.
    pub fn streaming_announcement(&self, address: std::net::SocketAddr) -> String {
        let backend = self.backend_name();
        let label = match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(_) => "Wayland screencast",
            #[cfg(target_os = "linux")]
            Self::X11 => "X11 screencast",
            #[cfg(all(target_os = "linux", feature = "evdi"))]
            Self::Evdi => "EVDI capture",
            #[cfg(windows)]
            Self::Windows(_) => "Windows mirror",
            Self::BenchmarkGame => "benchmark game source",
        };
        format!(
            "WBEAM_EVENT:{{\"event\":\"streaming_started\",\"backend\":\"{backend}\",\"port\":{}}}\n\
             [wbeam] Streaming {label} on tcp://{address}",
            address.port()
        )
    }
}

pub async fn prepare_capture(cfg: &ResolvedConfig) -> Result<PreparedCapture> {
    if cfg.benchmark_game {
        return Ok(PreparedCapture::BenchmarkGame);
    }
    match cfg.capture_backend {
        #[cfg(target_os = "linux")]
        CaptureBackend::WaylandPortal => {
            let source_type = match cfg.wayland_source_type {
                WaylandSourceType::Monitor => "monitor",
                WaylandSourceType::Virtual => "virtual",
            };
            println!(
                "[wbeam] Requesting ScreenCast portal session source_type={source_type} (KDE prompt expected)..."
            );
            let stream = backend::wayland::prepare(cfg).await?;
            Ok(PreparedCapture::Wayland(stream))
        }
        // Keep the legacy implementation in source, but disable its release
        // entrypoint. X11 is neither an AUTO fallback nor a supported mode.
        #[cfg(target_os = "linux")]
        CaptureBackend::X11 => anyhow::bail!(
            "legacy X11 capture is disabled; use EVDI or Wayland Portal"
        ),
        #[cfg(target_os = "linux")]
        CaptureBackend::Evdi => {
            #[cfg(feature = "evdi")]
            {
                Ok(PreparedCapture::Evdi)
            }
            #[cfg(not(feature = "evdi"))]
            {
                anyhow::bail!(
                    "capture_backend=evdi requires wbeamd-streamer to be built with --features evdi"
                )
            }
        }
        #[cfg(windows)]
        CaptureBackend::Windows | CaptureBackend::Auto => {
            Ok(PreparedCapture::Windows(WindowsMonitor::selected(cfg)))
        }
        #[cfg(not(windows))]
        CaptureBackend::Auto => anyhow::bail!(
            "unresolved AUTO capture backend; select EVDI or Wayland Portal"
        ),
    }
}
