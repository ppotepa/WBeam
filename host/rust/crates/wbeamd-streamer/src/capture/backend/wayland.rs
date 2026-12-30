use std::os::unix::io::AsRawFd;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;

use crate::capture::{GnomeView, PipeWireStream, Source};
use crate::cli::ResolvedConfig;

/// The element whose caps set the size of a new display, while it runs.
pub(crate) const SIZE_FILTER: &str = "gnome_size";

pub fn build_source(stream: &PipeWireStream, cfg: &ResolvedConfig) -> Result<gst::Element> {
    let src = gst::ElementFactory::make("pipewiresrc")
        .name("src")
        .build()
        .context("pipewiresrc missing")?;
    src.set_property("path", stream.node_id.to_string());
    src.set_property("do-timestamp", true);
    src.set_property("keepalive-time", cfg.pipewire_keepalive_ms);
    match &stream.source {
        Source::Portal { fd, .. } => {
            src.set_property("fd", fd.as_raw_fd());
            Ok(src)
        }
        Source::Gnome(gnome) => {
            from_gnome(src, cfg, matches!(gnome.view, GnomeView::NewDisplay { .. }))
        }
    }
}

/// GNOME makes a new display as large as the caps ask. A monitor keeps its size,
/// and a rate in its caps can fail to match, so its frames are thinned here.
fn from_gnome(src: gst::Element, cfg: &ResolvedConfig, new_display: bool) -> Result<gst::Element> {
    let mut caps = gst::Caps::builder("video/x-raw");
    if new_display {
        caps = caps
            .field("width", cfg.width as i32)
            .field("height", cfg.height as i32)
            .field("max-framerate", gst::Fraction::new(cfg.fps as i32, 1));
    }
    src.set_property("name", "pipewire");
    let filter = gst::ElementFactory::make("capsfilter")
        .name(SIZE_FILTER)
        .property("caps", caps.build())
        .build()
        .context("capsfilter missing")?;
    let bin = gst::Bin::with_name("src");
    bin.add_many([&src, &filter])?;
    src.link(&filter)?;
    let pad = filter.static_pad("src").context("capsfilter without a source pad")?;
    if !new_display {
        limit_rate(&pad, cfg.fps);
    }
    bin.add_pad(&gst::GhostPad::with_target(&pad)?)?;
    Ok(bin.upcast())
}

/// Drops frames that come too soon. PipeWire repeats the last one when nothing
/// more comes, so the newest picture still arrives.
fn limit_rate(pad: &gst::Pad, fps: u32) {
    // A little less than a frame, so that a screen of this rate loses none.
    let apart = Duration::from_secs(1) * 9 / (10 * fps.max(1));
    let last = Mutex::new(None::<Instant>);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        let mut last = last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|at| at.elapsed() < apart) {
            return gst::PadProbeReturn::Drop;
        }
        *last = Some(Instant::now());
        gst::PadProbeReturn::Ok
    });
}
