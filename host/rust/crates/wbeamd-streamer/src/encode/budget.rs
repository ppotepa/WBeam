//! Keeps what an encoder puts out within the data rate, for every encoder: not
//! all hold their limit when much of the picture changes. What came out fills a
//! bucket that drains at the rate. While too much is in it, captured frames are
//! left out before they are encoded, so fewer pictures come but each in time.
//! The one left out last is kept: when nothing newer comes, it is encoded once
//! it fits, so a still screen shows where the movement ended.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;

/// So many milliseconds of the rate may be on their way before frames are left
/// out, for an encoder that does not hold its limit by itself.
pub(super) const SOON_MS: u32 = 150;
/// What goes beyond that for longer than this is not paid back.
const PAID_BACK_MS: i64 = 1_350;
/// The wait for a newer frame before the one left out is encoded.
const LAST_FRAME_WAIT: Duration = Duration::from_millis(50);

/// kbit/s are bytes per 8 ms.
fn per_second(bitrate_kbps: u32) -> i64 {
    i64::from(bitrate_kbps.max(1)) * 125
}

struct Budget<F> {
    /// How long what is on its way may take, in milliseconds of the rate.
    allowed_ms: i64,
    /// Bytes that came out and that the rate has not carried off yet.
    owed: i64,
    /// Up to when that is drained, by the time of the frames and by the clock.
    drained: Option<(i64, Instant)>,
    /// A full picture was asked for.
    asked: bool,
    /// The frame left out, and since when.
    held: Option<(Instant, F)>,
}

impl<F> Budget<F> {
    fn new(allowed_ms: u32) -> Self {
        Self {
            allowed_ms: i64::from(allowed_ms),
            owed: 0,
            drained: None,
            asked: false,
            held: None,
        }
    }

    fn allowed(&self, bitrate_kbps: u32) -> i64 {
        per_second(bitrate_kbps) * self.allowed_ms / 1_000
    }

    /// Whether the frame that arrives now is encoded.
    fn takes(&mut self, now_ns: i64, now: Instant, bitrate_kbps: u32) -> bool {
        if let Some((last, _)) = self.drained {
            let gone = i128::from((now_ns - last).max(0)) * i128::from(per_second(bitrate_kbps)) / 1_000_000_000;
            self.owed = (self.owed - i64::try_from(gone).unwrap_or(i64::MAX)).max(0);
        }
        self.drained = Some((now_ns, now));
        // Whatever was held is older than this frame.
        self.held = None;
        // Who asked for a full picture cannot show anything without it.
        std::mem::take(&mut self.asked) || self.owed <= self.allowed(bitrate_kbps)
    }

    fn hold(&mut self, now: Instant, frame: F) {
        self.held = Some((now, frame));
    }

    /// How long the frame left out has to wait still, if there is one.
    fn wait(&self, now: Instant, bitrate_kbps: u32) -> Option<Duration> {
        let (since, _) = self.held.as_ref()?;
        if self.asked {
            return Some(Duration::ZERO);
        }
        let over = (self.owed - self.allowed(bitrate_kbps)).max(0);
        let paid = self.drained.map_or(*since, |(_, at)| {
            at + Duration::from_secs_f64(over as f64 / per_second(bitrate_kbps) as f64)
        });
        Some(paid.max(*since + LAST_FRAME_WAIT).saturating_duration_since(now))
    }

    /// The frame left out, once no newer one came and it fits.
    fn release(&mut self, now: Instant, bitrate_kbps: u32) -> Option<F> {
        if !self.wait(now, bitrate_kbps)?.is_zero() {
            return None;
        }
        self.asked = false;
        self.held.take().map(|(_, frame)| frame)
    }

    fn spend(&mut self, bytes: usize, bitrate_kbps: u32) {
        let most = per_second(bitrate_kbps) * (self.allowed_ms + PAID_BACK_MS) / 1_000;
        self.owed = self.owed.saturating_add(bytes as i64).min(most);
    }
}

fn lock<F>(budget: &Mutex<Budget<F>>) -> MutexGuard<'_, Budget<F>> {
    budget.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Returns the count of the frames left out, for whoever reports it.
