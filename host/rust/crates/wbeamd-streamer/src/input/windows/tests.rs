use std::cell::Cell;
use std::io;
use std::time::Duration;

use super::super::wire::tests::{touch, Signer, CANCEL};
use super::super::wire::Contact;
use super::contacts::{Bounds, Phase, Point};
use super::*;

const KEY: &str = "00112233445566778899aabbccddeeff";

fn monitor() -> Bounds {
    Bounds::from_edges(-1600, 100, 0, 1100).unwrap()
}

fn point(x: u16, y: u16) -> Contact {
    Contact { id: 0, x, y }
}

#[test]
fn desktop_scale_does_not_change_physical_touch_mapping() {
    // The same 1280x720 logical canvas on a left-hand monitor at 100–200% DPI.
    for scale in [100, 125, 150, 200] {
        let width = 1280 * scale / 100;
        let height = 720 * scale / 100;
        let bounds = Bounds::from_edges(-width, -height, 0, 0).unwrap();
        let view = View::new(bounds, Some((1280, 720))).unwrap();
        assert_eq!(
            view.locate(point(0, 0)),
            (
                Point {
                    x: -width,
                    y: -height
                },
                true
            )
        );
        assert_eq!(
            view.locate(point(u16::MAX, u16::MAX)),
            (Point { x: -1, y: -1 }, true)
        );
        let (center, inside) = view.locate(point(32_768, 32_768));
        assert!(inside);
        assert!((center.x + width / 2).abs() <= 1);
        assert!((center.y + height / 2).abs() <= 1);
    }
}

#[test]
fn normalized_coordinates_follow_physical_windows_monitor_edges() {
    let view = View::new(monitor(), None).unwrap();
    assert_eq!(view.locate(point(0, 0)), (Point { x: -1600, y: 100 }, true));
    assert_eq!(
        view.locate(point(u16::MAX, u16::MAX)),
        (Point { x: -1, y: 1099 }, true)
    );
}

#[test]
fn scaling_maps_the_picture_and_excludes_both_kinds_of_border() {
    let pillarbox = View::new(monitor(), Some((1920, 1080))).unwrap();
    assert_eq!(
        pillarbox.locate(point(0, 0)),
        (Point { x: -1600, y: 100 }, false)
    );
    assert_eq!(
        pillarbox.locate(point(32_768, 65_535)),
        (Point { x: -800, y: 1099 }, true)
    );
    assert_eq!(
        pillarbox.locate(point(65_535, 65_535)),
        (Point { x: -1, y: 1099 }, false)
    );
    let letterbox = View::new(monitor(), Some((720, 1280))).unwrap();
    assert_eq!(
        letterbox.locate(point(0, 0)),
        (Point { x: -1600, y: 100 }, false)
    );
    assert!(letterbox.locate(point(0, 32_768)).1);
    assert!(!letterbox.locate(point(0, 65_535)).1);
}

#[test]
fn fingers_started_in_borders_are_ignored_and_active_fingers_clamp_to_the_edge() {
    let view = View::new(monitor(), Some((1920, 1080))).unwrap();
    let mut contacts = Contacts::default();
    let now = Instant::now();
    let mut frames = Vec::new();
    let mut send = |frame: &[Pointer]| {
        frames.push(frame.to_vec());
        true
    };
    for snapshot in [
        &[point(0, 0)][..],
        &[point(32_768, 0)],
        &[],
        &[point(32_768, 0)],
        &[point(0, 0)],
        &[],
    ] {
        contacts.update(view, snapshot, now, &mut send);
    }
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0][0].phase, Phase::Down);
    assert_eq!(
        frames[1][0],
        Pointer {
            id: 0,
            point: Point { x: -1600, y: 100 },
            phase: Phase::Update
        }
    );
    assert_eq!(
        frames[2][0],
        Pointer {
            phase: Phase::Up,
            ..frames[1][0]
        }
    );
}

struct Chunks<'a> {
    reads: std::vec::IntoIter<(Permission, Duration, Vec<u8>)>,
    context: &'a Cell<(Permission, Instant)>,
}

impl Read for Chunks<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some((permission, elapsed, bytes)) = self.reads.next() else {
            return Ok(0);
        };
        self.context
            .set((permission, self.context.get().1 + elapsed));
        if bytes.is_empty() {
            return Err(ErrorKind::TimedOut.into());
        }
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

