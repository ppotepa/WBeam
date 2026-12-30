//! Keeps openh264 near the bitrate limit without its own frame skipping, which
//! leaves out most frames. openh264 alone does not hold the limit when much of
//! the picture changes in every frame, so while too much has gone out, every
//! second frame is left out at most: motion stays even. The one left out last is
//! kept: when nothing newer comes, it shows where the movement ended.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;

/// What a sudden change may use up at once, as for x264.
const BURST_MS: i64 = 1_500;
/// The wait for a newer frame, after which the one left out is encoded.
const LAST_FRAME_WAIT: Duration = Duration::from_millis(50);

struct Budget<F> {
    /// Bytes that may still go out; below zero after too much did.
    balance: i64,
    last_ns: Option<i64>,
    left_out: bool,
    /// The frame left out, and since when.
    held: Option<(Instant, F)>,
}

impl<F> Budget<F> {
    fn new() -> Self {
        Self {
            balance: 0,
            last_ns: None,
            left_out: false,
            held: None,
        }
    }

    /// Whether the frame that arrives now is encoded.
    fn takes(&mut self, now_ns: i64, bitrate_kbps: u32) -> bool {
        // kbit/s are bytes per 8 ms.
        let per_second = i64::from(bitrate_kbps) * 125;
        let burst = per_second * BURST_MS / 1_000;
        self.balance = match self.last_ns {
            None => burst,
            Some(last) => {
                let refill = i128::from((now_ns - last).max(0)) * i128::from(per_second) / 1_000_000_000;
                i64::try_from(refill).unwrap_or(burst).saturating_add(self.balance).min(burst)
            }
        };
        self.last_ns = Some(now_ns);
        self.left_out = self.balance < 0 && !self.left_out;
        // Whatever was held is older than this frame.
        self.held = None;
        !self.left_out
    }

    fn hold(&mut self, now: Instant, frame: F) {
        self.held = Some((now, frame));
    }

    /// The frame left out, once no newer one came for long enough.
    fn overdue(&mut self, now: Instant) -> Option<F> {
        let (since, _) = self.held.as_ref()?;
        if now.saturating_duration_since(*since) < LAST_FRAME_WAIT {
            return None;
        }
        self.left_out = false;
        self.held.take().map(|(_, frame)| frame)
    }

    fn spend(&mut self, bytes: usize, bitrate_kbps: u32) {
        // A debt that large is not paid back frame by frame.
        let floor = -i64::from(bitrate_kbps) * 125 * BURST_MS / 1_000;
        self.balance = (self.balance - bytes as i64).max(floor);
    }
}

fn lock<F>(budget: &Mutex<Budget<F>>) -> MutexGuard<'_, Budget<F>> {
    budget.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn attach(enc: &gst::Element, bitrate_kbps: Arc<AtomicU32>) {
    let (Some(input), Some(output)) = (enc.static_pad("sink"), enc.static_pad("src")) else {
        return;
    };
    let budget = Arc::new(Mutex::new(Budget::<gst::Buffer>::new()));
    // Set while the held frame goes in, past the budget.
    let releasing = Arc::new(AtomicBool::new(false));
    let (held, holds) = mpsc::channel::<Instant>();
    release_held_frames(&input, holds, Arc::clone(&budget), Arc::clone(&releasing));
    let (at_input, limit) = (Arc::clone(&budget), Arc::clone(&bitrate_kbps));
    let started = Instant::now();
    input.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if releasing.load(Ordering::Relaxed) {
            return gst::PadProbeReturn::Ok;
        }
        let now_ns = super::arrival_ns(started, info);
        let mut budget = lock(&at_input);
        if budget.takes(now_ns, limit.load(Ordering::Relaxed)) {
            return gst::PadProbeReturn::Ok;
        }
        if let Some(buffer) = info.buffer() {
            let now = Instant::now();
            budget.hold(now, buffer.clone());
            let _ = held.send(now);
        }
        gst::PadProbeReturn::Drop
    });
    output.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer() {
            lock(&budget).spend(buffer.size(), bitrate_kbps.load(Ordering::Relaxed));
        }
        gst::PadProbeReturn::Ok
    });
}

/// Ends with the encoder, whose probe holds the other end of `holds`.
fn release_held_frames(
    input: &gst::Pad,
    holds: mpsc::Receiver<Instant>,
    budget: Arc<Mutex<Budget<gst::Buffer>>>,
    releasing: Arc<AtomicBool>,
) {
    let input = input.downgrade();
    thread::spawn(move || {
        for since in holds {
            thread::sleep((since + LAST_FRAME_WAIT).saturating_duration_since(Instant::now()));
            let Some(input) = input.upgrade() else {
                return;
            };
            // No newer frame can arrive while this lock is held.
            let _stream = input.stream_lock();
            let frame = lock(&budget).overdue(Instant::now());
            if let Some(frame) = frame {
                releasing.store(true, Ordering::Relaxed);
                // Fails only when the pipeline stops.
                let _ = input.chain(frame);
                releasing.store(false, Ordering::Relaxed);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gstreamer_app as gst_app;

    const MS: i64 = 1_000_000;

    #[test]
    fn over_the_limit_every_second_frame_is_left_out_until_it_is_paid_back() {
        let mut budget = Budget::<()>::new();
        // 8000 kbit/s: 1 000 bytes a millisecond, 1 500 000 at once.
        assert!(budget.takes(0, 8_000));
        budget.spend(1_400_000, 8_000);
        assert!(budget.takes(10 * MS, 8_000));
        budget.spend(500_000, 8_000);
        let taken: Vec<bool> = (2..8).map(|n| budget.takes(n * 10 * MS, 8_000)).collect();
        assert_eq!(taken, [false, true, false, true, false, true]);
        assert!(budget.takes(2_000 * MS, 8_000));
        assert!(budget.takes(2_010 * MS, 8_000));
    }

    #[test]
    fn the_end_of_a_movement_is_not_left_out_for_long() {
        let mut budget = Budget::<u32>::new();
        assert!(budget.takes(0, 8_000));
        budget.spend(3_000_000, 8_000);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);

        // The movement goes on: the newer frame is encoded, not the held one.
        assert!(!budget.takes(10 * MS, 8_000));
        budget.hold(at(10), 1);
        assert_eq!(budget.overdue(at(25)), None);
        assert!(budget.takes(26 * MS, 8_000));
        assert_eq!(budget.overdue(at(500)), None);

        // It ends on a frame that was left out, however large the debt.
        assert!(!budget.takes(42 * MS, 8_000));
        budget.hold(at(600), 2);
        assert_eq!(budget.overdue(at(649)), None);
        assert_eq!(budget.overdue(at(650)), Some(2));
        assert_eq!(budget.overdue(at(900)), None);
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
            attach(&enc, Arc::new(AtomicU32::new(200)));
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
                std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_mseconds(500)))
                    .map(|sample| sample.buffer().unwrap().pts().unwrap())
                    .collect();
            pipeline.set_state(gst::State::Null).unwrap();
            assert!(times.len() < count as usize, "nothing was left out");
            assert_eq!(times.last(), Some(&time(count - 1)), "{count} frames");
        }
    }
}
