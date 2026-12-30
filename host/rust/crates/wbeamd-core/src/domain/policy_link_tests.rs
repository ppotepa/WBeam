//! The rate control against a simulated connection, in virtual time: what a
//! user sees when the way to the device is slow, gets slow, or is only uneven.

use std::collections::VecDeque;

use super::*;

const DEFAULT_KBPS: u32 = 30_000;
const FPS: f64 = 60.0;
/// Where the frames wait that nobody sees: adb, the cable and the device.
const HIDDEN_KBIT: f64 = 8_000.0;
/// The socket of the streamer behind that; beyond it the sender drops frames.
const SOCKET_KBIT: f64 = 4_000.0;
const PROPAGATION_MS: f64 = 5.0;

struct Way {
    /// The capacity in kbit/s at a second of the run.
    capacity: fn(u64) -> u32,
    jitter_ms: f64,
    /// Every so many seconds nothing arrives for half a second.
    stall_every: Option<u64>,
    decode_ms: f64,
    /// The encoder puts out no less than this while the screen moves, however
    /// low the rate, unless frames are left out.
    floor_kbps: u32,
    /// Frames are left out before the encoder, as the streamer does.
    budget: bool,
    /// The streamer says how many; an older one does not.
    tells: bool,
    /// From this second on somebody types: three pictures a second.
    typing_from: Option<u64>,
    /// How long a frame takes to encode, when the screen moves and when not.
    encode_ms: (f64, f64),
    /// Beyond so many waiting frames the device drops the oldest.
    device_holds: usize,
    /// The screen moves for 12 seconds and rests for 3.
    rests: bool,
}

const FAST: Way = Way {
    capacity: |_| 200_000,
    jitter_ms: 2.0,
    stall_every: None,
    decode_ms: 6.0,
    floor_kbps: 3_800,
    budget: true,
    tells: true,
    typing_from: None,
    encode_ms: (8.0, 8.0),
    device_holds: 60,
    rests: true,
};

#[derive(Debug, Clone, Copy)]
struct Second {
    rate: u32,
    /// Of the frames that were shown in it.
    p95_ms: Option<f64>,
    shown: usize,
    link: bool,
    other: bool,
}

struct Frame {
    captured: f64,
    /// When it was encoded and given to the connection.
    handed: f64,
    kbit: f64,
    /// What has not gone over the connection yet.
    unsent: f64,
}

