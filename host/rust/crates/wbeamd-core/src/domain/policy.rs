//! The data rate of a stream: what a picture needs, and how "Automatic"
//! follows what gets through. Pure functions and state, so that they can be
//! tested without a stream.

use std::time::{Duration, Instant};

use wbeamd_api::ClientMetricsRequest;

/// Reports in a row with a problem before the rate goes down.
const BAD_BEFORE_DOWN: u8 = 2;
/// Reports in a row without one before it goes up again.
const GOOD_BEFORE_UP: u8 = 5;
/// The same near the rate that was too much before, so that it does not swing.
/// Each try that fails doubles it, up to the longest.
const GOOD_BEFORE_TRYING: u8 = 20;
const LONGEST_BEFORE_TRYING: u8 = 160;
/// The picture that is waiting already needs a moment to drain.
const AFTER_LINK_DOWN: Duration = Duration::from_secs(3);
/// The latency is measured every five seconds, and what still drains counts in
/// the next one; a change shows in the third.
const AFTER_DOWN: Duration = Duration::from_secs(15);
/// Lower rates in a row that change nothing before the rate is left alone.
const USELESS_STEPS: u8 = 2;
/// Below this, text on the screen can hardly be read.
const LOWEST_KBPS: u32 = 2_000;
/// With fewer frames the screen is standing still.
const MOVING_FPS: f64 = 10.0;
/// From the capture to the screen of the device.
const LATE_MS: f64 = 150.0;
/// So long would the pictures that wait to be sent take at the current rate.
const WAITING_MS: u64 = 200;
/// This much waiting does not get better without acting at once.
const URGENT_MS: u64 = 600;
/// An encoder or a device that is too slow holds a few pictures back, not this
/// long: then they queue somewhere on the way.
const QUEUED_MS: f64 = 500.0;
/// A lower rate is chosen so that what waits is gone after this many seconds.
const DRAIN_SECONDS: u32 = 3;

/// The data rate that this picture gets by default.
pub fn default_bitrate_kbps(size: &str, fps: u32, encoder: &str, wifi: bool) -> u32 {
    let (width, height) = parse_size(size).unwrap_or((1280, 800));
    // Thousandths of a bit for each pixel.
    let per_pixel = if encoder == "h265" { 130 } else { 200 };
    let kbps = u64::from(width) * u64::from(height) * u64::from(fps) * per_pixel / 1_000_000;
    let (low, high) = if wifi { (8_000, 30_000) } else { (12_000, 60_000) };
    kbps.clamp(low, high) as u32
}

/// Why a report says that the stream does not get through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    /// Pictures wait to be sent: the connection carries less than the rate.
    Link { through_kbps: u32, waiting_kbit: u32 },
    /// Late or skipped pictures while nothing waits to be sent. That is the
    /// encoder or the device, unless the waiting is out of sight (inside adb).
    /// How bad it is: 1 is where it starts to count.
    Other { severity: f64 },
}

/// What one report and the measurements around it say.
///
/// `late` is the number of frames the device dropped as too late since its
/// report before, `drops` what the streamer dropped in its last second,
/// `waiting` the bytes of the stream that the connection has not taken yet.
pub fn congestion(
    client: &ClientMetricsRequest,
    late: u64,
    drops: u64,
    latency_p95_ms: Option<f64>,
    waiting: u64,
    rate_kbps: u32,
) -> Option<(Problem, String)> {
    let waiting_ms = waiting * 8 / u64::from(rate_kbps.max(1));
    // A still screen is not a slow connection, but what waits to be sent is.
    if client.recv_fps < MOVING_FPS && waiting_ms <= WAITING_MS {
        return None;
    }
    let skipped = 1.0 - client.present_fps / client.recv_fps.max(1.0);
    let severity = [
        latency_p95_ms.map_or(0.0, |ms| ms / LATE_MS),
        skipped / 0.2,
        late as f64 / 2.0,
        f64::from(client.transport_queue_depth) / 2.0,
    ]
    .into_iter()
    .fold(0.0, f64::max);
    let through = u32::try_from(client.recv_bps / 125).unwrap_or(u32::MAX);
    // Behind the socket adb has buffers of its own that nobody sees into. There
    // only the delay shows what waits: the device keeps up with what comes, and
    // less comes than is sent.
    let out_of_sight = latency_p95_ms.filter(|ms| {
        *ms > QUEUED_MS
            && client.transport_queue_depth < 2
            && skipped < 0.2
            && through < rate_kbps / 10 * 9
    });
    let link = waiting_ms > WAITING_MS || drops > 0 || out_of_sight.is_some();
    // Far less flows than the rate allows, for example because the desktop
    // draws slowly: a lower rate cannot change that.
    let idle = through > 0 && through < rate_kbps / 2;
    if !link && (severity < 1.0 || idle) {
        return None;
    }
    let problem = if link {
        let in_socket = u32::try_from(waiting / 125).unwrap_or(u32::MAX);
        let beyond = out_of_sight.map_or(0, |ms| ((ms - LATE_MS) * f64::from(through) / 1_000.0) as u32);
        Problem::Link { through_kbps: through, waiting_kbit: in_socket.max(beyond) }
    } else {
        Problem::Other { severity }
    };
    let reason = format!(
        "waiting={waiting_ms}ms queue={} late={late} drops={drops} fps={:.0}/{:.0} latency_p95={}",
        client.transport_queue_depth,
        client.present_fps,
        client.recv_fps,
        latency_p95_ms.map_or_else(|| "-".to_string(), |ms| format!("{ms:.0}ms")),
    );
    Some((problem, reason))
}

