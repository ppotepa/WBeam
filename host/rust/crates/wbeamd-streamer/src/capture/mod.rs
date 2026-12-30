mod backend;
mod portal;

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gstreamer as gst;

use crate::cli::{CaptureBackend, ResolvedConfig, WaylandSourceType};
use crate::gnome;
use backend::kwin::Show;

pub(crate) use backend::kwin::available as kde_available;
pub(crate) use backend::mutter::{Call, Remote};
pub(crate) use backend::wayland::SIZE_FILTER as NEW_DISPLAY_SIZE;
pub(crate) use backend::wlroots::wait as wait_for_events;
pub(crate) use portal::{request_portal_stream, Gnome, GnomeView, Kde, PipeWireStream, Source};

// ─── Structured machine-readable event protocol ──────────────────────────────
// Lines prefixed with `WBEAM_EVENT:` carry JSON payloads consumed by wbeamd-core.
// Regular `[wbeam]` lines remain human-readable log output.

#[derive(Debug)]
pub enum PreparedCapture {
    /// Through PipeWire, from the portal or from GNOME itself.
    Wayland(PipeWireStream),
    Evdi,
    /// A new display of Sway, see `backend::wlroots`.
    Wlroots(backend::wlroots::Screen),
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
            // A turn of the device changes its size the way KDE's does.
            PreparedCapture::Wlroots(screen) => backend::wlroots::build_source(screen, NEW_DISPLAY_SIZE),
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
                if let Source::Gnome(gnome) = &stream.source {
                    let what = match gnome.view {
                        GnomeView::NewDisplay { .. } => "a new display",
                        GnomeView::Mirror(_) => "the main screen",
                    };
                    println!("[wbeam] GNOME shares {what} without asking");
                }
                if let Source::Kde(kde) = &stream.source {
                    let what = if kde.mirror { "the screen" } else { "a new display" };
                    println!("[wbeam] KDE shares {what} without asking");
                }
                println!("[wbeam] Got PipeWire node id: {}", stream.node_id);
            }
            PreparedCapture::Evdi => {
                println!("[wbeam] Using EVDI direct kernel-level capture (bypasses compositor)");
            }
            PreparedCapture::Wlroots(_) => println!("[wbeam] the screen is copied without asking"),
            PreparedCapture::X11 | PreparedCapture::BenchmarkGame => {}
        }
    }

    /// What to print once video really flows. wbeamd-core turns either line
    /// into STATE_STREAMING: the event, or the text of older streamers.
    pub fn streaming_announcement(&self, address: std::net::SocketAddr) -> String {
        let (backend, label) = match self {
            PreparedCapture::Wayland(PipeWireStream { source: Source::Gnome(_), .. }) => {
                ("gnome", "GNOME screencast")
            }
            PreparedCapture::Wayland(PipeWireStream { source: Source::Kde(_), .. }) => {
                ("kde", "KDE screencast")
            }
            PreparedCapture::Wayland(_) => ("wayland_portal", "Wayland screencast"),
            PreparedCapture::Evdi => ("evdi", "EVDI capture"),
            PreparedCapture::Wlroots(_) => ("wlroots", "screen copy"),
            PreparedCapture::X11 | PreparedCapture::BenchmarkGame => ("none", "nothing"),
        };
        format!(
            "WBEAM_EVENT:{{\"event\":\"streaming_started\",\"backend\":\"{backend}\",\"port\":{}}}\n\
             [wbeam] Streaming {label} on tcp://{address}",
            address.port()
        )
    }
}

