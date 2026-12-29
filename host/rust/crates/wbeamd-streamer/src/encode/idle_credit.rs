//! Keeps x264's bitrate limit true for a desktop that is often still.
//!
//! x264 refills its bit budget by the same amount per frame and assumes that
//! frames come at the nominal rate. A still desktop sends one frame a second, so
//! the budget stayed empty although the connection was idle, and the next change
//! was squeezed into a few kilobytes. Here every frame refills the budget for the
//! time that really passed.

use std::sync::Mutex;
use std::time::Instant;

use gstreamer as gst;
use gstreamer::prelude::*;

use super::props::set;

/// The largest value of the `bitrate` property of x264enc.
const MAX_BITRATE_KBPS: u32 = 2_048_000;

/// Counts how many nominal frames the time since the last frame was worth.
struct IdleCredit {
    frame_ns: i64,
    max_frames: i64,
    owed_ns: i64,
    last_ns: Option<i64>,
}

impl IdleCredit {
    fn new(fps: u32, burst_ms: u32) -> Self {
        let frame_ns = 1_000_000_000 / i64::from(fps.max(1));
        Self {
            frame_ns,
            max_frames: (i64::from(burst_ms) * 1_000_000 / frame_ns).max(1),
            owed_ns: 0,
            last_ns: None,
        }
    }

    fn frames_until(&mut self, now_ns: i64) -> u32 {
        let elapsed = self
            .last_ns
            .map_or(self.frame_ns, |last| (now_ns - last).max(0));
        self.last_ns = Some(now_ns);
        self.owed_ns += elapsed;
        let frames = (self.owed_ns / self.frame_ns).clamp(1, self.max_frames);
        // Frames that come early are paid back, a long pause fills the budget once.
        self.owed_ns =
            (self.owed_ns - frames * self.frame_ns).clamp(-self.frame_ns, self.frame_ns);
        frames as u32
    }
}

/// Refill the budget of an x264enc that is limited to `bitrate_kbps` with a
/// buffer of `burst_ms`.
pub(super) fn attach(enc: &gst::Element, bitrate_kbps: u32, burst_ms: u32, fps: u32) {
    let Some(pad) = enc.static_pad("sink") else {
        return;
    };
    let max_factor = (MAX_BITRATE_KBPS / bitrate_kbps.max(1)).max(1);
    let state = Mutex::new((IdleCredit::new(fps, burst_ms), 1u32));
    let encoder = enc.downgrade();
    let started = Instant::now();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(enc) = encoder.upgrade() else {
            return gst::PadProbeReturn::Ok;
        };
        // PipeWire repeats a frame with its old timestamp, so a live source needs
        // the clock. A source that runs ahead of the clock counts by timestamps.
        let pts = info.buffer().and_then(|buffer| buffer.pts());
        let now_ns = (started.elapsed().as_nanos() as u64).max(pts.map_or(0, |pts| pts.nseconds()));
        let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let factor = state.0.frames_until(now_ns as i64).min(max_factor);
        if factor != state.1 {
            state.1 = factor;
            // The refill per frame follows the bitrate. The buffer is given in
            // milliseconds of it, so it shrinks by the same factor to stay equal.
            set(&enc, "bitrate", bitrate_kbps * factor);
            set(&enc, "vbv-buf-capacity", (burst_ms / factor).max(1));
        }
        gst::PadProbeReturn::Ok
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn the_credit_follows_the_time_that_passed() {
        let mut credit = IdleCredit::new(50, 1_500);
        assert_eq!(credit.frames_until(0), 1);
        // Jitter around the nominal rate changes nothing on average.
        let jitter: u32 = [15, 42, 58, 81, 100].map(|ms| credit.frames_until(ms * MS)).iter().sum();
        assert_eq!(jitter, 5);
        assert_eq!(credit.frames_until(1_100 * MS), 50);
        assert_eq!(credit.frames_until(1_120 * MS), 1);
        // Never more than the buffer holds, and nothing is kept for later.
        assert_eq!(credit.frames_until(60_000 * MS), 75);
        assert_eq!(credit.frames_until(60_020 * MS), 2);
        assert_eq!(credit.frames_until(60_040 * MS), 1);
        // Clocks that stand still or run backwards do no harm.
        assert_eq!(credit.frames_until(60_040 * MS), 1);
        assert_eq!(credit.frames_until(5 * MS), 1);
    }
}