pub(super) fn attach(enc: &gst::Element, bitrate_kbps: Arc<AtomicU32>, allowed_ms: u32) -> Arc<AtomicU64> {
    let left_out = Arc::new(AtomicU64::new(0));
    let (Some(input), Some(output)) = (enc.static_pad("sink"), enc.static_pad("src")) else {
        return left_out;
    };
    let budget = Arc::new(Mutex::new(Budget::<gst::Buffer>::new(allowed_ms)));
    // Set while the held frame goes in, past the budget.
    let releasing = Arc::new(AtomicBool::new(false));
    let (held, holds) = mpsc::channel::<()>();
    release_held_frames(&input, holds, Arc::clone(&budget), Arc::clone(&bitrate_kbps), Arc::clone(&releasing));
    let (at_input, limit) = (Arc::clone(&budget), Arc::clone(&bitrate_kbps));
    let started = Instant::now();
    let count = Arc::clone(&left_out);
    input.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if releasing.load(Ordering::Relaxed) {
            return gst::PadProbeReturn::Ok;
        }
        let now_ns = super::arrival_ns(started, info);
        let now = Instant::now();
        let mut budget = lock(&at_input);
        if budget.takes(now_ns, now, limit.load(Ordering::Relaxed)) {
            return gst::PadProbeReturn::Ok;
        }
        if let Some(buffer) = info.buffer() {
            budget.hold(now, buffer.clone());
            let _ = held.send(());
        }
        count.fetch_add(1, Ordering::Relaxed);
        gst::PadProbeReturn::Drop
    });
    // A frame of another size or format must not go in after this.
    let changed = Arc::clone(&budget);
    input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::PadProbeData::Event(event)) = &info.data {
            if event.type_() == gst::EventType::Caps {
                lock(&changed).held = None;
            }
        }
        gst::PadProbeReturn::Ok
    });
    // The request for a full picture comes from downstream.
    let asked = Arc::clone(&budget);
    output.add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
        if let Some(gst::PadProbeData::Event(event)) = &info.data {
            if gst_video::UpstreamForceKeyUnitEvent::parse(event).is_ok() {
                lock(&asked).asked = true;
            }
        }
        gst::PadProbeReturn::Ok
    });
    output.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer() {
            lock(&budget).spend(buffer.size(), bitrate_kbps.load(Ordering::Relaxed));
        }
        gst::PadProbeReturn::Ok
    });
    left_out
}

