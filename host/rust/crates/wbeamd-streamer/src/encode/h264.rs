use gstreamer as gst;

use super::idle_credit;
use super::props::set;

/// How much of the bitrate one sudden change may use up at once. A full page of
/// new text needs about 1.5 s worth at 10 Mbit/s to be sharp in its first frame.
const X264_BURST_MS: u32 = 1_500;

/// x264 constant quality, lower is better: 23 keeps small text crisp, and a
/// higher bitrate setting buys a visibly better picture.
fn x264_quality(bitrate_kbps: u32) -> u32 {
    match bitrate_kbps {
        0..=25_000 => 23,
        25_001..=60_000 => 20,
        _ => 17,
    }
}

pub(super) fn configure(
    enc: &gst::Element,
    backend: &str,
    bitrate_kbps: u32,
    nv_preset: &str,
    intra_only: bool,
    gop: u32,
    fps: u32,
) {
    if backend == "nvenc264" {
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

    if backend == "openh264" {
        set(enc, "bitrate", bitrate_kbps * 1000);
        set(enc, "max-bitrate", bitrate_kbps * 1500);
        set(enc, "rate-control", "bitrate");
        set(enc, "usage-type", "screen");
        set(enc, "complexity", "low");
        set(enc, "enable-frame-skip", true);
        set(enc, "gop-size", gop);
        set(enc, "min-force-key-unit-interval", 1_000_000_000u64);
        println!(
            "[wbeam] openh264 config: rate-control=bitrate usage-type=screen complexity=low"
        );
        return;
    }

    // x264 software fallback.
    // The bitrate is a ceiling here, not a target. With a constant bitrate each
    // frame gets the same small share, and a desktop that changes and then stands
    // still sends no further frames to sharpen it: new text stayed unreadable.
    set(enc, "bitrate", bitrate_kbps);
    set(enc, "pass", "qual");
    set(enc, "quantizer", x264_quality(bitrate_kbps));
    set(enc, "vbv-buf-capacity", X264_BURST_MS);
    idle_credit::attach(enc, bitrate_kbps, X264_BURST_MS, fps);
    set(enc, "speed-preset", "ultrafast");
    set(enc, "tune", "zerolatency");
    set(enc, "byte-stream", true);
    println!(
        "[wbeam] x264 config: speed-preset=ultrafast tune=zerolatency bframes=0 cabac=0 ref=1"
    );
    set(enc, "key-int-max", gop);
    // No min-force-key-unit-interval: GStreamer 1.22 records a request on the
    // first x264enc frame as made 1000 hours in the future, and would then ignore
    // every later one. The first frame always carries such a request (wake probe).
    let option_str = if intra_only {
        "bframes=0:cabac=0:ref=1:8x8dct=0:no-open-gop=1:scenecut=0"
    } else {
        // scenecut=10: more sensitive to scene changes (text on static bg),
        // ensuring the encoder emits an IDR quickly rather than buffering
        // the change until the next GOP boundary.
        "bframes=0:cabac=0:ref=1:8x8dct=0:no-open-gop=1:scenecut=10"
    };
    set(enc, "option-string", option_str);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;

    const WIDTH: usize = 1280;
    const HEIGHT: usize = 720;
    const FRAME: usize = WIDTH * HEIGHT * 3 / 2;

    /// Dark strokes on white, about as hard to encode as a page of small text.
    fn page(seed: u32) -> Vec<u8> {
        let mut frame = vec![128u8; FRAME];
        let mut state = seed;
        for y in 0..HEIGHT {
            for x in (0..WIDTH).step_by(2) {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let ink = y % 16 < 10 && state >> 30 == 0;
                frame[y * WIDTH + x..][..2].fill(if ink { 30 } else { 235 });
            }
        }
        frame
    }

    /// Sizes of the encoded frames for pictures shown at the given times.
    fn encode(
        bitrate_kbps: u32,
        pictures: impl IntoIterator<Item = (u64, Vec<u8>)>,
    ) -> Vec<usize> {
        let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
        let (src, enc, sink) = (make("appsrc"), make("x264enc"), make("appsink"));
        configure(&enc, "x264", bitrate_kbps, "p2", false, 1_000, 60);
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &enc, &sink]).unwrap();
        gst::Element::link_many([&src, &enc, &sink]).unwrap();
        let src = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
        let sink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
        sink.set_sync(false);
        src.set_format(gst::Format::Time);
        src.set_caps(Some(
            &gst::Caps::builder("video/x-raw")
                .field("format", "I420")
                .field("width", WIDTH as i32)
                .field("height", HEIGHT as i32)
                .field("framerate", gst::Fraction::new(60, 1))
                .build(),
        ));
        pipeline.set_state(gst::State::Playing).unwrap();
        for (time_ms, picture) in pictures {
            let mut buffer = gst::Buffer::from_slice(picture);
            let time = gst::ClockTime::from_mseconds(time_ms);
            buffer.get_mut().unwrap().set_pts(time);
            src.push_buffer(buffer).unwrap();
        }
        src.end_of_stream().unwrap();
        let sizes = std::iter::from_fn(|| sink.pull_sample().ok())
            .map(|sample| sample.buffer().unwrap().size())
            .collect();
        pipeline.set_state(gst::State::Null).unwrap();
        sizes
    }

    fn has_x264() -> bool {
        gst::init().unwrap();
        let found = gst::ElementFactory::find("x264enc").is_some();
        if !found {
            eprintln!("skipped: x264enc is not installed");
        }
        found
    }

    #[test]
    fn every_new_page_on_a_still_desktop_is_sharp_in_its_first_frame() {
        if !has_x264() {
            return;
        }
        // A page is opened every three seconds and repeated once a second.
        let shown = (0..7u64).flat_map(|n| {
            [0, 1_000, 2_000].map(|ms| (n * 3_000 + ms, page(n as u32 + 1)))
        });
        let sizes = encode(10_000, shown);
        let average = 10_000_000 / 8 / 60;
        for (n, page) in sizes.chunks(3).enumerate() {
            assert!(page[0] > 10 * average, "page {n} squeezed into {} bytes", page[0]);
            assert!(page[2] * 3 < page[0], "still page {n} costs {} bytes", page[2]);
        }
    }

    #[test]
    fn the_bitrate_stays_the_limit() {
        if !has_x264() {
            return;
        }
        // After a pause that fills the budget, every frame is entirely new.
        let still = (0..5).map(|n| (n * 1_000, page(1)));
        let moving = (0..180).map(|n| (5_000 + n * 1_000 / 60, page(n as u32 + 2)));
        let total: usize = encode(10_000, still.chain(moving))[5..].iter().sum();
        let limit = 10_000_000 / 8 * 3;
        let burst = 10_000_000 / 8 * X264_BURST_MS as usize / 1_000;
        println!("{total} bytes in 3 s, limit {limit} plus a burst of {burst}");
        assert!(total < (limit + burst) * 11 / 10, "{total} bytes for a limit of {limit}");
        assert!(total > limit * 8 / 10, "only {total} bytes of {limit} are used");
    }
}
