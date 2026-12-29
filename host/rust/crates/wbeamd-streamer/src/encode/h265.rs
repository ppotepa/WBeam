use gstreamer as gst;

use super::props::set;

const X265_MAX_BITRATE_KBPS: u32 = 100_000;

pub(super) fn configure(
    enc: &gst::Element,
    backend: &str,
    bitrate_kbps: u32,
    nv_preset: &str,
    intra_only: bool,
    gop: u32,
) {
    if backend == "nvenc265" {
        set(enc, "bitrate", bitrate_kbps);
        set(enc, "max-bitrate", bitrate_kbps * 3 / 2);
        set(enc, "rc-mode", "vbr");
        set(enc, "preset", nv_preset);
        set(enc, "gop-size", gop);
        set(enc, "bframes", 0u32);
        set(enc, "zerolatency", true);
        set(enc, "aud", true);
        set(enc, "repeat-sequence-header", true);
        set(enc, "min-force-key-unit-interval", 1_000_000_000u64);
        return;
    }

    // x265 software fallback.
    let safe_bitrate = bitrate_kbps.min(X265_MAX_BITRATE_KBPS);
    if safe_bitrate != bitrate_kbps {
        println!(
            "[wbeam] clamping x265 bitrate from {} to {} kbps (backend safety)",
            bitrate_kbps, safe_bitrate
        );
    }
    set(enc, "bitrate", safe_bitrate);
    set(enc, "speed-preset", "ultrafast");
    set(enc, "tune", "zerolatency");
    set(enc, "key-int-max", gop);
    // No min-force-key-unit-interval, for the reason given for x264.
    let option_str = if intra_only {
        "bframes=0:no-open-gop=1:scenecut=0:strong-intra-smoothing=0"
    } else {
        // scenecut=10: more sensitive to scene changes (text on static bg),
        // ensuring the encoder emits an IDR quickly rather than buffering
        // the change until the next GOP boundary.
        "bframes=0:no-open-gop=1:strong-intra-smoothing=0:scenecut=10"
    };
    set(enc, "option-string", option_str);
}
