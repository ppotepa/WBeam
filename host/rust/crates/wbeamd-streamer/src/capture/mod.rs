mod backend;
mod portal;

use anyhow::Result;
use gstreamer as gst;

use crate::cli::{CaptureBackend, ResolvedConfig, WaylandSourceType};

pub(crate) use portal::{request_portal_stream, PortalStream};

// ─── Structured machine-readable event protocol ──────────────────────────────
// Lines prefixed with `WBEAM_EVENT:` carry JSON payloads consumed by wbeamd-core.
// Regular `[wbeam]` lines remain human-readable log output.

#[derive(Debug)]
pub enum PreparedCapture {
    Wayland(PortalStream),
    X11,
    #[cfg(feature = "evdi")]
    Evdi,
    BenchmarkGame,
}

impl PreparedCapture {
    pub fn build_source(&self, cfg: &ResolvedConfig) -> Result<gst::Element> {
        match self {
            PreparedCapture::Wayland(stream) => backend::wayland::build_source(stream, cfg),
            PreparedCapture::X11 => backend::x11::build_source(),
            #[cfg(feature = "evdi")]
            PreparedCapture::Evdi => backend::evdi::build_source(cfg),
            PreparedCapture::BenchmarkGame => backend::benchmark_game::build_source(cfg),
        }
    }

    pub fn announce_startup(&self) {
        match self {
            PreparedCapture::Wayland(stream) => {
                println!("[wbeam] Got PipeWire node id: {}", stream.node_id);
            }
            PreparedCapture::X11 => {
                println!("[wbeam] Using X11 capture source (ximagesrc)");
            }
            #[cfg(feature = "evdi")]
            PreparedCapture::Evdi => {
                println!("[wbeam] Using EVDI direct kernel-level capture (bypasses compositor)");
            }
            PreparedCapture::BenchmarkGame => {
                println!("[wbeam] Using benchmark game source (synthetic in-memory scene)");
            }
        }
    }

    /// What to print once video really flows. wbeamd-core turns either line
    /// into STATE_STREAMING: the event, or the text of older streamers.
    pub fn streaming_announcement(&self, address: std::net::SocketAddr) -> String {
        let (backend, label) = match self {
            PreparedCapture::Wayland(_) => ("wayland_portal", "Wayland screencast"),
            PreparedCapture::X11 => ("x11", "X11 screencast"),
            #[cfg(feature = "evdi")]
            PreparedCapture::Evdi => ("evdi", "EVDI capture"),
            PreparedCapture::BenchmarkGame => ("benchmark_game", "benchmark game source"),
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
        CaptureBackend::X11 => anyhow::bail!(
            "legacy X11 capture is disabled; use EVDI or Wayland Portal"
        ),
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
        CaptureBackend::Auto => anyhow::bail!(
            "unresolved AUTO capture backend; select EVDI or Wayland Portal"
        ),
    }
}
