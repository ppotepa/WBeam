//! The data rate of a stream: what a picture needs, and how "Automatic"
//! follows what gets through. Pure functions and state, so that they can be
//! tested without a stream.

use std::time::{Duration, Instant};

use wbeamd_api::ClientMetricsRequest;

/// Reports in a row with a problem before the rate goes down.
const BAD_BEFORE_DOWN: u8 = 2;
/// Reports in a row without one before it goes up again.
const GOOD_BEFORE_UP: u8 = 10;
/// A lower rate needs a moment to show.
const AFTER_DOWN: Duration = Duration::from_secs(5);
/// Below this, text on the screen can hardly be read.
const LOWEST_KBPS: u32 = 4_000;
/// With fewer frames the screen is standing still.
const MOVING_FPS: f64 = 10.0;
/// From the capture to the screen of the device.
const LATE_MS: f64 = 150.0;

/// The data rate that this picture gets by default.
pub fn default_bitrate_kbps(size: &str, fps: u32, encoder: &str, wifi: bool) -> u32 {
    let (width, height) = parse_size(size).unwrap_or((1280, 800));
    // Thousandths of a bit for each pixel.
    let per_pixel = if encoder == "h265" { 130 } else { 200 };
    let kbps = u64::from(width) * u64::from(height) * u64::from(fps) * per_pixel / 1_000_000;
    let (low, high) = if wifi { (8_000, 30_000) } else { (12_000, 60_000) };
    kbps.clamp(low, high) as u32
}

/// Why this report says that the stream does not get through, or `None`.
///
/// `late` is the number of frames the device dropped as too late since its
/// report before, `drops` what the streamer dropped in its last second.
pub fn congestion(
    client: &ClientMetricsRequest,
    late: u64,
    drops: u64,
    latency_p95_ms: Option<f64>,
) -> Option<String> {
    // A still screen is not a slow connection.
    if client.recv_fps < MOVING_FPS {
        return None;
    }
    let congested = client.transport_queue_depth >= 2
        || client.present_fps < client.recv_fps * 0.8
        || late >= 2
        || drops > 0
        || latency_p95_ms.is_some_and(|ms| ms > LATE_MS);
    congested.then(|| {
        format!(
            "queue={} late={late} drops={drops} fps={:.0}/{:.0} latency_p95={}",
            client.transport_queue_depth,
            client.present_fps,
            client.recv_fps,
            latency_p95_ms.map_or_else(|| "-".to_string(), |ms| format!("{ms:.0}ms")),
        )
    })
}

/// The rate of an "Automatic" stream: down quickly, up slowly, never above
/// what the picture gets by default.
#[derive(Debug, Clone)]
pub struct RateControl {
    /// How the device is connected, which the default depends on.
    pub wifi: bool,
    ceiling: u32,
    rate: u32,
    bad: u8,
    good: u8,
    lowered_at: Option<Instant>,
}