fn run(way: &Way, seconds: u64) -> Vec<Second> {
    let start = Instant::now();
    let mut rate = RateControl::new(DEFAULT_KBPS, DEFAULT_KBPS, false);
    // A fixed seed: the same run every time.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut to_send: VecDeque<Frame> = VecDeque::new();
    // (arrives, captured, handed, kbit) and at the device (arrived, captured, handed).
    let mut on_the_way: VecDeque<(f64, f64, f64, f64)> = VecDeque::new();
    let mut at_device: VecDeque<(f64, f64, f64)> = VecDeque::new();
    let (mut next_capture, mut last_arrival, mut decoded_at) = (0.0_f64, 0.0_f64, 0.0_f64);
    let (mut arrived, mut arrived_kbit) = (0u32, 0.0);
    let mut delays: Vec<f64> = Vec::new();
    let mut way_ms = f64::INFINITY;
    // Kbit that came out of the encoder and that the rate has not carried off.
    let mut owed = 0.0_f64;
    let mut skipped = 0;
    let mut run = Vec::new();

    for ms in 0..seconds * 1_000 {
        let t = ms as f64;
        let second = ms / 1_000;
        owed = (owed - f64::from(rate.rate()) / 1_000.0).max(0.0);
        if t >= next_capture {
            let typing = way.typing_from.is_some_and(|from| second >= from);
            let moving = !typing && (!way.rests || second % 15 < 12);
            next_capture += match () {
                () if typing => 1_000.0 / 3.0,
                () if moving => 1_000.0 / FPS,
                () => 500.0,
            };
            let size = f64::from(rate.rate()) / FPS * (0.7 + 0.6 * random());
            let kbit = if moving { size.max(f64::from(way.floor_kbps) / FPS) } else { size / 10.0 };
            let backlog: f64 = to_send.iter().map(|frame| frame.unsent).sum();
            let left_out = way.budget && owed > f64::from(rate.rate()) * 0.15;
            skipped += u64::from(left_out);
            if !left_out && backlog + kbit <= HIDDEN_KBIT + SOCKET_KBIT {
                owed = (owed + kbit).min(f64::from(rate.rate()) * 1.5);
                let handed = t + if moving { way.encode_ms.0 } else { way.encode_ms.1 };
                to_send.push_back(Frame { captured: t, handed, kbit, unsent: kbit });
            }
        }
        // What the connection carries in this millisecond.
        let mut budget = f64::from((way.capacity)(second)) / 1_000.0;
        while let Some(frame) = to_send.front_mut() {
            if t < frame.handed || budget <= 0.0 {
                break;
            }
            let part = budget.min(frame.unsent);
            frame.unsent -= part;
            budget -= part;
            if frame.unsent > 0.0 {
                break;
            }
            let mut arrives = t + PROPAGATION_MS + way.jitter_ms * random();
            if let Some(every) = way.stall_every {
                // Half a second, starting in the middle of a second.
                let into = (arrives - 500.0).rem_euclid(every as f64 * 1_000.0);
                if arrives > every as f64 * 1_000.0 && into < 500.0 {
                    arrives += 500.0 - into;
                }
            }
            // One connection: nothing overtakes.
            last_arrival = arrives.max(last_arrival);
            on_the_way.push_back((last_arrival, frame.captured, frame.handed, frame.kbit));
            to_send.pop_front();
        }
        while on_the_way.front().is_some_and(|(arrives, ..)| *arrives <= t) {
            let (arrives, captured, handed, kbit) = on_the_way.pop_front().unwrap();
            arrived += 1;
            arrived_kbit += kbit;
            at_device.push_back((arrives, captured, handed));
            // A device that is behind drops the oldest pictures.
            if at_device.len() > way.device_holds {
                at_device.pop_front();
            }
        }
        if let Some(&(arrives, captured, handed)) = at_device.front() {
            if t >= decoded_at.max(arrives) + way.decode_ms {
                decoded_at = t;
                at_device.pop_front();
                delays.push(t + PROPAGATION_MS - captured);
                way_ms = way_ms.min(t + PROPAGATION_MS - handed);
            }
        }
        if ms % 1_000 != 999 {
            continue;
        }

        let now = start + Duration::from_millis(ms);
        delays.sort_by(f64::total_cmp);
        let p95_ms = delays.get(delays.len().saturating_sub(1) * 95 / 100).copied();
        if !delays.is_empty() {
            rate.delayed(way_ms, delays.len() as u64, now);
        }
        let client = ClientMetricsRequest {
            recv_fps: f64::from(arrived),
            present_fps: delays.len() as f64,
            recv_bps: (arrived_kbit * 125.0) as u64,
            transport_queue_depth: at_device.len().saturating_sub(1) as u32,
            ..Default::default()
        };
        let backlog: f64 = to_send.iter().map(|frame| frame.unsent).sum();
        let waiting = ((backlog - HIDDEN_KBIT).max(0.0) * 125.0) as u64;
        let mut now_at = Second { rate: rate.rate(), p95_ms, shown: delays.len(), link: false, other: false };
        if way.tells {
            rate.left_out(skipped, now);
        }
        skipped = 0;
        // As the service does: the first seconds of a stream change nothing.
        if second >= 8 {
            let queued = rate.queued(now);
            let problem = congestion(&client, 0, 0, p95_ms, waiting, rate.rate(), queued).map(|found| found.0);
            now_at.link = matches!(problem, Some(Problem::Link { .. }));
            now_at.other = matches!(problem, Some(Problem::Other { .. }));
            rate.report(problem, &client, now);
        }
        run.push(now_at);
        delays.clear();
        way_ms = f64::INFINITY;
        arrived = 0;
        arrived_kbit = 0.0;
    }
    run
}

/// The connection gets slow after this many seconds.
const LIMIT_AT: usize = 10;

/// Seconds after the limit until the delay is under `under`, and the worst
/// delay after that.
fn settles(run: &[Second], under: f64) -> (usize, f64) {
    let limited = &run[LIMIT_AT..];
    let high = |second: &Second| second.p95_ms.is_some_and(|ms| ms >= under);
    let first_high = limited.iter().position(high).unwrap_or(0);
    let settled = first_high + limited[first_high..].iter().position(|second| !high(second)).unwrap_or(usize::MAX - first_high);
    let after = limited.get(settled..).unwrap_or_default();
    (settled, after.iter().filter_map(|second| second.p95_ms).fold(0.0, f64::max))
}

fn row(name: &str, run: &[Second], under: f64) {
    let (settled, after) = settles(run, under);
    let worst = run.iter().filter_map(|second| second.p95_ms).fold(0.0, f64::max);
    let lowest = run.iter().map(|second| second.rate).min().unwrap_or(0);
    let lowerings = run.windows(2).filter(|pair| pair[1].rate < pair[0].rate).count();
    println!(
        "{name:<22} under {under:>3.0} ms after {settled:>3} s, then worst {after:>5.0} ms | worst {worst:>5.0} ms | rate lowest {lowest:>5} last {:>5} | {lowerings} lowerings",
        run.last().map_or(0, |second| second.rate),
    );
}

