mod backend;
mod portal;

use anyhow::{Context, Result};
use gstreamer as gst;

use crate::cli::{CaptureBackend, ResolvedConfig, WaylandSourceType};

pub(crate) use portal::{request_portal_stream, PortalStream};

// ─── Structured machine-readable event protocol ──────────────────────────────
// Lines prefixed with `WBEAM_EVENT:` carry JSON payloads consumed by wbeamd-core.
// Regular `[wbeam]` lines remain human-readable log output.

#[derive(Debug)]
pub enum PreparedCapture {
    Wayland(PortalStream),
    Evdi,
    // Never used. pipeline/ still names these two, and its test takes the
    // second one for a source that needs no desktop.
    #[allow(dead_code)]
    X11,
    #[allow(dead_code)]
    BenchmarkGame,
}

impl PreparedCapture {
    pub fn build_source(&self, cfg: &ResolvedConfig) -> Result<gst::Element> {
        match self {
            PreparedCapture::Wayland(stream) => backend::wayland::build_source(stream, cfg),
            PreparedCapture::Evdi => backend::evdi::build_source(cfg),
            PreparedCapture::X11 => anyhow::bail!("X11 capture was removed"),
            PreparedCapture::BenchmarkGame => gst::ElementFactory::make("videotestsrc")
                .name("src")
                .property("is-live", true)
                .build()
                .context("videotestsrc missing"),
        }
    }

    pub fn announce_startup(&self) {
        match self {
            PreparedCapture::Wayland(stream) => {
                println!("[wbeam] Got PipeWire node id: {}", stream.node_id);
            }
            PreparedCapture::Evdi => {
                println!("[wbeam] Using EVDI direct kernel-level capture (bypasses compositor)");
            }
            PreparedCapture::X11 | PreparedCapture::BenchmarkGame => {}
        }
    }

    /// What to print once video really flows. wbeamd-core turns either line
    /// into STATE_STREAMING: the event, or the text of older streamers.
    pub fn streaming_announcement(&self, address: std::net::SocketAddr) -> String {
        let (backend, label) = match self {
            PreparedCapture::Wayland(_) => ("wayland_portal", "Wayland screencast"),
            PreparedCapture::Evdi => ("evdi", "EVDI capture"),
            PreparedCapture::X11 | PreparedCapture::BenchmarkGame => ("none", "nothing"),
        };
        format!(
            "WBEAM_EVENT:{{\"event\":\"streaming_started\",\"backend\":\"{backend}\",\"port\":{}}}\n\
             [wbeam] Streaming {label} on tcp://{address}",
            address.port()
        )
    }
}

pub async fn prepare_capture(cfg: &ResolvedConfig) -> Result<PreparedCapture> {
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
        CaptureBackend::Evdi => {
            backend::evdi::require_library()?;
            Ok(PreparedCapture::Evdi)
        }
        CaptureBackend::Auto => anyhow::bail!(
            "unresolved AUTO capture backend; select EVDI or Wayland Portal"
        ),
    }
}
