//! Graphics cards: NVENC for NVIDIA; VA-API, with Vulkan Video as the last try,
//! for Intel and AMD. Low delay: no B-frames, one reference, no lookahead.
//! The VA-API and Vulkan settings have not run on real hardware yet.

use gstreamer as gst;
use gstreamer::prelude::*;

use super::props::set;

/// What one sudden change may use up at once, as for x264.
pub(super) fn burst_kbit(bitrate_kbps: u32) -> u32 {
    bitrate_kbps.saturating_add(bitrate_kbps / 2)
}

/// `nvcudah26xenc`, the current element, has a tuning for low delay. The older
/// `nvh26xenc` has not, and newer NVIDIA drivers refuse all its presets.
fn is_current_nvenc(enc: &gst::Element) -> bool {
    enc.find_property("tune").is_some()
}

pub(super) fn nvenc_rate(enc: &gst::Element, bitrate_kbps: u32) {
    set(enc, "bitrate", bitrate_kbps);
    set(enc, "max-bitrate", bitrate_kbps * 3 / 2);
    if is_current_nvenc(enc) {
        set(enc, "vbv-buffer-size", burst_kbit(bitrate_kbps));
    }
}

pub(super) fn configure_nvenc(enc: &gst::Element, bitrate_kbps: u32, gop: u32, preset: &str) {
    nvenc_rate(enc, bitrate_kbps);
    set(enc, "preset", preset);
    set(enc, "gop-size", gop);
    set(enc, "aud", true);
    if is_current_nvenc(enc) {
        set(enc, "tune", "ultra-low-latency");
        set(enc, "rate-control", "vbr");
        set(enc, "b-frames", 0u32);
        set(enc, "zero-reorder-delay", true);
    } else {
        set(enc, "rc-mode", "vbr");
        set(enc, "bframes", 0u32);
        set(enc, "zerolatency", true);
        set(enc, "repeat-sequence-header", true);
    }
}

pub(super) fn configure_va(enc: &gst::Element, bitrate_kbps: u32, gop: u32) {
    // Not every driver has a variable bitrate; it keeps the constant one then.
    set(enc, "rate-control", "cbr");
    set(enc, "rate-control", "vbr");
    set(enc, "target-percentage", 100u32);
    set(enc, "bitrate", bitrate_kbps);
    set(enc, "cpb-size", burst_kbit(bitrate_kbps));
    // 1 is the best picture, 7 the fastest.
    set(enc, "target-usage", 6u32);
    set(enc, "b-frames", 0u32);
    set(enc, "ref-frames", 1u32);
    set(enc, "key-int-max", gop);
    set(enc, "aud", true);
}

pub(super) fn configure_vulkan(enc: &gst::Element, bitrate_kbps: u32, gop: u32) {
    set(enc, "rate-control", "cbr");
    set(enc, "rate-control", "vbr");
    set(enc, "bitrate", bitrate_kbps);
    set(enc, "b-frames", 0u32);
    set(enc, "num-ref-frames", 1u32);
    set(enc, "idr-period", gop);
    set(enc, "aud", true);
}
