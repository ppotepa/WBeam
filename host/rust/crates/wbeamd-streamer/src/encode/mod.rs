//! Encoder component registry and dispatch.
//!
//! This module exposes stable helper functions used by pipeline construction
//! while delegating concrete backend logic to per-codec components.

use std::time::Instant;

use std::sync::{atomic::AtomicU32, Arc};

use anyhow::Result;
use gstreamer as gst;
use gstreamer::prelude::*;

mod budget;
mod h264;
mod h265;
mod hardware;
mod idle_credit;
mod probe;
mod props;
mod rate;
mod selector;

pub use rate::Rate;
pub use selector::{Encoder, Kind};

/// Whether `encoder` really encodes pictures of this size.
pub fn try_encoder(
    encoder: &Encoder,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    nv_preset: &str,
) -> Result<(), String> {
    let picture = probe::Picture { width, height, fps };
    probe::try_out(encoder, &picture, |enc| {
        configure_encoder(enc, encoder, bitrate_kbps, fps, nv_preset, false, 0);
    })
}

pub(crate) fn installed_encoders(requested: &str) -> Result<Vec<Encoder>> {
    let installed: Vec<String> =
        gst::ElementFactory::factories_with_type(gst::ElementFactoryType::VIDEO_ENCODER, gst::Rank::NONE)
            .iter()
            .map(|factory| factory.name().to_string())
            .collect();
    selector::candidates(requested, &installed)
}

/// Whether the element encodes here at all, as it comes. A test of a graphics
/// card's encoder skips itself where this is false.
#[cfg(test)]
pub fn runs_here(encoder: &Encoder) -> bool {
    let picture = probe::Picture { width: 640, height: 400, fps: 60 };
    let runs = probe::try_out(encoder, &picture, |_| {}).is_ok();
    if !runs {
        eprintln!("skipped: {} does not work here", encoder.factory);
    }
    runs
}

/// The first encoder to produce test pictures at this size, hardware before software.
pub fn pick_encoder(
    requested: &str,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    nv_preset: &str,
) -> Result<Encoder> {
    let (chosen, refused) = selector::choose(installed_encoders(requested)?, |encoder| {
        try_encoder(encoder, width, height, fps, bitrate_kbps, nv_preset)
    });
    for (factory, why) in &refused {
        println!("[wbeam] encoder {factory} refused at {width}x{height}: {why}");
    }
    let Some(chosen) = chosen else {
        // The daemon shows this text to the user.
        if requested == "h265" {
            anyhow::bail!("This computer has no H.265 encoder, so choose H.264 instead.");
        }
        anyhow::bail!(
            "No H.264 encoder works on this computer at {width}x{height}. Install the GStreamer plugin for openh264 or x264, then start again."
        );
    };
    println!(
        "[wbeam] encoder {} chosen: the best that encoded test pictures at {width}x{height}",
        chosen.factory
    );
    Ok(chosen)
}

/// When a buffer arrived, for the probes that hand out bits over time. PipeWire
/// repeats a frame with its old timestamp, so a live source needs the clock. A
/// source that runs ahead of the clock counts by timestamps.
fn arrival_ns(started: Instant, info: &gst::PadProbeInfo) -> i64 {
    let pts = info.buffer().and_then(|buffer| buffer.pts());
    (started.elapsed().as_nanos() as u64).max(pts.map_or(0, |pts| pts.nseconds())) as i64
}

/// Threads for converting and software encoding. More than four gain little, and
/// several streams must share the computer.
pub fn threads() -> u32 {
    std::thread::available_parallelism().map_or(1, |cores| cores.get().min(4) as u32)
}

/// Compute the effective GOP length used by all encoder backends. Full pictures
/// are far apart: a client that needs one asks for it.
pub fn effective_gop(fps: u32, intra_only: bool, h264_gop: u32) -> u32 {
    if intra_only {
        1
    } else if h264_gop > 0 {
        h264_gop
    } else {
        fps.max(1) * 10
    }
}

/// Apply bitrate/GOP/tuning parameters to the chosen encoder backend.
///
/// The x264, x265 and NVIDIA encoders get no `min-force-key-unit-interval`.
/// Their timestamps start at 1000 hours, and GStreamer 1.22 records a request on
/// the first frame as made that far in the future and then ignores every later
/// one. A client that is there at the start asks with the first frame.
/// openh264enc does not shift its timestamps and keeps the interval.
pub fn configure_encoder(
    enc: &gst::Element,
    encoder: &Encoder,
    bitrate_kbps: u32,
    fps: u32,
    nv_preset: &str,
    intra_only: bool,
    h264_gop: u32,
) -> Rate {
    let limit = Arc::new(AtomicU32::new(bitrate_kbps));
    let gop = effective_gop(fps, intra_only, h264_gop);

    if intra_only {
        println!("[wbeam] ALL-INTRA mode: gop=1, every frame is a full IDR");
    }

    // Before the other probes: a frame that is left out must not reach them.
    // The others hold their limit and burst on purpose, so that a new page is
    // sharp at once. The frames after it must not stand still for that.
    let allowed_ms = match encoder.kind {
        Kind::OpenH264 => budget::SOON_MS,
        _ => h264::BURST_MS + budget::SOON_MS,
    };
    let left_out = budget::attach(enc, Arc::clone(&limit), allowed_ms);

    match (encoder.kind, encoder.hevc) {
        (Kind::Va, _) => hardware::configure_va(enc, bitrate_kbps, gop),
        (Kind::Vulkan, _) => hardware::configure_vulkan(enc, bitrate_kbps, gop),
        (_, false) => h264::configure(enc, encoder.kind, &limit, nv_preset, intra_only, gop, fps),
        (_, true) => h265::configure(enc, encoder.kind, bitrate_kbps, nv_preset, intra_only, gop),
    }
    Rate::new(enc, encoder, limit, left_out)
}

#[cfg(test)]
mod tests {
    use super::{effective_gop, pick_encoder, runs_here, Encoder, Kind};

    /// On a computer with an NVIDIA card whose driver is newer than the presets
    /// of `nvh264enc`, only the current element works.
    #[test]
    fn a_working_nvidia_encoder_is_taken() {
        gstreamer::init().unwrap();
        for (codec, hevc) in [("h264", false), ("h265", true)] {
            let nvidia = ["nvcuda", "nv"].into_iter().any(|start| {
                let factory = format!("{start}{codec}enc");
                runs_here(&Encoder { kind: Kind::Nvenc, hevc, factory })
            });
            if nvidia {
                let chosen = pick_encoder(codec, 1280, 800, 60, 10_000, "p2").unwrap();
                assert_eq!(chosen.kind, Kind::Nvenc, "{}", chosen.factory);
            }
        }
    }

    #[test]
    fn effective_gop_prefers_intra_only() {
        assert_eq!(effective_gop(60, true, 120), 1);
    }

    #[test]
    fn effective_gop_uses_explicit_override() {
        assert_eq!(effective_gop(60, false, 48), 48);
    }

    #[test]
    fn full_pictures_are_ten_seconds_apart_by_default() {
        assert_eq!(effective_gop(60, false, 0), 600);
        assert_eq!(effective_gop(30, false, 0), 300);
    }

}
