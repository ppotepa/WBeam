//! Encoder component registry and dispatch.
//!
//! This module exposes stable helper functions used by pipeline construction
//! while delegating concrete backend logic to per-codec components.

use anyhow::Result;
use gstreamer as gst;

mod h264;
mod h265;
mod idle_credit;
mod props;
mod rawpng;
mod selector;

/// Returns `true` when the resolved concrete encoder backend emits HEVC/H.265.
pub fn backend_is_hevc(encoder: &str) -> bool {
    matches!(encoder, "nvenc265" | "x265")
}

/// Returns `true` when the requested encoder mode is PNG frames.
pub fn is_png(encoder: &str) -> bool {
    encoder == "rawpng"
}

/// Resolve concrete GStreamer encoder backend from requested mode.
///
/// `h264`   -> first available of `nvenc264`, `mf264` (Windows), `x264`, `openh264`
/// `h265`   -> `nvenc265` if available, else `x265`, else an error
/// `rawpng` -> `rawpng`
///
/// Legacy aliases: `nvenc265` and `x265` map to `h265`; `auto` and `nvenc` do
/// too, but take H.264 when there is no H.265 encoder.
/// Legacy `openh264` maps to the H.264 encoder family.
pub fn pick_encoder(requested: &str) -> Result<&'static str> {
    selector::pick_encoder(requested, |name| {
        gst::ElementFactory::find(name).is_some()
    })
}

#[cfg(windows)]
pub(crate) fn available_h264_encoders() -> impl Iterator<Item = &'static str> {
    selector::available_h264_encoders(|factory| gst::ElementFactory::find(factory).is_some())
}

/// Compute the effective GOP length used by all encoder backends.
pub fn effective_gop(fps: u32, intra_only: bool, h264_gop: u32) -> u32 {
    if intra_only {
        1
    } else if h264_gop > 0 {
        h264_gop
    } else {
        (fps / 8).max(6)
    }
}

/// Apply bitrate/GOP/tuning parameters to the chosen encoder backend.
///
/// The x264, x265 and NVIDIA encoders get no `min-force-key-unit-interval`.
/// Their timestamps start at 1000 hours, and GStreamer 1.22 records a request on
/// the first frame as made that far in the future and then ignores every later
/// one. The first frame always carries such a request (wake probe). openh264enc
/// does not shift its timestamps and keeps the interval.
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
        "nvenc264" | "mf264" | "x264" | "openh264" => {
            h264::configure(enc, encoder, bitrate_kbps, nv_preset, intra_only, gop, fps)
        }
        "nvenc265" | "x265" => {
            h265::configure(enc, encoder, bitrate_kbps, nv_preset, intra_only, gop)
        }
        "rawpng" => rawpng::configure(enc),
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
    fn effective_gop_falls_back_to_fps_based_default() {
        assert_eq!(effective_gop(60, false, 0), 7);
        assert_eq!(effective_gop(30, false, 0), 6);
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