fn read_with(
    reads: Vec<(Permission, Duration, Vec<u8>)>,
    send: &mut impl FnMut(&[Pointer]) -> bool,
) {
    let context = Cell::new((Permission::Allowed, Instant::now()));
    let mut source = Chunks {
        reads: reads.into_iter(),
        context: &context,
    };
    read_touches(
        &mut source,
        Decoder::new(KEY, 7),
        &mut Contacts::default(),
        &AtomicBool::new(false),
        View::new(monitor(), None).unwrap(),
        || context.get().0,
        || context.get().1,
        send,
    );
}

fn read(reads: Vec<(Permission, Duration, Vec<u8>)>) -> Vec<Vec<Pointer>> {
    let mut frames = Vec::new();
    read_with(reads, &mut |frame| {
        frames.push(frame.to_vec());
        true
    });
    frames
}

fn packet(bytes: Vec<u8>) -> (Permission, Duration, Vec<u8>) {
    (Permission::Allowed, Duration::ZERO, bytes)
}

fn phases(frames: &[Vec<Pointer>]) -> Vec<Vec<(u8, Phase)>> {
    frames
        .iter()
        .map(|frame| frame.iter().map(|p| (p.id, p.phase)).collect())
        .collect()
}

#[test]
fn proof_touch_and_display_feedback_share_one_counter_even_after_revocation() {
    let mut signer = Signer::new(KEY, 7);
    let mut decoder = Decoder::new(KEY, 7);
    let (shown, received) = std::sync::mpsc::channel();
    decoder.on_shown(move |seq| shown.send(seq).unwrap());
    assert!(decoder.authenticate(&signer.seal(&[0, 0, 1, 3])));

    let context = Cell::new((Permission::Allowed, Instant::now()));
    let mut frames = Vec::new();
    let down = touch(&[(3, 10, 20)]);
    let mut source = Chunks {
        reads: vec![
            packet(signer.seal(&down)),
            (Permission::Revoked, Duration::ZERO, vec![]),
            // SHOWN still feeds adaptive control. A fresh touch cannot
            // resurrect a grant that was withdrawn on this connection.
            packet(signer.seal(&[9, 0, 4, 0, 0, 0, 42])),
            packet(signer.seal(&down)),
        ]
        .into_iter(),
        context: &context,
    };
    read_touches(
        &mut source,
        decoder,
        &mut Contacts::default(),
        &AtomicBool::new(false),
        View::new(monitor(), None).unwrap(),
        || context.get().0,
        || context.get().1,
        &mut |frame| {
            frames.push(frame.to_vec());
            true
        },
    );
    assert_eq!(
        phases(&frames),
        [vec![(3, Phase::Down)], vec![(3, Phase::Cancel)]]
    );
    assert_eq!(received.try_iter().collect::<Vec<_>>(), [42]);
}

#[test]
fn authenticated_snapshots_move_and_release_multiple_fingers_and_cancel_on_disconnect() {
    let mut signer = Signer::new(KEY, 7);
    let messages = [
        touch(&[(5, 0, 0), (6, 65_535, 0)]),
        touch(&[(6, 65_535, 65_535), (7, 0, 65_535)]),
        touch(&[(6, 0, 65_535)]),
    ];
    let frames = read(
        messages
            .iter()
            .map(|message| packet(signer.seal(message)))
            .collect(),
    );
    assert_eq!(
        phases(&frames),
        [
            vec![(5, Phase::Down), (6, Phase::Down)],
            vec![(5, Phase::Up), (6, Phase::Update), (7, Phase::Down)],
            vec![(7, Phase::Up), (6, Phase::Update)],
            vec![(6, Phase::Cancel)],
        ]
    );
    assert_eq!(frames[1][0].point, frames[0][0].point);
    assert_eq!(frames[3][0].point, frames[2][1].point);
}

#[test]
fn keepalive_preserves_a_press_until_the_authenticated_snapshot_times_out() {
    let mut signer = Signer::new(KEY, 7);
    let down = touch(&[(1, 200, 300)]);
    let frames = read(vec![
        packet(signer.seal(&down)),
        (Permission::Allowed, Duration::from_millis(150), vec![]),
        (Permission::Allowed, Duration::from_millis(850), vec![]),
        packet(signer.seal(&down)),
        packet(signer.seal(&touch(&[]))),
        packet(signer.seal(&down)),
        packet(signer.seal(&CANCEL)),
    ]);
    assert_eq!(
        phases(&frames),
        [
            vec![(1, Phase::Down)],
            vec![(1, Phase::Update)],
            vec![(1, Phase::Cancel)],
            vec![(1, Phase::Down)],
            vec![(1, Phase::Cancel)],
        ]
    );
}