/// Ends with the encoder, whose probe holds the other end of `holds`.
fn release_held_frames(
    input: &gst::Pad,
    holds: mpsc::Receiver<()>,
    budget: Arc<Mutex<Budget<gst::Buffer>>>,
    bitrate_kbps: Arc<AtomicU32>,
    releasing: Arc<AtomicBool>,
) {
    let input = input.downgrade();
    thread::spawn(move || {
        for () in holds {
            loop {
                let limit = bitrate_kbps.load(Ordering::Relaxed);
                let Some(wait) = lock(&budget).wait(Instant::now(), limit) else {
                    break;
                };
                if !wait.is_zero() {
                    // Not for long at once: the rate may change meanwhile.
                    thread::sleep(wait.min(LAST_FRAME_WAIT));
                    continue;
                }
                let Some(input) = input.upgrade() else {
                    return;
                };
                // No newer frame can arrive while this lock is held.
                let _stream = input.stream_lock();
                let frame = lock(&budget).release(Instant::now(), limit);
                if let Some(frame) = frame {
                    releasing.store(true, Ordering::Relaxed);
                    // Fails only when the pipeline stops.
                    let _ = input.chain(frame);
                    releasing.store(false, Ordering::Relaxed);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gstreamer_app as gst_app;

    const MS: i64 = 1_000_000;

    /// Which of the frames of a tenth of a second each, from `from`, are encoded.
    fn taken(budget: &mut Budget<()>, from: i64, count: i64) -> Vec<bool> {
        let start = Instant::now();
        (from..from + count).map(|n| budget.takes(n * 100 * MS, start, 8_000)).collect()
    }

    #[test]
    fn frames_are_left_out_until_what_went_out_is_carried_off() {
        let mut budget = Budget::<()>::new(SOON_MS);
        // 8000 kbit/s: 100 000 bytes in a tenth of a second, 150 000 may wait.
        assert_eq!(taken(&mut budget, 0, 1), [true]);
        budget.spend(250_000, 8_000);
        assert_eq!(taken(&mut budget, 1, 1), [true]);
        budget.spend(300_000, 8_000);
        // 450 000 bytes are owed: three tenths of a second until it fits.
        assert_eq!(taken(&mut budget, 2, 4), [false, false, true, true]);
        // A huge picture is not paid back for longer than 1.5 s.
        budget.spend(9_000_000, 8_000);
        assert_eq!(taken(&mut budget, 20, 1), [true]);
    }

    #[test]
    fn a_full_picture_that_was_asked_for_is_not_left_out() {
        let mut budget = Budget::<()>::new(SOON_MS);
        assert_eq!(taken(&mut budget, 0, 1), [true]);
        budget.spend(900_000, 8_000);
        budget.asked = true;
        assert_eq!(taken(&mut budget, 1, 1), [true]);
        budget.spend(400_000, 8_000);
        // It is paid back afterwards.
        assert_eq!(taken(&mut budget, 2, 2), [false, false]);
    }

    #[test]
    fn the_end_of_a_movement_is_encoded_once_it_fits() {
        let mut budget = Budget::<u32>::new(SOON_MS);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(budget.takes(0, at(0), 8_000));
        budget.spend(500_000, 8_000);

        // The movement goes on: the newer frame replaces the held one.
        assert!(!budget.takes(100 * MS, at(100), 8_000));
        budget.hold(at(100), 1);
        assert_eq!(budget.release(at(120), 8_000), None);
        assert!(!budget.takes(130 * MS, at(130), 8_000));
        budget.hold(at(130), 2);

        // It ends there: 500 000 - 130 000 - 150 000 bytes are still too many.
        assert_eq!(budget.release(at(349), 8_000), None);
        assert_eq!(budget.release(at(351), 8_000), Some(2));
        assert_eq!(budget.release(at(900), 8_000), None);

        // Nothing owed: it waits only for a newer frame.
        budget.hold(at(2_000), 3);
        assert_eq!(budget.release(at(2_049), 8_000), None);
        assert_eq!(budget.release(at(2_050), 8_000), Some(3));
    }

    /// Noise, which is far more than any low limit.
    fn noise(seed: u32, time: gst::ClockTime) -> gst::Buffer {
        let mut state = seed;
        let mut picture = vec![128u8; 320 * 240 * 3 / 2];
        for luma in &mut picture[..320 * 240] {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *luma = (state >> 24) as u8;
        }
        let mut frame = gst::Buffer::from_slice(picture);
        frame.get_mut().unwrap().set_pts(time);
        frame
    }

    fn i420(width: i32, height: i32) -> gst::Caps {
        gst::Caps::builder("video/x-raw")
            .field("format", "I420")
            .field("width", width)
            .field("height", height)
            .field("framerate", gst::Fraction::new(60, 1))
            .build()
    }

    #[test]
    fn a_frame_left_out_is_forgotten_when_the_picture_changes_its_size() {
        gst::init().unwrap();
        if gst::ElementFactory::find("openh264enc").is_none() {
            eprintln!("skipped: openh264enc is not installed");
            return;
        }
        let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
        let (src, before, enc, sink) = (make("appsrc"), make("identity"), make("openh264enc"), make("appsink"));
        let left_out = attach(&enc, Arc::new(AtomicU32::new(200)), SOON_MS);
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &before, &enc, &sink]).unwrap();
        gst::Element::link_many([&src, &before, &enc, &sink]).unwrap();
        let src = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
        let sink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
        sink.set_sync(false);
        src.set_format(gst::Format::Time);
        src.set_caps(Some(&i420(320, 240)));
        pipeline.set_state(gst::State::Playing).unwrap();
        for n in 0..2 {
            src.push_buffer(noise(n, gst::ClockTime::from_mseconds(u64::from(n) * 16))).unwrap();
        }
        while left_out.load(Ordering::Relaxed) == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        // The second frame is held now, and the next one has another size.
        assert!(before.static_pad("src").unwrap().push_event(gst::event::Caps::new(&i420(640, 480))));
        let pictures: Vec<_> = std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_seconds(3)))
            .collect();
        let failed = pipeline.bus().unwrap().pop_filtered(&[gst::MessageType::Error]);
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(failed.is_none(), "{failed:?}");
        assert_eq!(pictures.len(), 1, "the frame of the old size went in");
    }

    #[test]
    fn openh264_shows_the_last_frame_also_when_over_the_limit() {
        gst::init().unwrap();
        if gst::ElementFactory::find("openh264enc").is_none() {
            eprintln!("skipped: openh264enc is not installed");
            return;
        }
        // One of the two ends on a frame that the budget leaves out.
        for count in [30u64, 31] {
            let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
            let (src, enc, sink) = (make("appsrc"), make("openh264enc"), make("appsink"));
            attach(&enc, Arc::new(AtomicU32::new(200)), SOON_MS);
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
            let time = |n: u64| gst::ClockTime::from_useconds(n * 1_000_000 / 60);
            let mut state = 1u32;
            for n in 0..count {
                // Noise, which is far more than this limit.
                let mut picture = vec![128u8; 320 * 240 * 3 / 2];
                for luma in &mut picture[..320 * 240] {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *luma = (state >> 24) as u8;
                }
                let mut frame = gst::Buffer::from_slice(picture);
                frame.get_mut().unwrap().set_pts(time(n));
                src.push_buffer(frame).unwrap();
            }
            let times: Vec<_> =
                std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_seconds(3)))
                    .map(|sample| sample.buffer().unwrap().pts().unwrap())
                    .collect();
            pipeline.set_state(gst::State::Null).unwrap();
            assert!(times.len() < count as usize, "nothing was left out");
            assert_eq!(times.last(), Some(&time(count - 1)), "{count} frames");
        }
    }
}