impl RateControl {
    pub fn new(ceiling: u32, rate: u32, wifi: bool) -> Self {
        Self {
            wifi,
            ceiling,
            rate: rate.min(ceiling),
            bad: 0,
            good: 0,
            lowered_at: None,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// How far below the default the rate is, in tenths: 0 is the default.
    pub fn level(&self) -> u8 {
        let ceiling = u64::from(self.ceiling.max(1));
        ((u64::from(self.ceiling - self.rate) * 10 + ceiling / 2) / ceiling) as u8
    }

    /// Take one report of the device; the new rate, when it changes.
    pub fn report(&mut self, congested: bool, now: Instant) -> Option<u32> {
        let next = if congested {
            self.good = 0;
            self.bad = self.bad.saturating_add(1);
            let too_soon = self
                .lowered_at
                .is_some_and(|at| now.saturating_duration_since(at) < AFTER_DOWN);
            if self.bad < BAD_BEFORE_DOWN || too_soon {
                return None;
            }
            self.bad = 0;
            self.lowered_at = Some(now);
            (self.rate * 7 / 10).max(LOWEST_KBPS.min(self.rate))
        } else {
            self.bad = 0;
            self.good = self.good.saturating_add(1);
            if self.good < GOOD_BEFORE_UP {
                return None;
            }
            self.good = 0;
            self.rate.saturating_add((self.ceiling / 10).max(1_000)).min(self.ceiling)
        };
        (next != self.rate).then(|| {
            self.rate = next;
            next
        })
    }

    /// The picture changed: keep the same share of its default.
    pub fn resize(&mut self, ceiling: u32) -> u32 {
        let share = u64::from(self.rate) * u64::from(ceiling) / u64::from(self.ceiling.max(1));
        self.rate = share.min(u64::from(ceiling)) as u32;
        self.ceiling = ceiling;
        self.rate
    }
}

/// Parse `"WxH"` into `(width, height)`.
pub fn parse_size(size: &str) -> Option<(u32, u32)> {
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smooth() -> ClientMetricsRequest {
        ClientMetricsRequest {
            recv_fps: 60.0,
            present_fps: 60.0,
            ..Default::default()
        }
    }

    #[test]
    fn the_default_rate_follows_the_picture_and_the_connection() {
        let rate = |size, encoder, wifi| default_bitrate_kbps(size, 60, encoder, wifi);
        assert_eq!(rate("1920x1200", "h264", false), 27_648);
        assert_eq!(rate("1920x1200", "h265", false), 17_971);
        assert_eq!(rate("800x600", "h264", false), 12_000);
        assert_eq!(rate("3840x2160", "h264", false), 60_000);
        assert_eq!(rate("2560x1600", "h264", true), 30_000);
        assert_eq!(rate("800x600", "h264", true), 8_000);
    }

    #[test]
    fn frames_that_queue_or_come_late_are_noticed() {
        assert_eq!(congestion(&smooth(), 1, 0, Some(90.0)), None);
        let queued = ClientMetricsRequest {
            transport_queue_depth: 2,
            ..smooth()
        };
        let behind = ClientMetricsRequest {
            present_fps: 40.0,
            ..smooth()
        };
        for (report, late, drops, latency) in [
            (queued, 0, 0, None),
            (behind, 0, 0, None),
            (smooth(), 2, 0, None),
            (smooth(), 0, 1, None),
            (smooth(), 0, 0, Some(200.0)),
        ] {
            assert!(congestion(&report, late, drops, latency).is_some(), "{report:?}");
        }
    }

    #[test]
    fn a_still_screen_is_not_a_slow_connection() {
        let still = ClientMetricsRequest {
            recv_fps: 2.0,
            present_fps: 0.0,
            transport_queue_depth: 4,
            ..Default::default()
        };
        assert_eq!(congestion(&still, 9, 3, Some(900.0)), None);
    }

    #[test]
    fn the_rate_goes_down_quickly_and_up_slowly_but_never_above_the_default() {
        let mut rate = RateControl::new(40_000, 40_000, false);
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        // One bad report alone changes nothing, the second one does.
        assert_eq!(rate.report(true, at(0)), None);
        assert_eq!(rate.report(true, at(1)), Some(28_000));
        assert_eq!(rate.report(true, at(2)), None);
        assert_eq!(rate.report(true, at(3)), None);
        assert_eq!(rate.report(true, at(7)), Some(19_600));
        assert_eq!(rate.level(), 5);
        // Ten good ones bring back a tenth of the default.
        let mut changes = Vec::new();
        for second in 10..80 {
            changes.extend(rate.report(false, at(second)));
        }
        assert_eq!(changes, [23_600, 27_600, 31_600, 35_600, 39_600, 40_000]);
        assert_eq!(rate.level(), 0);
    }

    #[test]
    fn the_rate_never_falls_below_what_text_needs() {
        let mut rate = RateControl::new(12_000, 12_000, false);
        let start = Instant::now();
        for second in 0..100 {
            rate.report(true, start + Duration::from_secs(second));
        }
        assert_eq!(rate.rate(), 4_000);
    }

    #[test]
    fn a_smaller_picture_keeps_its_share_of_the_default() {
        let mut rate = RateControl::new(40_000, 20_000, false);
        assert_eq!(rate.resize(12_000), 6_000);
        assert_eq!(rate.resize(40_000), 20_000);
    }

    #[test]
    fn parse_size_roundtrip() {
        assert_eq!(parse_size("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_size("invalid"), None);
    }
}