/// Lower rates tried against a problem that may not be the connection's.
#[derive(Debug, Clone, Copy)]
struct Attempt {
    /// The rate before the first of them.
    before: u32,
    severity: f64,
    useless: u8,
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
    /// When pictures last waited to be sent. They show as late for a while.
    link_seen: Option<Instant>,
    /// What the connection carried, or the rate that had a problem.
    too_much: Option<u32>,
    /// Kbit that waited when last looked at after lowering for the connection.
    waited: Option<(Instant, u32)>,
    attempt: Option<Attempt>,
    /// Lower rates did not help; only the connection lowers it until all is well.
    gave_up: bool,
    patience: u8,
    /// When the rate last went past what was too much before.
    tried_at: Option<Instant>,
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
            link_seen: None,
            too_much: None,
            waited: None,
            attempt: None,
            gave_up: false,
            patience: GOOD_BEFORE_TRYING,
            tried_at: None,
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
    pub fn report(&mut self, problem: Option<Problem>, now: Instant) -> Option<u32> {
        let since_down = self.lowered_at.map(|at| now.saturating_duration_since(at));
        let next = match problem {
            Some(problem) => {
                self.good = 0;
                self.bad = self.bad.saturating_add(1);
                match problem {
                    Problem::Link { through_kbps, waiting_kbit } => {
                        self.link_seen = Some(now);
                        if self.tried_at.take().is_some_and(|at| now.saturating_duration_since(at) < AFTER_DOWN) {
                            self.patience = self.patience.saturating_mul(2).min(LONGEST_BEFORE_TRYING);
                        }
                        self.for_the_link(through_kbps, waiting_kbit, now)?
                    }
                    Problem::Other { severity } => {
                        let explained = self
                            .link_seen
                            .is_some_and(|at| now.saturating_duration_since(at) < AFTER_DOWN);
                        if explained {
                            self.bad = 0;
                            return None;
                        }
                        self.for_the_rest(severity, since_down)?
                    }
                }
            }
            None => {
                self.bad = 0;
                // Right after a change the old pictures are still being measured.
                if since_down.is_some_and(|since| since < AFTER_DOWN) {
                    return None;
                }
                self.up(now)?
            }
        };
        if next < self.rate {
            self.lowered_at = Some(now);
            self.bad = 0;
        }
        (next != self.rate).then(|| {
            self.rate = next;
            next
        })
    }

    fn for_the_link(&mut self, through: u32, waiting: u32, now: Instant) -> Option<u32> {
        let urgent = u64::from(waiting) * 1_000 > u64::from(self.rate) * URGENT_MS;
        if self.bad < BAD_BEFORE_DOWN && !urgent {
            return None;
        }
        // Wait while what was done still helps.
        if let Some((at, before)) = self.waited {
            if now.saturating_duration_since(at) < AFTER_LINK_DOWN {
                return None;
            }
            if waiting < before / 4 * 3 {
                self.waited = Some((now, waiting));
                return None;
            }
        }
        // What gets through, less what has to drain.
        let through = if through == 0 { self.rate / 2 } else { through };
        let next = through
            .saturating_sub(waiting / DRAIN_SECONDS)
            .clamp(through / 2, through * 9 / 10)
            .min(self.rate * 9 / 10);
        self.too_much = Some(through);
        self.waited = Some((now, waiting));
        self.attempt = None;
        Some(next.max(LOWEST_KBPS.min(self.rate)))
    }

