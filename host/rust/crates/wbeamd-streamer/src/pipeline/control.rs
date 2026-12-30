//! What the daemon can change while the stream runs, as lines on stdin.

use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::thread;

use crate::encode::Rate;
use crate::transport::Link;

const MIN_KBPS: u32 = 1_000;
const MAX_KBPS: u32 = 300_000;

pub(crate) struct Control {
    rate: Mutex<Rate>,
    link: Arc<Link>,
}

/// The new limit of a `bitrate <kbit/s>` line. None for every other line.
fn bitrate_of(line: &str) -> Option<u32> {
    let value = line.trim().strip_prefix("bitrate ")?;
    let kbps: u32 = value.trim().parse().ok()?;
    Some(kbps.clamp(MIN_KBPS, MAX_KBPS))
}

impl Control {
    pub(super) fn new(rate: Rate, link: Arc<Link>) -> Arc<Self> {
        Arc::new(Self { rate: Mutex::new(rate), link })
    }

    /// What the sender needs to know of the pipeline.
    pub(crate) fn link(&self) -> Arc<Link> {
        Arc::clone(&self.link)
    }

    /// Follow the lines until the input ends, which stops nothing else.
    fn obey(&self, input: impl BufRead) {
        for line in input.lines() {
            let Ok(line) = line else {
                return;
            };
            if let Some(kbps) = bitrate_of(&line) {
                self.rate
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .set(kbps);
            }
        }
    }

    pub(crate) fn listen_stdin(self: &Arc<Self>) {
        let control = Arc::clone(self);
        thread::spawn(move || control.obey(std::io::stdin().lock()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{configure_encoder, Encoder, Kind};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;

    #[test]
    fn only_bitrate_lines_count() {
        assert_eq!(bitrate_of("bitrate 12000"), Some(12_000));
        assert_eq!(bitrate_of("bitrate 5"), Some(MIN_KBPS));
        for line in ["", "bitrate", "bitrate fast", "size 1x1", "bitrate12000"] {
            assert_eq!(bitrate_of(line), None, "{line:?}");
        }
    }

    /// Noise, which is far more than any limit here.
    fn noise(seed: u32) -> gst::Buffer {
        let mut state = seed;
        let mut frame = vec![128u8; 320 * 240 * 3 / 2];
        for luma in &mut frame[..320 * 240] {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *luma = (state >> 24) as u8;
        }
        gst::Buffer::from_slice(frame)
    }

    #[test]
    fn a_bitrate_line_changes_every_running_encoder() {
        gst::init().unwrap();
        for (kind, factory) in [
            (Kind::X264, "x264enc"),
            (Kind::X265, "x265enc"),
            (Kind::OpenH264, "openh264enc"),
        ] {
            if gst::ElementFactory::find(factory).is_none() {
                eprintln!("skipped: {factory} is not installed");
                continue;
            }
            let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
            let (src, enc, sink) = (make("appsrc"), make(factory), make("appsink"));
            let encoder = Encoder { kind, hevc: kind == Kind::X265, factory: factory.into() };
            let rate = configure_encoder(&enc, &encoder, 1_000, 60, "p4", false, 0);
            let control = Control::new(rate, Default::default());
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
                    .field("width", 320)
                    .field("height", 240)
                    .field("framerate", gst::Fraction::new(60, 1))
                    .build(),
            ));
            pipeline.set_state(gst::State::Playing).unwrap();

            // Bytes of one second of video.
            let second = |from: u64| -> usize {
                for n in from..from + 60 {
                    let mut frame = noise(n as u32);
                    let time = gst::ClockTime::from_useconds(n * 1_000_000 / 60);
                    frame.get_mut().unwrap().set_pts(time);
                    src.push_buffer(frame).unwrap();
                }
                std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_mseconds(500)))
                    .map(|sample| sample.buffer().unwrap().size())
                    .sum()
            };
            second(0);
            let low = second(60);
            control.obey("unknown\nbitrate 100000\n".as_bytes());
            second(120);
            let high = second(180);
            pipeline.set_state(gst::State::Null).unwrap();
            assert!(high > low * 3 / 2, "{factory}: {low} bytes a second, then {high}");
        }
    }
}
