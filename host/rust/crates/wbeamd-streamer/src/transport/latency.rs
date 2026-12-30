//! How old a picture is when the app shows it: from its capture to the SHOWN
//! message of the app.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Frames that are not shown this many frames later never will be.
const REMEMBERED: usize = 256;
const REPORT_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// When the frames were captured, by their time in the pipeline.
#[derive(Default)]
pub(crate) struct CaptureTimes(Mutex<VecDeque<(u64, Instant)>>);

impl CaptureTimes {
    pub(crate) fn captured(&self, running_time_ns: u64) {
        let mut times = lock(&self.0);
        if times.len() == REMEMBERED {
            times.pop_front();
        }
        times.push_back((running_time_ns, Instant::now()));
    }

    /// The last capture with this time: PipeWire repeats a frame with its old one.
    pub(crate) fn of(&self, running_time_ns: u64) -> Option<Instant> {
        let times = lock(&self.0);
        times.iter().rev().find(|(time, _)| *time == running_time_ns).map(|(_, at)| *at)
    }
}

/// The frames sent to one client and how long they took to show.
pub(super) struct Latency {
    sent: VecDeque<(u32, Instant)>,
    milliseconds: Vec<f64>,
    reported_at: Instant,
}

pub(super) type SharedLatency = Arc<Mutex<Latency>>;

impl Latency {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            sent: VecDeque::new(),
            milliseconds: Vec::new(),
            reported_at: now,
        }
    }

    pub(super) fn sent(&mut self, seq: u32, captured: Instant) {
        if self.sent.len() == REMEMBERED {
            self.sent.pop_front();
        }
        self.sent.push_back((seq, captured));
    }

    pub(super) fn shown(&mut self, seq: u32, now: Instant) {
        let Some(at) = self.sent.iter().position(|(sent, _)| *sent == seq) else {
            return;
        };
        if let Some((_, captured)) = self.sent.remove(at) {
            self.milliseconds.push(now.duration_since(captured).as_secs_f64() * 1_000.0);
        }
    }

    /// The line for the daemon, every second while frames are shown. The smallest
    /// delay tells the daemon whether the pictures queue on the way.
    pub(super) fn report(&mut self, now: Instant) -> Option<String> {
        if now.duration_since(self.reported_at) < REPORT_INTERVAL || self.milliseconds.is_empty() {
            return None;
        }
        self.reported_at = now;
        let mut times = std::mem::take(&mut self.milliseconds);
        times.sort_by(f64::total_cmp);
        let at = |percent: usize| times[(times.len() - 1) * percent / 100];
        Some(format!(
            "WBEAM_EVENT:{{\"event\":\"latency\",\"min_ms\":{:.1},\"p50_ms\":{:.1},\"p95_ms\":{:.1},\"frames\":{}}}",
            times[0],
            at(50),
            at(95),
            times.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_holds_what_the_app_showed_every_second() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut latency = Latency::new(start);
        assert_eq!(latency.report(at(1_000)), None);
        for seq in 0..100u32 {
            latency.sent(seq, at(u64::from(seq)));
        }
        // Frame n takes n ms; some are never shown, one is named twice or unknown.
        for seq in (0..100u32).filter(|seq| seq % 10 != 5) {
            latency.shown(seq, at(2 * u64::from(seq)));
        }
        latency.shown(7, at(9_000));
        latency.shown(4_000, at(9_000));
        assert_eq!(
            latency.report(at(6_000)).unwrap(),
            "WBEAM_EVENT:{\"event\":\"latency\",\"min_ms\":0.0,\"p50_ms\":49.0,\"p95_ms\":93.0,\"frames\":90}"
        );
        latency.sent(100, at(6_000));
        latency.shown(100, at(6_020));
        assert_eq!(latency.report(at(6_999)), None);
        assert!(latency.report(at(7_000)).unwrap().contains("\"min_ms\":20.0"));
    }

    #[test]
    fn a_repeated_frame_counts_from_its_last_capture() {
        let times = CaptureTimes::default();
        times.captured(40);
        let first = times.of(40).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        times.captured(40);
        assert!(times.of(40).unwrap() > first);
        assert_eq!(times.of(41), None);
    }
}
