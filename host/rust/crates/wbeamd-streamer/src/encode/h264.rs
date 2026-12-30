use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use gstreamer as gst;

use super::idle_credit;
use super::props::set;
use super::{threads, Kind};

/// How much of the bitrate one sudden change may use up at once, here and in the
/// hardware encoders. A full page of new text needs about 1.5 s worth at
/// 10 Mbit/s to be sharp in its first frame.
pub(super) const BURST_MS: u32 = 1_500;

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
    kind: Kind,
    limit_kbps: &Arc<AtomicU32>,
    nv_preset: &str,
    intra_only: bool,
    gop: u32,
    fps: u32,
) {
    let bitrate_kbps = limit_kbps.load(Ordering::Relaxed);
    if kind == Kind::Nvenc {
        set(enc, "bitrate", bitrate_kbps);
        set(enc, "max-bitrate", bitrate_kbps * 3 / 2);
        set(enc, "rc-mode", "vbr");
        set(enc, "preset", nv_preset);
        set(enc, "gop-size", gop);
        set(enc, "bframes", 0u32);
        set(enc, "zerolatency", true);
        set(enc, "aud", true);
        set(enc, "repeat-sequence-header", true);
        return;
    }

    if kind == Kind::OpenH264 {
        set(enc, "bitrate", bitrate_kbps * 1000);
        set(enc, "max-bitrate", bitrate_kbps * 1500);
        set(enc, "rate-control", "bitrate");
        set(enc, "usage-type", "screen");
        set(enc, "complexity", "low");
        // Skipping leaves out most frames of a scroll, so it would jump.
        set(enc, "enable-frame-skip", false);
        set(enc, "multi-thread", threads());
        set(enc, "slice-mode", "n-slices");
        set(enc, "num-slices", threads());
        // Left unset, openh264 keeps screen content between 26 and 35, and then
        // sends far more than the limit when much of the picture changes.
        set(enc, "qp-min", 26u32);
        set(enc, "qp-max", 51u32);
        set(enc, "gop-size", gop);
        set(enc, "min-force-key-unit-interval", 1_000_000_000u64);
        println!(
            "[wbeam] openh264 config: rate-control=bitrate usage-type=screen complexity=low threads={}",
            threads()
        );
        return;
    }

    #[cfg(windows)]
    if kind == Kind::MediaFoundation {
        set(enc, "bitrate", bitrate_kbps);
        set(enc, "low-latency", true);
        set(enc, "bframes", 0u32);
        set(enc, "gop-size", gop);
        return;
    }

    // x264 software fallback.
    // The bitrate is a ceiling here, not a target. With a constant bitrate each
    // frame gets the same small share, and a desktop that changes and then stands
    // still sends no further frames to sharpen it: new text stayed unreadable.
    set(enc, "bitrate", bitrate_kbps);
    set(enc, "pass", "qual");
    set(enc, "quantizer", x264_quality(bitrate_kbps));
    set(enc, "vbv-buf-capacity", BURST_MS);
    idle_credit::attach(enc, Arc::clone(limit_kbps), BURST_MS, fps);
    set(enc, "speed-preset", "ultrafast");
    set(enc, "tune", "zerolatency");
    set(enc, "threads", threads());
    set(enc, "byte-stream", true);
    println!(
        "[wbeam] x264 config: speed-preset=ultrafast tune=zerolatency bframes=0 cabac=0 ref=1"
    );
    set(enc, "key-int-max", gop);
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
    use crate::encode::{configure_encoder, Encoder};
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

    /// The encoded frames of pictures shown at the given times, one `Vec` for
    /// each that the encoder did not leave out.
    fn frames(
        kind: Kind,
        bitrate_kbps: u32,
        pictures: impl IntoIterator<Item = (u64, Vec<u8>)>,
    ) -> Vec<Vec<u8>> {
        let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
        let factory = if kind == Kind::X264 { "x264enc" } else { "openh264enc" };
        let (src, enc, sink) = (make("appsrc"), make(factory), make("appsink"));
        let encoder = Encoder { kind, hevc: false, factory: factory.into() };
        configure_encoder(&enc, &encoder, bitrate_kbps, 60, "p2", false, 600);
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
            // The budget follows the clock where that is ahead of the timestamps.
            // Far ahead of it, the result does not depend on how busy we are.
            let time = gst::ClockTime::from_seconds(3_600) + gst::ClockTime::from_mseconds(time_ms);
            buffer.get_mut().unwrap().set_pts(time);
            src.push_buffer(buffer).unwrap();
        }
        src.end_of_stream().unwrap();
        let frames = std::iter::from_fn(|| sink.pull_sample().ok())
            .map(|sample| sample.buffer().unwrap().map_readable().unwrap().to_vec())
            .collect();
        pipeline.set_state(gst::State::Null).unwrap();
        frames
    }

    /// Sizes of the frames of x264.
    fn encode(
        bitrate_kbps: u32,
        pictures: impl IntoIterator<Item = (u64, Vec<u8>)>,
    ) -> Vec<usize> {
        frames(Kind::X264, bitrate_kbps, pictures).iter().map(Vec::len).collect()
    }

    /// The brightness of the last picture, as a device decodes the stream.
    fn last_picture(stream: &[Vec<u8>]) -> Vec<u8> {
        let pipeline = gst::parse::launch(
            "appsrc name=src format=time caps=video/x-h264,stream-format=byte-stream,alignment=au \
             ! h264parse ! openh264dec ! appsink name=sink sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let src = pipeline.by_name("src").unwrap().downcast::<gst_app::AppSrc>().unwrap();
        let sink = pipeline.by_name("sink").unwrap().downcast::<gst_app::AppSink>().unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        for frame in stream {
            src.push_buffer(gst::Buffer::from_slice(frame.clone())).unwrap();
        }
        src.end_of_stream().unwrap();
        let last = std::iter::from_fn(|| sink.pull_sample().ok()).last().unwrap();
        pipeline.set_state(gst::State::Null).unwrap();
        let info = gstreamer_video::VideoInfo::from_caps(last.caps().unwrap()).unwrap();
        let buffer = last.buffer().unwrap().map_readable().unwrap();
        let stride = info.stride()[0] as usize;
        buffer.chunks(stride).take(HEIGHT).flat_map(|line| line[..WIDTH].to_vec()).collect()
    }

    /// Mean difference of the brightness, 0 to 255.
    fn error(picture: &[u8], frame: &[u8]) -> f64 {
        let sum: u64 = picture.iter().zip(frame).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        sum as f64 / picture.len() as f64
    }

    /// The page `lines` further down, as when text scrolls.
    fn scrolled(seed: u32, lines: usize) -> Vec<u8> {
        let mut frame = page(seed);
        frame[..WIDTH * HEIGHT].rotate_left(WIDTH * (lines % HEIGHT));
        frame
    }

    fn installed(factory: &str) -> bool {
        gst::init().unwrap();
        let found = gst::ElementFactory::find(factory).is_some();
        if !found {
            eprintln!("skipped: {factory} is not installed");
        }
        found
    }

    #[test]
    fn a_scroll_on_openh264_loses_hardly_a_frame_and_keeps_the_limit() {
        if !installed("openh264enc") {
            return;
        }
        let moving = (0..180u64).map(|n| (n * 1_000 / 60, scrolled(1, n as usize * 8)));
        let frames = frames(Kind::OpenH264, 4_000, moving);
        let total: usize = frames.iter().map(Vec::len).sum();
        let limit = 4_000_000 / 8 * 3;
        println!("{} frames, {total} bytes in 3 s, limit {limit}", frames.len());
        // The first pictures are large, which some frames pay back.
        assert!(frames.len() >= 140, "{} of 180 frames", frames.len());
        assert!(total < limit, "{total} bytes for a limit of {limit}");
    }

    /// A grey page with a quarter of it in noise of 8 by 8 dots, in colour.
    fn busy(seed: u32) -> Vec<u8> {
        let mut frame = vec![128u8; FRAME];
        let mut state = seed;
        let mut random = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let (half, chroma) = (WIDTH / 2, WIDTH * HEIGHT / 4);
        for y in (0..HEIGHT / 2).step_by(8) {
            for x in (0..WIDTH / 2).step_by(8) {
                let [luma, u, v] = [random(), random(), random()];
                for row in 0..8 {
                    frame[(y + row) * WIDTH + x..][..8].fill(luma);
                }
                for row in 0..4 {
                    let at = WIDTH * HEIGHT + (y / 2 + row) * half + x / 2;
                    frame[at..][..4].fill(u);
                    frame[at + chroma..][..4].fill(v);
                }
            }
        }
        frame
    }

    #[test]
    fn openh264_keeps_a_low_limit_by_leaving_out_as_many_frames_as_it_takes() {
        if !installed("openh264enc") {
            return;
        }
        let moving = (0..180).map(|n| (n * 1_000 / 60, busy(n as u32 + 1)));
        let frames = frames(Kind::OpenH264, 2_000, moving);
        let total: usize = frames.iter().map(Vec::len).sum();
        let limit = 2_000_000 / 8 * 3;
        println!("{} frames, {total} bytes in 3 s, limit {limit}", frames.len());
        assert!(total < limit * 13 / 10, "{total} bytes for a limit of {limit}");
        // Coarse ones, so that there are enough to follow what happens.
        assert!(frames.len() >= 3 * 15, "only {} frames", frames.len());
    }

    #[test]
    fn new_text_on_openh264_gets_sharp_once_the_picture_stands() {
        if !installed("openh264enc") {
            return;
        }
        // A still page is repeated: every 50 ms at first, as EVDI does, then 100 ms.
        let times = (0..10u64).map(|n| n * 50).chain((1..11).map(|n| 450 + n * 100));
        let shown = times.map(|ms| (ms, page(1)));
        let stream = frames(Kind::OpenH264, 4_000, shown);
        let first = error(&page(1), &last_picture(&stream[..1]));
        let last = error(&page(1), &last_picture(&stream));
        println!("error {first:.1} in the first frame, {last:.1} after {} frames", stream.len());
        assert!(last < 4.0, "still blurred: {last:.1}");
    }

    #[test]
    fn the_picture_keeps_moving_after_a_new_page_on_x264() {
        if !installed("x264enc") {
            return;
        }
        // A new page is opened after a still moment, and the pointer moves on it.
        let moving = (0..60).map(|n| {
            let mut frame = page(2);
            for row in 300..316 {
                frame[row * WIDTH + n * 8..][..16].fill(0);
            }
            (2_000 + n as u64 * 1_000 / 60, frame)
        });
        let sizes = encode(4_000, std::iter::once((0, page(1))).chain(moving));
        assert!(sizes[1] > 4_000_000 / 8 / 4, "the page is no burst: {} bytes", sizes[1]);
        assert_eq!(sizes.len(), 61, "frames were left out");
    }

    #[test]
    fn every_new_page_on_a_still_desktop_is_sharp_in_its_first_frame() {
        if !installed("x264enc") {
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
        if !installed("x264enc") {
            return;
        }
        // After a pause that fills the budget, every frame is entirely new.
        let still = (0..5).map(|n| (n * 1_000, page(1)));
        let moving = (0..180).map(|n| (5_000 + n * 1_000 / 60, page(n as u32 + 2)));
        let total: usize = encode(10_000, still.chain(moving))[5..].iter().sum();
        let limit = 10_000_000 / 8 * 3;
        let burst = 10_000_000 / 8 * BURST_MS as usize / 1_000;
        println!("{total} bytes in 3 s, limit {limit} plus a burst of {burst}");
        assert!(total < (limit + burst) * 11 / 10, "{total} bytes for a limit of {limit}");
        assert!(total > limit * 8 / 10, "only {total} bytes of {limit} are used");
    }
}
