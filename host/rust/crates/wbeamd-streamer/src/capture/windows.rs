//! Direct3D monitor capture and the opt-in synthetic Windows benchmark.

#[path = "backend/benchmark_game.rs"]
mod benchmark_game;
#[path = "backend/windows.rs"]
mod monitor;

use anyhow::Result;
use gstreamer as gst;

use crate::cli::ResolvedConfig;
pub(crate) use monitor::WindowsMonitor;

#[derive(Debug)]
pub(crate) enum PreparedCapture {
    Windows(WindowsMonitor),
    BenchmarkGame,
}

impl PreparedCapture {
    pub fn build_source(&self, cfg: &ResolvedConfig) -> Result<gst::Element> {
        match self {
            Self::Windows(monitor) => monitor.build_source(cfg.cursor_mode),
            Self::BenchmarkGame => benchmark_game::build_source(cfg),
        }
    }

    pub fn announce_startup(&self) {
        match self {
            Self::Windows(monitor) => {
                println!("[wbeam] Using Windows monitor capture ({monitor:?})")
            }
            Self::BenchmarkGame => {
                println!("[wbeam] Using benchmark game source (synthetic in-memory scene)")
            }
        }
    }

    pub fn streaming_announcement(&self, address: std::net::SocketAddr) -> String {
        let (backend, label) = match self {
            Self::Windows(_) => ("windows", "Windows mirror"),
            Self::BenchmarkGame => ("benchmark_game", "benchmark game source"),
        };
        format!(
            "WBEAM_EVENT:{{\"event\":\"streaming_started\",\"backend\":\"{backend}\",\"port\":{}}}\n\
             [wbeam] Streaming {label} on tcp://{address}",
            address.port()
        )
    }
}

pub(crate) fn prepare_capture(cfg: &ResolvedConfig) -> PreparedCapture {
    if cfg.benchmark_game {
        PreparedCapture::BenchmarkGame
    } else {
        PreparedCapture::Windows(WindowsMonitor::selected(cfg))
    }
}
