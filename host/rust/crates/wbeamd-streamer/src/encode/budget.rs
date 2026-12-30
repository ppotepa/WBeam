//! Keeps openh264 near the bitrate limit without its own frame skipping, which
//! leaves out most frames. openh264 alone does not hold the limit when much of
//! the picture changes in every frame, so while too much has gone out, every
//! second frame is left out at most: motion stays even.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use gstreamer as gst;
use gstreamer::prelude::*;

/// What a sudden change may use up at once, as for x264.
const BURST_MS: i64 = 1_500;

struct Budget {
    /// Bytes that may still go out; below zero after too much did.
    balance: i64,
    last_ns: Option<i64>,
    left_out: bool,
}

impl Budget {
    fn new() -> Self {
        Self {
            balance: 0,
            last_ns: None,
            left_out: false,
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
        !self.left_out
    }

    fn spend(&mut self, bytes: usize, bitrate_kbps: u32) {
        // A debt that large is not paid back frame by frame.
        let floor = -i64::from(bitrate_kbps) * 125 * BURST_MS / 1_000;
        self.balance = (self.balance - bytes as i64).max(floor);
    }
}

fn lock(budget: &Mutex<Budget>) -> MutexGuard<'_, Budget> {
    budget.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn attach(enc: &gst::Element, bitrate_kbps: Arc<AtomicU32>) {
    let (Some(input), Some(output)) = (enc.static_pad("sink"), enc.static_pad("src")) else {
        return;
    };
    let budget = Arc::new(Mutex::new(Budget::new()));
    let (at_input, limit) = (Arc::clone(&budget), Arc::clone(&bitrate_kbps));
    let started = Instant::now();
    input.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let now_ns = super::arrival_ns(started, info);
        if lock(&at_input).takes(now_ns, limit.load(Ordering::Relaxed)) {
            gst::PadProbeReturn::Ok
        } else {
            gst::PadProbeReturn::Drop
        }
    });
    output.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer() {
            lock(&budget).spend(buffer.size(), bitrate_kbps.load(Ordering::Relaxed));
        }
        gst::PadProbeReturn::Ok
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn over_the_limit_every_second_frame_is_left_out_until_it_is_paid_back() {
        let mut budget = Budget::new();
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
}