#[test]
fn a_connection_that_gets_slow_is_soon_quick_again() {
    let ten = run(&Way { capacity: |s| if s < 10 { 200_000 } else { 10_000 }, ..FAST }, 70);
    row("10 Mbit", &ten, 200.0);
    // As much to encode all the time: a rest would empty any queue.
    let busy = Way { capacity: |s| if s < 10 { 200_000 } else { 4_000 }, rests: false, ..FAST };
    let four = run(&busy, 70);
    row("4 Mbit", &four, 300.0);
    let (settled, after) = settles(&ten, 200.0);
    assert!(settled <= 6 && after < 300.0, "10 Mbit: {settled} s, {after} ms");
    let (settled, after) = settles(&four, 300.0);
    assert!(settled <= 15, "4 Mbit: {settled} s, {after} ms");
    assert!(four[LIMIT_AT + settled..].iter().all(|second| second.shown >= 8));
    // An encoder that does not hold the rate fills the connection for good.
    let stubborn = run(&Way { budget: false, ..busy }, 70);
    row("4 Mbit, none left out", &stubborn, 300.0);
    assert!(settles(&stubborn, 300.0).0 > 30);
}

#[test]
fn the_rate_comes_back_when_the_connection_does() {
    let capacity = |s| if (10..40).contains(&s) { 6_000 } else { 30_000 * 4 };
    let back = run(&Way { capacity, ..FAST }, 140);
    row("30 to 6 to fast", &back, 200.0);
    let again = back.iter().skip(40).position(|second| second.rate >= DEFAULT_KBPS * 8 / 10);
    println!("80 % of the default again {again:?} s after the connection");
    assert!(again.is_some_and(|seconds| seconds <= 90), "{again:?}");
}

/// Seconds after `from` until the rate is 80 % of the default.
fn back_after(run: &[Second], from: usize) -> Option<usize> {
    run.iter().skip(from).position(|second| second.rate >= DEFAULT_KBPS * 8 / 10)
}

/// Pictures so large that a slow connection shows fewer than ten a second.
const LARGE: Way = Way { floor_kbps: 18_000, rests: false, ..FAST };

#[test]
fn fewer_than_ten_pictures_a_second_are_no_still_screen() {
    let capacity = |s| if (10..40).contains(&s) { 3_000 } else { 200_000 };
    let told = run(&Way { capacity, ..LARGE }, 200);
    let slow = &told[25..40];
    assert!(slow.iter().all(|second| second.shown < 10), "{:?}", slow.iter().map(|s| s.shown).max());
    row("30 to 3 to fast, busy", &told, 300.0);
    let again = back_after(&told, 40);
    println!("80 % of the default again {again:?} s after the connection");
    assert!(again.is_some_and(|seconds| seconds <= 150), "{again:?}");
    // An older streamer does not say: as before, the rate stays where it is.
    let older = run(&Way { capacity, tells: false, ..LARGE }, 200);
    row("the same, older streamer", &older, 300.0);
    assert_eq!(back_after(&older, 40), None);
}

#[test]
fn the_rate_recovers_while_somebody_only_types() {
    let capacity = |s| if (10..70).contains(&s) { 3_000 } else { 200_000 };
    let typed = run(&Way { capacity, typing_from: Some(70), ..LARGE }, 370);
    row("bad minute, then typing", &typed, 300.0);
    let (bad, after) = (typed[69].rate, typed[369].rate);
    println!("after the bad minute {bad}, after five minutes of typing {after}");
    assert!(after >= 3 * bad, "{bad} then {after}");
}

#[test]
fn an_uneven_fast_connection_keeps_its_rate() {
    let uneven = run(&Way { jitter_ms: 80.0, ..FAST }, 130);
    row("jitter 0-80 ms", &uneven, 200.0);
    let stalls = run(&Way { stall_every: Some(7), ..FAST }, 130);
    row("stalls of 500 ms", &stalls, 200.0);
    for run in [uneven, stalls] {
        assert!(run.iter().all(|second| second.rate == DEFAULT_KBPS), "{:?}", run.iter().map(|s| s.rate).min());
    }
}

#[test]
fn a_slow_encoder_is_not_taken_for_a_slow_connection() {
    let slow = run(&Way { encode_ms: (120.0, 20.0), ..FAST }, 90);
    row("encoder 20/120 ms", &slow, 200.0);
    assert!(slow.iter().all(|second| !second.link && second.rate == DEFAULT_KBPS));
}

#[test]
fn a_slow_device_is_not_taken_for_a_slow_connection() {
    let slow = run(&Way { decode_ms: 30.0, device_holds: 3, rests: false, ..FAST }, 60);
    row("decoder 30 ms a frame", &slow, 200.0);
    assert!(slow.iter().all(|second| !second.link));
    assert!(slow.iter().any(|second| second.other));
}
