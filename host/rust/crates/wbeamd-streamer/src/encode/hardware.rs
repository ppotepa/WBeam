//! Intel and AMD: VA-API, and Vulkan Video as the last try. Low delay: no
//! B-frames, one reference, no lookahead. Not tried on real hardware yet.

use gstreamer as gst;

use super::props::set;

/// What one sudden change may use up at once, as for x264.
pub(super) fn burst_kbit(bitrate_kbps: u32) -> u32 {
    bitrate_kbps.saturating_add(bitrate_kbps / 2)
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
