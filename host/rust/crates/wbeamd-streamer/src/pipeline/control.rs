//! What the daemon can change while the stream runs, as lines on stdin.

use std::io::BufRead;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use gstreamer as gst;
use gstreamer::prelude::*;

use crate::encode::{try_encoder, Encoder, Rate};
use crate::transport::Link;

const MIN_KBPS: u32 = 1_000;
const MAX_KBPS: u32 = 300_000;
/// Width and height that a new picture size may have.
const SIDES: std::ops::RangeInclusive<u32> = 64..=8192;

/// Where the size of the picture is set, and what has to cope with it.
pub(super) struct Scaled {
    /// The capsfilter in front of the encoder.
    pub caps: gst::Element,
    pub encoder: Encoder,
    pub fps: u32,
    pub nv_preset: String,
}

pub(crate) struct Control {
    rate: Mutex<Rate>,
    link: Arc<Link>,
    scaled: Scaled,
}

/// The new limit of a `bitrate <kbit/s>` line. None for every other line.
fn bitrate_of(line: &str) -> Option<u32> {
    let value = line.trim().strip_prefix("bitrate ")?;
    let kbps: u32 = value.trim().parse().ok()?;
    Some(kbps.clamp(MIN_KBPS, MAX_KBPS))
}

impl Control {
    pub(super) fn new(rate: Rate, link: Arc<Link>, scaled: Scaled) -> Arc<Self> {
        Arc::new(Self { rate: Mutex::new(rate), link, scaled })
    }

    fn rate(&self) -> std::sync::MutexGuard<'_, Rate> {
        self.rate.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Where to send the width and height that the picture shall have from now
    /// on, for the view messages of the app. Only the newest of several waiting
    /// sizes counts, and sides are made even. The encoder starts anew with
    /// them; a size that it cannot encode is refused with a line in the log and
    /// the old one stays. The client, told the size only in HELLO, is made to
    /// connect again once a picture of the new size is there. The source may
    /// deliver another size, which is then scaled.
    pub(crate) fn sizes(self: &Arc<Self>) -> mpsc::Sender<(u32, u32)> {
        let (sender, wanted) = mpsc::channel::<(u32, u32)>();
        let control = Arc::clone(self);
        thread::spawn(move || {
            while let Ok(mut size) = wanted.recv() {
                // Only the last of several counts.
                while let Ok(newer) = wanted.try_recv() {
                    size = newer;
                }
                control.resize(size.0, size.1);
            }
        });
        sender
    }

    fn resize(&self, width: u32, height: u32) {
        // The encoders take only even sides.
        let (width, height) = (width & !1, height & !1);
        let Scaled { caps, encoder, fps, nv_preset } = &self.scaled;
        let mut wanted = caps.property::<gst::Caps>("caps");
        let now = wanted
            .structure(0)
            .map(|now| (now.get::<i32>("width"), now.get::<i32>("height")));
        if matches!(now, Some((Ok(w), Ok(h))) if (w, h) == (width as i32, height as i32)) {
            return;
        }
        let kbps = self.rate().kbps();
        let refusal = if SIDES.contains(&width) && SIDES.contains(&height) {
            try_encoder(encoder, width, height, *fps, kbps, nv_preset).err()
        } else {
            Some("no picture can have this size".to_string())
        };
        if let Some(why) = refusal {
            eprintln!("[wbeam] The picture keeps its size, because it cannot be encoded at {width}x{height}: {why}");
            return;
        }
        if let Some(wanted) = wanted.make_mut().structure_mut(0) {
            wanted.set("width", width as i32);
            wanted.set("height", height as i32);
        }
        caps.set_property("caps", wanted);
        println!("[wbeam] picture size now {width}x{height}");
    }

    /// What the sender needs to know of the pipeline.
    pub(crate) fn link(&self) -> Arc<Link> {
        Arc::clone(&self.link)
    }

    /// Follow the lines until the input ends.
    fn obey(&self, input: impl BufRead) {
        for line in input.lines() {
            let Ok(line) = line else {
                return;
            };
            if let Some(kbps) = bitrate_of(&line) {
                self.rate().set(kbps);
            }
        }
    }

    pub(crate) fn listen(self: &Arc<Self>, lines: mpsc::Receiver<String>) {
        let control = Arc::clone(self);
        thread::spawn(move || lines.iter().for_each(|line| control.obey(line.as_bytes())));
    }
}

/// Reads what the service says, from the start on: it may die while the user
/// still picks a screen. `gone` is called when the input ends after the
/// service's `attached`; by hand the input may end at any time.
pub(crate) fn read_service(
    input: impl BufRead + Send + 'static,
    gone: impl FnOnce() + Send + 'static,
) -> mpsc::Receiver<String> {
    let (lines, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut attached = false;
        for line in input.lines().map_while(Result::ok) {
            attached |= line == "attached";
            // Nothing listens yet while the capture is being prepared.
            let _ = lines.send(line);
        }
        if attached {
            gone();
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{configure_encoder, runs_here, Kind};
    use gstreamer_app as gst_app;

    #[test]
    fn only_bitrate_lines_count() {
        assert_eq!(bitrate_of("bitrate 12000"), Some(12_000));
        assert_eq!(bitrate_of("bitrate 5"), Some(MIN_KBPS));
        for line in ["", "bitrate", "bitrate fast", "size 1x1", "bitrate12000"] {
            assert_eq!(bitrate_of(line), None, "{line:?}");
        }
    }

    #[test]
    fn the_end_of_the_input_counts_only_after_the_service_attached() {
        for (input, ends) in [("attached\nbitrate 5000\n", true), ("bitrate 5000\n", false), ("", false)] {
            let (gone, was) = mpsc::channel();
            let lines: Vec<String> = read_service(input.as_bytes(), move || gone.send(()).unwrap())
                .iter()
                .collect();
            assert_eq!(lines.len(), input.lines().count());
            // Without a call the sender is dropped unused.
            assert_eq!(was.recv().is_ok(), ends, "{input:?}");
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
            (Kind::Nvenc, "nvcudah264enc"),
            (Kind::Nvenc, "nvcudah265enc"),
            (Kind::Nvenc, "nvh264enc"),
            (Kind::Nvenc, "nvh265enc"),
            (Kind::Va, "vah264enc"),
            (Kind::Va, "vah265enc"),
        ] {
            let encoder = Encoder { kind, hevc: factory.contains("265"), factory: factory.into() };
            if !runs_here(&encoder) {
                continue;
            }
            let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
            let (src, enc, sink) = (make("appsrc"), make(factory), make("appsink"));
            let rate = configure_encoder(&enc, &encoder, 1_000, 60, "p4", false, 0);
            let format = encoder.raw_format();
            let scaled = Scaled {
                caps: make("capsfilter"),
                encoder,
                fps: 60,
                nv_preset: "p4".into(),
            };
            let control = Control::new(rate, Default::default(), scaled);
            let pipeline = gst::Pipeline::new();
            pipeline.add_many([&src, &enc, &sink]).unwrap();
            gst::Element::link_many([&src, &enc, &sink]).unwrap();
            let src = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
            let sink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
            sink.set_sync(false);
            src.set_format(gst::Format::Time);
            src.set_caps(Some(
                &gst::Caps::builder("video/x-raw")
                    .field("format", format)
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
                // A busy computer can take long for one of these noisy pictures.
                std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_seconds(2)))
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
