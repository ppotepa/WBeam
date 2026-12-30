//! The data rate of a stream: what a picture needs, and how "Automatic"
//! follows what gets through. Pure functions and state, so that they can be
//! tested without a stream.

use std::time::{Duration, Instant};

use wbeamd_api::ClientMetricsRequest;

use super::delay::{Delays, RISING_MS, SURE_QUEUE_MS};

/// Reports in a row with pictures waiting to be sent before the rate goes down.
const BAD_BEFORE_DOWN: u8 = 2;
/// The same for the rest: an uneven network bunches pictures up at the device
/// for a moment.
const BAD_BEFORE_OTHER: u8 = 3;
/// Reports in a row without one before it goes up a step.
const GOOD_BEFORE_UP: u8 = 3;
/// The same at the rate that was too much before. Each try that fails doubles
/// it, up to the longest.
const GOOD_BEFORE_TRYING: u8 = 10;
const LONGEST_BEFORE_TRYING: u8 = 40;
/// So long after a step up, a rise of the delay takes it back.
const TRYING: Duration = Duration::from_secs(5);
/// The picture that is waiting already needs a moment to drain.
const AFTER_LINK_DOWN: Duration = Duration::from_secs(3);
/// Before the rate goes up again, or lower for the encoder or the device.
const AFTER_DOWN: Duration = Duration::from_secs(15);
/// Lower rates in a row that change nothing before the rate is left alone.
const USELESS_STEPS: u8 = 2;
/// Below this, text on the screen can hardly be read.
const LOWEST_KBPS: u32 = 2_000;
/// With fewer frames the screen stands still or is typed into, unless the
/// streamer left some out to keep the rate.
const MOVING_FPS: f64 = 10.0;
/// Such a screen shows little about what fits, so only every so many of its
/// reports count as good.
const QUIET_BEFORE_GOOD: u8 = 4;
/// From the capture to the screen of the device.
const LATE_MS: f64 = 150.0;
/// So long would the pictures that wait to be sent take at the current rate.
const WAITING_MS: u64 = 200;
/// This much waiting does not get better without acting at once.
const URGENT_MS: u64 = 600;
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
    /// `sure`: the delay said so, which needs no second report.
    Link { through_kbps: u32, waiting_kbit: u32, sure: bool },
    /// Late or skipped pictures while nothing waits: the encoder or the device.
    /// How bad it is: 1 is where it starts to count.
    Other { severity: f64 },
}