    fn for_the_rest(&mut self, severity: f64, since_down: Option<Duration>) -> Option<u32> {
        if self.gave_up
            || self.bad < BAD_BEFORE_DOWN
            || since_down.is_some_and(|since| since < AFTER_DOWN)
        {
            return None;
        }
        let attempt = match self.attempt {
            // Measured against the last step that helped, not against noise.
            Some(mut attempt) if severity < attempt.severity * 0.8 => {
                attempt.severity = severity;
                attempt.useless = 0;
                attempt
            }
            Some(mut attempt) => {
                attempt.useless += 1;
                attempt
            }
            None => Attempt { before: self.rate, severity, useless: 0 },
        };
        if attempt.useless >= USELESS_STEPS {
            // The picture was only made worse, so give it back.
            self.gave_up = true;
            self.attempt = None;
            self.too_much = None;
            return Some(attempt.before);
        }
        self.attempt = Some(attempt);
        self.too_much = Some(self.rate);
        Some((self.rate * 7 / 10).max(LOWEST_KBPS.min(self.rate)))
    }

    fn up(&mut self, now: Instant) -> Option<u32> {
        self.good = self.good.saturating_add(1);
        if self.good < GOOD_BEFORE_UP {
            return None;
        }
        // All is well again.
        self.gave_up = false;
        if self.tried_at.is_some_and(|at| now.saturating_duration_since(at) >= AFTER_DOWN) {
            self.tried_at = None;
            self.patience = GOOD_BEFORE_TRYING;
        }
        self.waited = None;
        // A tenth of the default, but no jump far past a slow connection.
        let step = (self.ceiling / 10).min(self.rate / 4).max(500);
        let mut next = self.rate.saturating_add(step).min(self.ceiling);
        if let Some(too_much) = self.too_much {
            let safe = too_much / 100 * 85;
            if self.rate < safe {
                next = next.min(safe);
            } else if self.good < self.patience {
                return None;
            } else {
                // The connection may have got better.
                self.too_much = None;
                self.tried_at = Some(now);
            }
        }
        self.good = 0;
        self.attempt = None;
        Some(next)
    }