#[test]
fn changing_orientation_during_a_pinch_blocks_both_fingers_until_cancel() {
    let mut signer = Signer::new(KEY, 7);
    let pinch = touch(&[(1, 200, 300), (4, 600, 500)]);
    let frames = read(vec![
        packet(signer.seal(&pinch)),
        (Permission::Paused, Duration::from_millis(100), vec![]),
        packet(signer.seal(&pinch)),
        packet(signer.seal(&touch(&[(4, 400, 500)]))),
        packet(signer.seal(&CANCEL)),
        packet(signer.seal(&pinch)),
    ]);
    assert_eq!(
        phases(&frames),
        [
            vec![(1, Phase::Down), (4, Phase::Down)],
            vec![(1, Phase::Cancel), (4, Phase::Cancel)],
            vec![(1, Phase::Down), (4, Phase::Down)],
            vec![(1, Phase::Cancel), (4, Phase::Cancel)],
        ]
    );
}

#[test]
fn a_pause_clears_the_gesture_and_revocation_permanently_disables_touch() {
    let mut signer = Signer::new(KEY, 7);
    let down = touch(&[(2, 200, 300)]);
    let frames = read(vec![
        packet(signer.seal(&down)),
        (Permission::Paused, Duration::ZERO, vec![]),
        packet(signer.seal(&down)),
        packet(signer.seal(&touch(&[]))),
        packet(signer.seal(&down)),
        (Permission::Revoked, Duration::ZERO, vec![]),
        packet(signer.seal(&touch(&[]))),
        packet(signer.seal(&down)),
    ]);
    assert_eq!(
        phases(&frames),
        [
            vec![(2, Phase::Down)],
            vec![(2, Phase::Cancel)],
            vec![(2, Phase::Down)],
            vec![(2, Phase::Cancel)]
        ]
    );
}

#[test]
fn unauthenticated_frames_cannot_press_and_bad_signatures_release_an_active_press() {
    let mut signer = Signer::new(KEY, 7);
    let down = touch(&[(3, 200, 300)]);
    let mut bad = signer.seal(&down);
    *bad.last_mut().unwrap() ^= 1;
    assert!(read(vec![packet(bad.clone())]).is_empty());
    let press = Signer::new(KEY, 7).seal(&down);
    let frames = read(vec![packet(press), packet(bad), packet(signer.seal(&down))]);
    assert_eq!(
        phases(&frames),
        [vec![(3, Phase::Down)], vec![(3, Phase::Cancel)]]
    );
}

#[test]
fn a_lift_while_the_desktop_is_unavailable_allows_the_next_gesture() {
    let mut signer = Signer::new(KEY, 7);
    let down = touch(&[(2, 200, 300)]);
    let frames = read(vec![
        packet(signer.seal(&down)),
        (Permission::Paused, Duration::ZERO, signer.seal(&down)),
        (Permission::Paused, Duration::ZERO, signer.seal(&touch(&[]))),
        (Permission::Paused, Duration::ZERO, vec![]),
        packet(signer.seal(&down)),
    ]);
    assert_eq!(
        phases(&frames),
        [
            vec![(2, Phase::Down)],
            vec![(2, Phase::Cancel)],
            vec![(2, Phase::Down)],
            vec![(2, Phase::Cancel)],
        ]
    );
}

#[test]
fn failed_cancellation_is_retried_before_new_contacts_can_start() {
    let mut signer = Signer::new(KEY, 7);
    let down = touch(&[(4, 200, 300)]);
    let mut frames = Vec::new();
    read_with(
        vec![
            packet(signer.seal(&down)),
            (Permission::Paused, Duration::ZERO, vec![]),
            packet(signer.seal(&down)),
            packet(signer.seal(&CANCEL)),
            packet(signer.seal(&down)),
        ],
        &mut |frame| {
            frames.push(frame.to_vec());
            frames.len() != 2
        },
    );
    assert_eq!(
        phases(&frames),
        [
            vec![(4, Phase::Down)],
            vec![(4, Phase::Cancel)],
            vec![(4, Phase::Cancel)],
            vec![(4, Phase::Down)],
            vec![(4, Phase::Cancel)],
        ]
    );
}
