//! The queue on the way, read from how late the fastest picture of each second is.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// A queue holds back even the fastest picture of a second; a slow encoder, a
/// slow device or an uneven network hardly do. So far above the fastest of the
/// last minute, two seconds in a row, it is a queue.
const QUEUE_MS: f64 = 80.0;
/// This far above, one second is enough.
pub(super) const SURE_QUEUE_MS: f64 = 250.0;
/// This much takes a step up back.
pub(super) const RISING_MS: f64 = 40.0;
/// The fastest picture of this long is what the way takes without a queue.
const BASE_WINDOW: Duration = Duration::from_secs(60);
/// A second with fewer pictures says nothing about the way.
const FEW_FRAMES: u64 = 3;
/// Some decoders show a picture only when the next one arrives. With fewer than
/// 30 a second that wait looks like a queue, so the rest of the time between two
/// pictures is no part of one.
const MOVING_MS: f64 = 1_000.0 / 30.0;

#[derive(Debug, Clone, Default)]
pub(super) struct Delays {
    /// The smallest delay of each of the last seconds.
    seconds: VecDeque<(Instant, f64)>,
    /// How far the last one is above the smallest of them.
    queue: f64,
    /// For how many seconds in a row that has been a queue.
    high: u8,
    draining: bool,
}

impl Delays {
    pub(super) fn add(&mut self, smallest_ms: f64, frames: u64, now: Instant) {
        if frames < FEW_FRAMES {
            self.high = 0;
            return;
        }
        while self.seconds.front().is_some_and(|(at, _)| now.saturating_duration_since(*at) > BASE_WINDOW) {
            self.seconds.pop_front();
        }
        self.seconds.push_back((now, smallest_ms));
        let base = self.seconds.iter().map(|(_, ms)| *ms).fold(smallest_ms, f64::min);
        let held = (1_000.0 / frames as f64 - MOVING_MS).max(0.0);
        let queue = (smallest_ms - base - held).max(0.0);
        self.draining = queue < self.queue - RISING_MS / 2.0;
        self.queue = queue;
        self.high = if queue > QUEUE_MS { self.high.saturating_add(1) } else { 0 };
    }

    /// The queue of the last second in ms, 0 when nothing was measured lately.
    pub(super) fn queue_ms(&self, now: Instant) -> f64 {
        let fresh = |(at, _): &&(Instant, f64)| now.saturating_duration_since(*at) < Duration::from_secs(2);
        self.seconds.back().filter(fresh).map_or(0.0, |_| self.queue)
    }

    pub(super) fn is_queue(&self, queue_ms: f64) -> bool {
        queue_ms > QUEUE_MS
    }

    /// The queue that calls for a lower rate, if nothing was done about it yet.
    pub(super) fn to_act_on(&self, lowered_at: Option<Instant>, now: Instant) -> Option<f64> {
        let (at, smallest) = *self.seconds.back()?;
        let queue = self.queue_ms(now);
        let sure = queue > SURE_QUEUE_MS || (self.is_queue(queue) && self.high >= 2);
        // Pictures captured before the last change say nothing about it.
        let old = lowered_at
            .is_some_and(|down| at.saturating_duration_since(down).as_secs_f64() * 1_000.0 < smallest);
        (sure && !old && !self.draining).then_some(queue)
    }
}