    /// The picture changed: keep the same share of its default.
    pub fn resize(&mut self, ceiling: u32) -> u32 {
        let share = u64::from(self.rate) * u64::from(ceiling) / u64::from(self.ceiling.max(1));
        self.rate = share.min(u64::from(ceiling)) as u32;
        self.ceiling = ceiling;
        self.attempt = None;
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

    fn at_19_mbit(client: &ClientMetricsRequest, late: u64, drops: u64, latency: Option<f64>, waiting: u64) -> Option<Problem> {
        congestion(client, late, drops, latency, waiting, 19_000).map(|(problem, _)| problem)
    }

    #[test]
    fn what_waits_to_be_sent_is_the_connection_and_the_rest_is_not() {
        assert_eq!(at_19_mbit(&smooth(), 1, 0, Some(90.0), 100_000), None);
        let receiving = ClientMetricsRequest { recv_bps: 1_250_000, ..smooth() };
        assert_eq!(
            at_19_mbit(&receiving, 0, 0, None, 1_000_000),
            Some(Problem::Link { through_kbps: 10_000, waiting_kbit: 8_000 })
        );
        assert!(matches!(at_19_mbit(&receiving, 0, 1, None, 0), Some(Problem::Link { .. })));
        // Held by adb: the socket is empty and only the delay tells.
        let trickle = ClientMetricsRequest { recv_bps: 500_000, ..smooth() };
        assert_eq!(
            at_19_mbit(&trickle, 0, 0, Some(1_150.0), 0),
            Some(Problem::Link { through_kbps: 4_000, waiting_kbit: 4_000 })
        );
        let unread = ClientMetricsRequest { transport_queue_depth: 2, recv_bps: 1_500_000, ..smooth() };
        assert!(matches!(at_19_mbit(&unread, 0, 0, Some(1_150.0), 0), Some(Problem::Other { .. })));
        // Late or skipped with nothing waiting: the encoder or the device.
        let queued = ClientMetricsRequest { transport_queue_depth: 2, ..smooth() };
        let behind = ClientMetricsRequest { present_fps: 40.0, ..smooth() };
        for (report, late, latency) in [
            (queued, 0, None),
            (behind, 0, None),
            (smooth(), 2, None),
            (smooth(), 0, Some(200.0)),
        ] {
            let problem = at_19_mbit(&report, late, 0, latency, 0);
            assert!(matches!(problem, Some(Problem::Other { .. })), "{report:?}");
        }
    }

    #[test]
    fn a_computer_that_draws_slowly_keeps_its_rate() {
        let late = |recv_bps| {
            let report = ClientMetricsRequest { recv_bps, ..smooth() };
            congestion(&report, 0, 0, Some(170.0), 0, 30_000)
        };
        // 8 of 30 Mbit flow: less could not arrive any sooner.
        assert_eq!(late(1_000_000).map(|(problem, _)| problem), None);
        assert!(matches!(late(3_000_000), Some((Problem::Other { .. }, _))));
    }

    #[test]
    fn a_still_screen_is_not_a_slow_connection() {
        let still = ClientMetricsRequest {
            recv_fps: 2.0,
            present_fps: 0.0,
            transport_queue_depth: 4,
            ..Default::default()
        };
        assert_eq!(at_19_mbit(&still, 9, 3, Some(900.0), 0), None);
    }

    struct Run {
        rate: RateControl,
        start: Instant,
        second: u64,
    }

    impl Run {
        fn new(ceiling: u32) -> Self {
            Self { rate: RateControl::new(ceiling, ceiling, false), start: Instant::now(), second: 0 }
        }

        /// One report a second; every change of the rate with its second.
        fn seconds(&mut self, count: u64, problem: Option<Problem>) -> Vec<(u64, u32)> {
            let mut changes = Vec::new();
            for _ in 0..count {
                self.second += 1;
                let now = self.start + Duration::from_secs(self.second);
                changes.extend(self.rate.report(problem, now).map(|kbps| (self.second, kbps)));
            }
            changes
        }
    }

    #[test]
    fn a_slow_connection_lowers_the_rate_to_what_gets_through_in_one_step() {
        let mut run = Run::new(20_000);
        let slow = |waiting_kbit| Some(Problem::Link { through_kbps: 9_000, waiting_kbit });
        // Much waits: act at once, and then give it time to drain.
        assert_eq!(run.seconds(1, slow(13_000)), [(1, 4_667)]);
        assert_eq!(run.seconds(1, slow(9_000)), []);
        assert_eq!(run.seconds(1, slow(6_000)), []);
        assert_eq!(run.seconds(1, slow(3_000)), []);
        // Then up to a little below what was too much, and there it stays for a
        // while instead of running into it again.
        assert_eq!(run.seconds(31, None), [(20, 5_833), (25, 7_291), (30, 7_650)]);
        let later = run.seconds(40, None);
        assert_eq!(later.first(), Some(&(50, 9_562)), "{later:?}");
    }

    #[test]
    fn a_connection_that_stays_slow_is_tried_less_and_less_often() {
        let mut run = Run::new(20_000);
        let slow = Some(Problem::Link { through_kbps: 9_000, waiting_kbit: 13_000 });
        run.seconds(1, slow);
        // Seconds from one full slow-down to the next try past the limit.
        let mut gaps = Vec::new();
        for _ in 0..3 {
            let began = run.second;
            while run.rate.rate() <= 7_650 {
                run.seconds(1, None);
            }
            gaps.push(run.second - began);
            run.seconds(1, slow);
        }
        assert!(gaps[1] >= gaps[0] + 15 && gaps[2] >= gaps[1] + 35, "{gaps:?}");
    }

    #[test]
    fn pictures_that_are_late_because_they_waited_lower_nothing_more() {
        let mut run = Run::new(20_000);
        run.seconds(1, Some(Problem::Link { through_kbps: 9_000, waiting_kbit: 13_000 }));
        assert_eq!(run.seconds(14, Some(Problem::Other { severity: 6.0 })), []);
    }

    #[test]
    fn a_lower_rate_that_changes_nothing_is_taken_back() {
        let mut run = Run::new(20_000);
        let slow_device = Some(Problem::Other { severity: 2.5 });
        assert_eq!(run.seconds(60, slow_device), [(2, 14_000), (17, 9_800), (32, 20_000)]);
        // Once all is well it may try again.
        assert_eq!(run.seconds(10, None), []);
        assert_eq!(run.seconds(2, slow_device), [(72, 14_000)]);
        // A step that is only a little better is not help enough.
        assert_eq!(run.seconds(15, Some(Problem::Other { severity: 2.1 })), [(87, 9_800)]);
        assert_eq!(run.seconds(15, Some(Problem::Other { severity: 2.6 })), [(102, 20_000)]);
    }

    #[test]
    fn a_lower_rate_that_helps_is_lowered_further() {
        let mut run = Run::new(20_000);
        let late = |severity| Some(Problem::Other { severity });
        assert_eq!(run.seconds(16, late(8.0)), [(2, 14_000)]);
        assert_eq!(run.seconds(15, late(5.0)), [(17, 9_800)]);
        assert_eq!(run.seconds(15, late(3.0)), [(32, 6_860)]);
    }

    #[test]
    fn the_rate_never_falls_below_what_text_needs() {
        let mut run = Run::new(12_000);
        run.seconds(100, Some(Problem::Link { through_kbps: 500, waiting_kbit: 9_000 }));
        assert_eq!(run.rate.rate(), 2_000);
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