/// What one report and the measurements around it say.
///
/// `late` is the number of frames the device dropped as too late since its
/// report before, `drops` what the streamer dropped in its last second,
/// `waiting` the bytes of the stream that the connection has not taken yet, and
/// `queued` the queue that the delay shows (see `RateControl::queued`).
pub fn congestion(
    client: &ClientMetricsRequest,
    late: u64,
    drops: u64,
    latency_p95_ms: Option<f64>,
    waiting: u64,
    rate_kbps: u32,
    queued: Option<f64>,
) -> Option<(Problem, String)> {
    let waiting_ms = waiting * 8 / u64::from(rate_kbps.max(1));
    let skipped = 1.0 - client.present_fps / client.recv_fps.max(1.0);
    // Behind the socket adb has buffers of its own that nobody sees into. There
    // only the delay shows what waits, while the device keeps up with what comes.
    let queued = queued.filter(|_| client.transport_queue_depth < 2 && skipped < 0.2);
    // A still screen is not a slow connection, but what waits to be sent is.
    if client.recv_fps < MOVING_FPS && waiting_ms <= WAITING_MS && queued.is_none() {
        return None;
    }
    let severity = [
        latency_p95_ms.map_or(0.0, |ms| ms / LATE_MS),
        skipped / 0.2,
        late as f64 / 2.0,
        f64::from(client.transport_queue_depth) / 2.0,
    ]
    .into_iter()
    .fold(0.0, f64::max);
    let through = u32::try_from(client.recv_bps / 125).unwrap_or(u32::MAX);
    let link = waiting_ms > WAITING_MS || drops > 0 || queued.is_some();
    // Far less flows than the rate allows, for example because the desktop
    // draws slowly: a lower rate cannot change that.
    let idle = through > 0 && through < rate_kbps / 2;
    if !link && (severity < 1.0 || idle) {
        return None;
    }
    let problem = if link {
        let in_socket = u32::try_from(waiting / 125).unwrap_or(u32::MAX);
        let beyond = (queued.unwrap_or(0.0) * f64::from(through) / 1_000.0) as u32;
        Problem::Link { through_kbps: through, waiting_kbit: in_socket.max(beyond), sure: queued.is_some() }
    } else {
        Problem::Other { severity }
    };
    let reason = format!(
        "waiting={waiting_ms}ms delay_queue={:.0}ms queue={} late={late} drops={drops} fps={:.0}/{:.0} latency_p95={}",
        queued.unwrap_or(0.0),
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

/// A step up that is not proven yet.
#[derive(Debug, Clone, Copy)]
struct Step {
    before: u32,
    at: Instant,
    /// It went past what was too much before.
    past: bool,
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
    /// When pictures last waited on the way. They show as late for a while.
    link_seen: Option<Instant>,
    /// What the connection carried, or the rate that had a problem.
    too_much: Option<u32>,
    /// Kbit that waited when last looked at after lowering for the connection.
    waited: u32,
    attempt: Option<Attempt>,
    /// Lower rates did not help; only the connection lowers it until all is well.
    gave_up: bool,
    patience: u8,
    step: Option<Step>,
    /// The last rate that the connection was seen to carry.
    worked: Option<u32>,
    delays: Delays,
    /// How many frames the streamer left out in a second, when it last told.
    left_out: Option<(Instant, u64)>,
    quiet: u8,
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
            waited: 0,
            attempt: None,
            gave_up: false,
            patience: GOOD_BEFORE_TRYING,
            step: None,
            worked: None,
            delays: Delays::default(),
            left_out: None,
            quiet: 0,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The rate for the next run over the same connection. `u32::MAX`: nothing
    /// limits it, so the default of whatever picture that run has.
    pub fn worked(&self) -> Option<u32> {
        self.worked
    }

    /// How far below the default the rate is, in tenths: 0 is the default.
    pub fn level(&self) -> u8 {
        let ceiling = u64::from(self.ceiling.max(1));
        ((u64::from(self.ceiling - self.rate) * 10 + ceiling / 2) / ceiling) as u8
    }

    /// Take what the streamer measured in a second: the smallest delay of the
    /// pictures that the device showed, and how many those were.
    pub fn delayed(&mut self, smallest_ms: f64, frames: u64, now: Instant) {
        self.delays.add(smallest_ms, frames, now);
    }

    /// Take how many frames the streamer left out in a second to keep the rate.
    /// An older streamer does not tell.
    pub fn left_out(&mut self, frames: u64, now: Instant) {
        self.left_out = Some((now, frames));
    }

    /// The queue on the way in ms, when the delay shows one that nothing was
    /// done about yet.
    pub fn queued(&self, now: Instant) -> Option<f64> {
        self.delays.to_act_on(self.lowered_at, now)
    }

    /// Take one report of the device; the new rate, when it changes.
    pub fn report(&mut self, problem: Option<Problem>, client: &ClientMetricsRequest, now: Instant) -> Option<u32> {
        let queue = self.delays.queue_ms(now);
        if self.delays.is_queue(queue) {
            self.link_seen = Some(now);
        }
        self.step = self.step.filter(|step| now.saturating_duration_since(step.at) < TRYING);
        // The first sign of a queue after a step up: just take the step back.
        if queue > RISING_MS && queue <= SURE_QUEUE_MS {
            if let Some(step) = self.failed_step() {
                self.too_much = Some(self.rate);
                self.lowered_at = Some(now);
                self.good = 0;
                self.rate = step.before;
                self.worked = Some(step.before);
                return Some(step.before);
            }
        }
        let since_down = self.lowered_at.map(|at| now.saturating_duration_since(at));
        let next = match problem {
            Some(Problem::Link { through_kbps, waiting_kbit, sure }) => {
                self.good = 0;
                self.link_seen = Some(now);
                self.failed_step();
                if !sure {
                    self.bad = self.bad.saturating_add(1);
                    let urgent = u64::from(waiting_kbit) * 1_000 > u64::from(self.rate) * URGENT_MS;
                    let waits = since_down.is_some_and(|since| since < AFTER_LINK_DOWN);
                    if (self.bad < BAD_BEFORE_DOWN && !urgent) || waits {
                        return None;
                    }
                    // What was done still helps.
                    if waiting_kbit < self.waited / 4 * 3 {
                        self.waited = waiting_kbit;
                        return None;
                    }
                }
                self.for_the_link(through_kbps, waiting_kbit)
            }
            Some(Problem::Other { severity }) => {
                self.good = 0;
                self.bad = self.bad.saturating_add(1);
                if self.link_seen.is_some_and(|at| now.saturating_duration_since(at) < AFTER_DOWN) {
                    self.bad = 0;
                    return None;
                }
                self.for_the_rest(severity, since_down)?
            }
            None => {
                self.bad = 0;
                if queue > RISING_MS {
                    self.good = 0;
                    return None;
                }
                if client.recv_fps < MOVING_FPS {
                    let told = |(at, _): &(Instant, u64)| now.saturating_duration_since(*at) < Duration::from_secs(3);
                    // An older streamer: it may be a still screen, so nothing moves.
                    let (_, left_out) = self.left_out.filter(told)?;
                    if left_out == 0 {
                        self.quiet = (self.quiet + 1) % QUIET_BEFORE_GOOD;
                        if self.quiet != 0 {
                            return None;
                        }
                    }
                }
                if self.good > 0 {
                    // Back at the default without a complaint, an earlier bad time
                    // is forgotten, also when the picture never needed much.
                    if self.rate == self.ceiling {
                        self.worked = Some(u32::MAX);
                    } else if client.recv_bps / 125 >= u64::from(self.rate / 2) {
                        self.worked = Some(self.rate);
                    }
                }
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

    /// The step up that did not hold, if one is being tried.
    fn failed_step(&mut self) -> Option<Step> {
        let step = self.step.take()?;
        if step.past {
            self.patience = self.patience.saturating_mul(2).min(LONGEST_BEFORE_TRYING);
        }
        Some(step)
    }

    fn for_the_link(&mut self, through: u32, waiting: u32) -> u32 {
        // What gets through, less what has to drain.
        let through = if through == 0 { self.rate / 2 } else { through };
        let next = through
            .saturating_sub(waiting / DRAIN_SECONDS)
            .clamp(through / 2, through * 9 / 10)
            .min(self.rate * 9 / 10)
            .max(LOWEST_KBPS.min(self.rate));
        self.too_much = Some(through);
        self.waited = waiting;
        self.attempt = None;
        self.worked = Some(next);
        next
    }

    fn for_the_rest(&mut self, severity: f64, since_down: Option<Duration>) -> Option<u32> {
        if self.gave_up
            || self.bad < BAD_BEFORE_OTHER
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
        self.waited = 0;
        if self.step.is_some_and(|step| step.past) {
            self.patience = GOOD_BEFORE_TRYING;
        }
        // Small, so that one too many hardly shows.
        let mut next = self.rate.saturating_add((self.rate / 10).max(250)).min(self.ceiling);
        let mut past = false;
        if let Some(too_much) = self.too_much {
            let safe = too_much / 100 * 90;
            if self.rate < safe {
                next = next.min(safe);
            } else if self.good < self.patience {
                return None;
            } else {
                // The connection may have got better.
                self.too_much = None;
                past = true;
            }
        }
        self.good = 0;
        self.attempt = None;
        self.step = (next > self.rate).then_some(Step { before: self.rate, at: now, past });
        Some(next)
    }

    /// The picture changed: keep the same share of its default.
    pub fn resize(&mut self, ceiling: u32) -> u32 {
        let share = u64::from(self.rate) * u64::from(ceiling) / u64::from(self.ceiling.max(1));
        self.rate = share.min(u64::from(ceiling)) as u32;
        self.ceiling = ceiling;
        self.attempt = None;
        self.step = None;
        // Pictures of another size take another time.
        self.delays = Delays::default();
        self.rate
    }
}

/// Parse `"WxH"` into `(width, height)`.
pub fn parse_size(size: &str) -> Option<(u32, u32)> {
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(test)]
#[path = "policy_link_tests.rs"]
mod over_a_link;

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