/// `monitor` is the screen to mirror on GNOME; the main one without it.
pub async fn prepare_capture(
    cfg: &ResolvedConfig, monitor: Option<&str>, device_name: Option<&str>,
) -> Result<PreparedCapture> {
    match cfg.capture_backend {
        CaptureBackend::Gnome => new_gnome_display().await,
        CaptureBackend::Kde if backend::kwin::available() => {
            let size = (cfg.width, cfg.height);
            let device_name = device_name.map(str::to_string);
            let scale = cfg.scale;
            kde_screen(Show::NewDisplay { display_id: cfg.display_id, size, device_name, scale }, false)
        }
        CaptureBackend::Kde => {
            println!(
                "[wbeam] KDE gives this program no display of its own, as no installed \
                 waybeam-streamer.desktop names it; asking through the desktop's portal"
            );
            let mut cfg = cfg.clone();
            cfg.wayland_source_type = WaylandSourceType::Virtual;
            through_portal(&cfg).await
        }
        CaptureBackend::WaylandPortal => {
            // GNOME and KDE mirror a screen without a question.
            if cfg.wayland_source_type == WaylandSourceType::Monitor {
                if backend::mutter::available().await {
                    return mirrored_gnome_screen(monitor).await;
                }
                if backend::kwin::available() {
                    return kde_screen(Show::Monitor(monitor.map(str::to_string)), true);
                }
            }
            through_portal(cfg).await
        }
        CaptureBackend::Wlroots => {
            let size = (cfg.width, cfg.height);
            let screen = backend::wlroots::start(cfg.display_id, size, cfg.fps, cfg.scale)?;
            Ok(PreparedCapture::Wlroots(screen))
        }
        CaptureBackend::Evdi => {
            backend::evdi::require_library()?;
            Ok(PreparedCapture::Evdi)
        }
        CaptureBackend::Auto => anyhow::bail!(
            "unresolved AUTO capture backend; select GNOME, EVDI or Wayland Portal"
        ),
    }
}

async fn through_portal(cfg: &ResolvedConfig) -> Result<PreparedCapture> {
    let source_type = match cfg.wayland_source_type {
        WaylandSourceType::Monitor => "monitor",
        WaylandSourceType::Virtual => "virtual",
    };
    println!(
        "[wbeam] Requesting ScreenCast portal session source_type={source_type} (KDE prompt expected)..."
    );
    let stream = request_portal_stream(cfg).await?;
    Ok(PreparedCapture::Wayland(stream))
}

fn kde_screen(show: Show, mirror: bool) -> Result<PreparedCapture> {
    let screen = backend::kwin::start(show)?;
    let (remote, ended, placement) = (screen.remote, screen.ended, screen.placement);
    let kde = Kde { remote, ended, placement, mirror, screen: screen.name };
    Ok(PreparedCapture::Wayland(PipeWireStream { node_id: screen.node_id, source: Source::Kde(kde) }))
}

async fn new_gnome_display() -> Result<PreparedCapture> {
    // Held until the new display is known by its size.
    let lock = lock_new_displays();
    let before = gnome::connectors()
        .await
        .context("A new display needs the GNOME desktop. Use the EVDI driver, or mirror a screen.")?;
    gnome_stream(backend::mutter::Record::NewDisplay, GnomeView::NewDisplay { before, lock }).await
}

async fn mirrored_gnome_screen(connector: Option<&str>) -> Result<PreparedCapture> {
    let monitor = gnome::mirrored_monitor(connector).await?;
    let connector = monitor.connector().context("GNOME names no screen")?.to_string();
    gnome_stream(backend::mutter::Record::Monitor(connector), GnomeView::Mirror(monitor)).await
}

async fn gnome_stream(record: backend::mutter::Record, view: GnomeView) -> Result<PreparedCapture> {
    let cast = backend::mutter::start(record).await?;
    let gnome = Gnome { remote: cast.remote, ended: cast.ended, view };
    Ok(PreparedCapture::Wayland(PipeWireStream {
        node_id: cast.node_id,
        source: Source::Gnome(gnome),
    }))
}

/// One streamer at a time adds a display, or two of one size could take each
/// other's. None after a while: then only that rare mix-up is possible.
fn lock_new_displays() -> Option<File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    let file = File::create(dir.join("wbeam-new-display.lock")).ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    // Safety: the descriptor is that of the open file.
    while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Some(file)
}
