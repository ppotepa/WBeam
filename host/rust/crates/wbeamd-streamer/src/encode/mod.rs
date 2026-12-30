//! Encoder component registry and dispatch.
//!
//! This module exposes stable helper functions used by pipeline construction
//! while delegating concrete backend logic to per-codec components.

use std::time::Instant;

use anyhow::Result;
use gstreamer as gst;

mod budget;
mod h264;
mod h265;
mod idle_credit;
mod props;
mod selector;

/// Returns `true` when the resolved concrete encoder backend emits HEVC/H.265.
pub fn backend_is_hevc(encoder: &str) -> bool {
    matches!(encoder, "nvenc265" | "x265")
}

/// Resolve concrete GStreamer encoder backend from requested mode.
///
/// `h264`   -> `nvenc264` if available, else `x264`, else `openh264`
/// `h265`   -> `nvenc265` if available, else `x265`, else an error
///
/// Legacy aliases: `nvenc265` and `x265` map to `h265`; `auto` and `nvenc` do
/// too, but take H.264 when there is no H.265 encoder.
/// Legacy `openh264` maps to the H.264 encoder family.
pub fn pick_encoder(requested: &str) -> Result<&'static str> {
    selector::pick_encoder(requested, |name| {
        gst::ElementFactory::find(name).is_some()
    })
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
    encoder: &str,
    bitrate_kbps: u32,
    fps: u32,
    nv_preset: &str,
    intra_only: bool,
    h264_gop: u32,
) {
    let gop = effective_gop(fps, intra_only, h264_gop);

    if intra_only {
        println!("[wbeam] ALL-INTRA mode: gop=1, every frame is a full IDR");
    }

    match encoder {
        "nvenc264" | "x264" | "openh264" => {
            h264::configure(enc, encoder, bitrate_kbps, nv_preset, intra_only, gop, fps)
        }
        "nvenc265" | "x265" => {
            h265::configure(enc, encoder, bitrate_kbps, nv_preset, intra_only, gop)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{backend_is_hevc, effective_gop};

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

    #[test]
    fn backend_hevc_detection_uses_resolved_backend() {
        assert!(backend_is_hevc("nvenc265"));
        assert!(backend_is_hevc("x265"));
        assert!(!backend_is_hevc("openh264"));
        assert!(!backend_is_hevc("x264"));
        assert!(!backend_is_hevc("nvenc264"));
    }
}
