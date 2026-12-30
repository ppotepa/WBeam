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
    congestion(client, late, drops, latency, waiting, 19_000, None).map(|(problem, _)| problem)
}

#[test]
fn what_waits_to_be_sent_is_the_connection_and_the_rest_is_not() {
    assert_eq!(at_19_mbit(&smooth(), 1, 0, Some(90.0), 100_000), None);
    let receiving = ClientMetricsRequest { recv_bps: 1_250_000, ..smooth() };
    assert_eq!(
        at_19_mbit(&receiving, 0, 0, None, 1_000_000),
        Some(Problem::Link { through_kbps: 10_000, waiting_kbit: 8_000, sure: false })
    );
    assert!(matches!(at_19_mbit(&receiving, 0, 1, None, 0), Some(Problem::Link { .. })));
    // Held by adb: the socket is empty and only the delay tells.
    let trickle = ClientMetricsRequest { recv_bps: 500_000, recv_fps: 8.0, present_fps: 8.0, ..smooth() };
    let held = |report| congestion(report, 0, 0, Some(1_150.0), 0, 19_000, Some(1_000.0)).map(|found| found.0);
    assert_eq!(held(&trickle), Some(Problem::Link { through_kbps: 4_000, waiting_kbit: 4_000, sure: true }));
    // A device that is behind itself holds pictures back too.
    let unread = ClientMetricsRequest { transport_queue_depth: 2, recv_bps: 1_500_000, ..smooth() };
    assert!(matches!(held(&unread), Some(Problem::Other { .. })));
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
        congestion(&report, 0, 0, Some(170.0), 0, 30_000, None)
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
    assert_eq!(congestion(&still, 0, 0, None, 0, 19_000, Some(400.0)), None);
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
            let changed = self.rate.report(problem, &smooth(), now);
            changes.extend(changed.map(|kbps| (self.second, kbps)));
        }
        changes
    }
}

#[test]
fn a_slow_connection_lowers_the_rate_to_what_gets_through_in_one_step() {
    let mut run = Run::new(20_000);
    let slow = |waiting_kbit| Some(Problem::Link { through_kbps: 9_000, waiting_kbit, sure: false });
    // Much waits: act at once, and then give it time to drain.
    assert_eq!(run.seconds(1, slow(13_000)), [(1, 4_667)]);
    assert_eq!(run.seconds(1, slow(9_000)), []);
    assert_eq!(run.seconds(1, slow(6_000)), []);
    assert_eq!(run.seconds(1, slow(3_000)), []);
    // Then up to a little below what was too much, and there it stays for a
    // while instead of running into it again.
    assert_eq!(
        run.seconds(32, None),
        [(18, 5_133), (21, 5_646), (24, 6_210), (27, 6_831), (30, 7_514), (33, 8_100)]
    );
    let later = run.seconds(40, None);
    assert_eq!(later.first(), Some(&(43, 8_910)), "{later:?}");
}

#[test]
fn a_connection_that_stays_slow_is_tried_less_and_less_often() {
    let mut run = Run::new(20_000);
    let slow = Some(Problem::Link { through_kbps: 9_000, waiting_kbit: 13_000, sure: false });
    run.seconds(1, slow);
    // Seconds from one full slow-down to the next try past the limit.
    let mut gaps = Vec::new();
    for _ in 0..3 {
        let began = run.second;
        while run.rate.rate() <= 8_100 {
            run.seconds(1, None);
        }
        gaps.push(run.second - began);
        run.seconds(1, slow);
    }
    assert!(gaps[1] >= gaps[0] + 10 && gaps[2] >= gaps[1] + 20, "{gaps:?}");
}

#[test]
fn pictures_that_are_late_because_they_waited_lower_nothing_more() {
    let mut run = Run::new(20_000);
    run.seconds(1, Some(Problem::Link { through_kbps: 9_000, waiting_kbit: 13_000, sure: false }));
    assert_eq!(run.seconds(14, Some(Problem::Other { severity: 6.0 })), []);
}

#[test]
fn a_lower_rate_that_changes_nothing_is_taken_back() {
    let mut run = Run::new(20_000);
    let slow_device = Some(Problem::Other { severity: 2.5 });
    assert_eq!(run.seconds(60, slow_device), [(3, 14_000), (18, 9_800), (33, 20_000)]);
    // Once all is well it may try again.
    assert_eq!(run.seconds(10, None), []);
    assert_eq!(run.seconds(3, slow_device), [(73, 14_000)]);
    // A step that is only a little better is not help enough.
    assert_eq!(run.seconds(15, Some(Problem::Other { severity: 2.1 })), [(88, 9_800)]);
    assert_eq!(run.seconds(15, Some(Problem::Other { severity: 2.6 })), [(103, 20_000)]);
}

#[test]
fn a_lower_rate_that_helps_is_lowered_further() {
    let mut run = Run::new(20_000);
    let late = |severity| Some(Problem::Other { severity });
    assert_eq!(run.seconds(16, late(8.0)), [(3, 14_000)]);
    assert_eq!(run.seconds(15, late(5.0)), [(18, 9_800)]);
    assert_eq!(run.seconds(15, late(3.0)), [(33, 6_860)]);
}

#[test]
fn a_bad_minute_is_not_remembered_once_the_rate_is_back() {
    let mut run = Run::new(20_000);
    run.seconds(1, Some(Problem::Link { through_kbps: 3_000, waiting_kbit: 13_000, sure: false }));
    assert!(run.rate.worked().is_some_and(|kbps| kbps < 3_000));
    // A picture that needs little: nothing shows what the connection carries.
    run.seconds(200, None);
    assert_eq!(run.rate.rate(), 20_000);
    // The next run starts at the default, also with a larger picture.
    let next = run.rate.worked().map(|kbps| RateControl::new(40_000, kbps, false).rate());
    assert_eq!(next, Some(40_000));
}

#[test]
fn pictures_that_a_decoder_keeps_until_the_next_are_no_queue() {
    let mut rate = RateControl::new(20_000, 20_000, false);
    let start = Instant::now();
    let at = |second| start + Duration::from_secs(second);
    for second in 0..5 {
        rate.delayed(30.0, 60, at(second));
    }
    // Typing: five pictures a second, each shown when the next one is there.
    for second in 5..15 {
        rate.delayed(220.0, 5, at(second));
        assert_eq!(rate.queued(at(second)), None);
    }
    // A connection that carries eight a second holds them far longer.
    for second in 15..17 {
        rate.delayed(1_200.0, 8, at(second));
    }
    assert!(rate.queued(at(16)).is_some());
}

#[test]
fn the_rate_never_falls_below_what_text_needs() {
    let mut run = Run::new(12_000);
    run.seconds(100, Some(Problem::Link { through_kbps: 500, waiting_kbit: 9_000, sure: false }));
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
