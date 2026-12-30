//! What a mouse can do and a touch screen can't.
//!
//! - Tap, then press again and drag: drags with the left button, which selects
//!   text and files and moves things. A plain touch would scroll.
//! - Tap with two fingers: the right button.
//!
//! Everything else reaches the desktop as plain touches. GNOME (43 to 49) does
//! not tell programs that a touch was cancelled, so what was passed on can't be
//! taken back. A touch therefore waits a moment until it is clear what it is.

use super::wire::Contact;

/// Times in milliseconds.
const TAP: u32 = 250;
const AGAIN_WITHIN: u32 = 300;
/// A second press that rests this long holds the button as well.
const HOLD: u32 = 400;
/// The second finger of a tap follows within this time. In fast typing the next
/// finger also comes down before the last one is up, but later.
const TOGETHER: u32 = 60;
const TWO_FINGER_TAP: u32 = 350;
/// Distances as shares of the height of the picture.
const STILL: f64 = 0.02;
const NEAR: f64 = 0.1;
const SIDE_BY_SIDE: f64 = 0.6;

#[derive(Debug, PartialEq)]
pub(super) enum Action {
    /// All the fingers that are down now.
    Touch(Vec<Contact>),
    /// Lifts these fingers, which are all that are down, so that none counts as
    /// a click.
    LiftUnclicked(Vec<Contact>),
    /// The left button of the mouse.
    Press(Contact),
    MoveTo(Contact),
    Release,
    RightClick(Contact),
}

#[derive(Clone, Debug)]
enum State {
    Up { tap: Option<(u32, Contact)> },
    /// One finger that the desktop does not know of yet.
    One { since: u32, start: Contact, after_tap: bool },
    /// Two of them, or the last one of the two.
    Two { since: u32, starts: [Contact; 2], lifting: bool },
    /// Plain touches: the fingers that are `down`, and where those that did not
    /// move went down. `single` as long as there was only one.
    Touching { since: u32, single: bool, still: Vec<Contact>, down: Vec<Contact> },
    Dragging { id: u8 },
    /// Until all fingers are up.
    Ignoring,
}

pub(super) struct Gestures {
    state: State,
    /// Width of the picture divided by its height.
    shape: f64,
}

impl Gestures {
    pub(super) fn new((width, height): (u32, u32)) -> Self {
        let shape = f64::from(width.max(1)) / f64::from(height.max(1));
        Self { state: State::Up { tap: None }, shape }
    }

    /// The size of the picture that the positions are on.
    pub(super) fn resize(&mut self, size: (u32, u32)) {
        self.shape = Self::new(size).shape;
    }

    pub(super) fn is_up(&self) -> bool {
        matches!(self.state, State::Up { .. })
    }

    /// Time alone can decide what this is, without another message.
    pub(super) fn is_waiting(&self) -> bool {
        matches!(self.state, State::One { .. } | State::Two { .. })
    }

    /// The fingers were taken away, for example by a gesture of the device.
    pub(super) fn cancel(&mut self) -> Vec<Action> {
        match std::mem::replace(&mut self.state, State::Up { tap: None }) {
            State::Touching { still, .. } if still.is_empty() => vec![Action::Touch(Vec::new())],
            State::Touching { down, .. } => vec![Action::LiftUnclicked(down)],
            State::Dragging { .. } => vec![Action::Release],
            _ => Vec::new(),
        }
    }

    /// `time` is the clock of the device, in milliseconds.
    pub(super) fn update(&mut self, time: u32, contacts: &[Contact]) -> Vec<Action> {
        let mut actions = Vec::new();
        self.state = self.next(time, contacts, &mut actions);
        actions
    }

    fn next(&self, time: u32, contacts: &[Contact], actions: &mut Vec<Action>) -> State {
        let after = |since: u32| time.wrapping_sub(since);
        let touch = |contacts: &[Contact]| Action::Touch(contacts.to_vec());
        match self.state.clone() {
            State::Up { tap } => match *contacts {
                [] => State::Up { tap },
                [start] => {
                    let after_tap = tap.is_some_and(|(at, place)| {
                        after(at) <= AGAIN_WITHIN && self.distance(&place, &start) <= NEAR
                    });
                    State::One { since: time, start, after_tap }
                }
                [a, b] if self.distance(&a, &b) <= SIDE_BY_SIDE => {
                    State::Two { since: time, starts: [a, b], lifting: false }
                }
                _ => {
                    actions.push(touch(contacts));
                    self.touching(time, false, contacts, contacts, contacts)
                }
            },

            State::One { since, start, after_tap } => {
                let Some(now) = contacts.iter().find(|contact| contact.id == start.id) else {
                    actions.extend([touch(&[start]), touch(&[])]);
                    let tap = !after_tap && after(since) <= TAP;
                    let up = Self { state: State::Up { tap: tap.then_some((time, start)) }, ..*self };
                    return up.next(time, contacts, actions);
                };
                if let [a, b] = *contacts {
                    if !after_tap && after(since) <= TOGETHER && self.distance(&a, &b) <= SIDE_BY_SIDE {
                        return State::Two { since, starts: [a, b], lifting: false };
                    }
                }
                let single = contacts.len() == 1;
                let moved = self.distance(&start, now) > STILL;
                if single && after_tap && (moved || after(since) >= HOLD) {
                    actions.extend([Action::Press(start), Action::MoveTo(*now)]);
                    State::Dragging { id: start.id }
                } else if !single || (!after_tap && (moved || after(since) >= TOGETHER)) {
                    actions.extend([touch(&[start]), touch(contacts)]);
                    self.touching(since, single, &[start], &[start], contacts)
                } else {
                    State::One { since, start, after_tap }
                }
            }

            State::Two { since, starts, lifting } => {
                let late = after(since) > TWO_FINGER_TAP;
                if contacts.is_empty() {
                    actions.extend((!late).then_some(Action::RightClick(starts[0])));
                    return State::Up { tap: None };
                }
                let still = contacts.iter().all(|now| {
                    starts.iter().any(|start| start.id == now.id && self.distance(start, now) <= STILL)
                });
                let lifting = lifting || contacts.len() < 2;
                if still && !late {
                    State::Two { since, starts, lifting }
                } else if lifting {
                    State::Ignoring
                } else {
                    actions.extend([touch(&starts), touch(contacts)]);
                    self.touching(since, false, &starts, &starts, contacts)
                }
            }

            State::Touching { since, single, still, down } => {
                actions.push(touch(contacts));
                match *contacts {
                    [] => {
                        let tap = still.first().filter(|_| single && after(since) <= TAP);
                        State::Up { tap: tap.map(|start| (time, *start)) }
                    }
                    [now] => {
                        let single = single && now.id == down[0].id;
                        self.touching(since, single, &still, &down, contacts)
                    }
                    _ => self.touching(since, false, &still, &down, contacts),
                }
            }

            State::Dragging { id } => match contacts.iter().find(|contact| contact.id == id) {
                Some(now) => {
                    actions.push(Action::MoveTo(*now));
                    State::Dragging { id }
                }
                None => {
                    actions.push(Action::Release);
                    ignore_until_up(contacts)
                }
            },
            State::Ignoring => ignore_until_up(contacts),
        }
    }

    /// `still` and `down` are those from before `contacts`.
    fn touching(
        &self, since: u32, single: bool, still: &[Contact], down: &[Contact], contacts: &[Contact],
    ) -> State {
        let start_of = |now: &Contact| {
            let start = match still.iter().find(|start| start.id == now.id) {
                Some(start) => *start,
                None if down.iter().any(|other| other.id == now.id) => return None,
                None => *now,
            };
            (self.distance(&start, now) <= STILL).then_some(start)
        };
        let still = contacts.iter().filter_map(start_of).collect();
        State::Touching { since, single, still, down: contacts.to_vec() }
    }

    fn distance(&self, a: &Contact, b: &Contact) -> f64 {
        let along = |a: u16, b: u16| (f64::from(a) - f64::from(b)) / 65_535.0;
        (along(a.x, b.x) * self.shape).hypot(along(a.y, b.y))
    }
}

fn ignore_until_up(contacts: &[Contact]) -> State {
    if contacts.is_empty() { State::Up { tap: None } } else { State::Ignoring }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    fn at(id: u8, x: u16, y: u16) -> Contact {
        Contact { id, x, y }
    }

    const A: Contact = Contact { id: 0, x: 20_000, y: 20_000 };
    const B: Contact = Contact { id: 1, x: 24_000, y: 21_000 };

    /// The actions after each (time, fingers).
    fn run(steps: &[(u32, &[Contact])]) -> Vec<Vec<Action>> {
        let mut gestures = Gestures::new((1920, 1080));
        // Near the end of the range, so that the clock wraps in between.
        let start = u32::MAX - 100;
        steps.iter().map(|(time, contacts)| gestures.update(start.wrapping_add(*time), contacts)).collect()
    }

    fn down(contacts: &[Contact]) -> Action {
        Touch(contacts.to_vec())
    }

    #[test]
    fn a_tap_a_long_press_and_a_slide_stay_plain_touches() {
        assert_eq!(run(&[(0, &[A]), (40, &[])]), [vec![], vec![down(&[A]), down(&[])]]);

        let actions = run(&[(0, &[A]), (30, &[A]), (60, &[A]), (700, &[A]), (710, &[])]);
        assert_eq!(actions[..2], [[], []]);
        assert_eq!(actions[2], [down(&[A]), down(&[A])]);
        assert_eq!(actions[3..], [[down(&[A])], [down(&[])]]);

        // Begins where the finger went down, and at once when it moves.
        let slid = at(0, 40_000, 20_000);
        assert_eq!(run(&[(0, &[A]), (10, &[slid])])[1], [down(&[A]), down(&[slid])]);
    }

    #[test]
    fn a_tap_and_a_drag_hold_the_left_button() {
        let (again, near, far) = (at(0, 20_300, 20_100), at(0, 20_400, 20_100), at(0, 30_000, 20_100));
        for tap in [40, 120] {
            let actions = run(&[
                (0, &[A]), (tap - 1, &[A]), (tap, &[]),
                (200, &[again]), (300, &[near]), (320, &[far]), (340, &[far, B]), (400, &[]),
            ]);
            assert_eq!(actions[3..5], [[], []]);
            assert_eq!(actions[5], [Press(again), MoveTo(far)]);
            assert_eq!(actions[6], [MoveTo(far)]);
            assert_eq!(actions[7], [Release]);
        }
    }

    #[test]
    fn a_tap_and_a_long_press_hold_it_too() {
        let actions = run(&[(0, &[A]), (80, &[]), (200, &[A]), (450, &[A]), (700, &[A]), (710, &[])]);
        assert_eq!(actions[3], []);
        assert_eq!(actions[4], [Press(A), MoveTo(A)]);
        assert_eq!(actions[5], [Release]);
    }

    #[test]
    fn a_double_tap_stays_a_double_tap() {
        let actions = run(&[(0, &[A]), (50, &[]), (200, &[A]), (270, &[]), (400, &[A]), (500, &[A])]);
        assert_eq!(actions[3], [down(&[A]), down(&[])]);
        // The third is not part of it, and no drag.
        assert_eq!(actions[5], [down(&[A]), down(&[A])]);
    }

    #[test]
    fn only_a_quick_tap_nearby_starts_a_drag() {
        let (far, slid) = (at(0, 40_000, 40_000), at(0, 24_000, 20_000));
        let cases: [&[(u32, &[Contact])]; 5] = [
            &[(0, &[A]), (80, &[]), (500, &[A])],                   // too late
            &[(0, &[A]), (80, &[]), (200, &[far])],                 // elsewhere
            &[(0, &[A]), (100, &[A]), (400, &[]), (500, &[A])],     // was a long press
            &[(0, &[A]), (50, &[slid]), (80, &[]), (200, &[slid])], // was a flick
            &[(0, &[A]), (70, &[A]), (80, &[slid]), (90, &[]), (200, &[slid])],
        ];
        for case in cases {
            let (time, last) = *case.last().unwrap();
            let moved = [at(0, last[0].x + 9000, last[0].y)];
            let steps = [case, &[(time + 10, &moved[..])]].concat();
            assert_eq!(run(&steps).pop().unwrap(), [down(last), down(&moved)], "{case:?}");
        }
    }

    #[test]
    fn two_fingers_tap_for_the_right_button() {
        let actions = run(&[(0, &[A]), (20, &[A, B]), (100, &[A, B]), (150, &[B]), (180, &[])]);
        assert_eq!(actions, [vec![], vec![], vec![], vec![], vec![RightClick(A)]]);
        // Down and up in one message each.
        assert_eq!(run(&[(0, &[A, B]), (100, &[])])[1], [RightClick(A)]);
    }

    #[test]
    fn the_last_finger_of_two_can_still_change_the_mind() {
        let slid = at(0, 24_000, 20_000);
        let cases: [&[(u32, &[Contact])]; 3] = [
            &[(0, &[A]), (20, &[A, B]), (100, &[A]), (200, &[slid]), (300, &[])],
            &[(0, &[A]), (20, &[A, B]), (100, &[A]), (3000, &[A]), (3100, &[])],
            &[(0, &[A]), (20, &[A, B]), (100, &[A]), (3100, &[])],
        ];
        for case in cases {
            assert!(run(case).iter().all(Vec::is_empty), "{case:?}");
        }
    }

    #[test]
    fn zooming_typing_and_three_fingers_are_no_right_click() {
        let (apart, key, third) = (at(1, 30_000, 21_000), at(1, 60_000, 21_000), at(2, 28_000, 20_000));
        let cases: [&[(u32, &[Contact])]; 5] = [
            &[(0, &[A]), (20, &[A, B]), (90, &[A, apart]), (120, &[A]), (130, &[])],
            &[(0, &[A]), (110, &[A, B]), (150, &[B]), (200, &[])], // one key after the other
            &[(0, &[A]), (20, &[A, key]), (100, &[key]), (120, &[])], // two thumbs
            &[(0, &[A]), (20, &[A, B]), (30, &[A, B, third]), (100, &[A]), (120, &[])],
            &[(0, &[A]), (20, &[A, B]), (400, &[A, B]), (600, &[A]), (620, &[])],
        ];
        for case in cases {
            let actions: Vec<Action> = run(case).into_iter().flatten().collect();
            assert!(actions.iter().all(|action| matches!(action, Touch(_))), "{actions:?}");
            // Every finger goes down where it touched the glass, and all are up at the end.
            assert_eq!(actions[0], down(&[A, B][..if actions[0] == down(&[A]) { 1 } else { 2 }]));
            assert_eq!(actions.last(), Some(&down(&[])));
        }
    }

    #[test]
    fn a_cancel_leaves_nothing_pressed_and_no_click() {
        let after = |steps: &[(u32, &[Contact])]| {
            let mut gestures = Gestures::new((1920, 1080));
            for (time, contacts) in steps {
                gestures.update(*time, contacts);
            }
            let actions = gestures.cancel();
            assert!(gestures.is_up() && gestures.cancel().is_empty());
            actions
        };
        let slid = at(0, 40_000, 20_000);
        assert_eq!(after(&[(0, &[A]), (20, &[A, B])]), [], "nobody knew of them");
        assert_eq!(after(&[(0, &[A]), (100, &[A])]), [LiftUnclicked(vec![A])]);
        let third = at(2, 28_000, 20_000);
        assert_eq!(after(&[(0, &[A]), (20, &[A, B]), (30, &[A, B, third])]), [LiftUnclicked(vec![A, B, third])]);
        // One finger went back to where it began: it moved all the same.
        assert_eq!(after(&[(0, &[A]), (100, &[slid]), (120, &[A])]), [down(&[])]);
        assert_eq!(after(&[(0, &[A]), (100, &[slid]), (120, &[slid, B])]), [LiftUnclicked(vec![slid, B])]);
        assert_eq!(after(&[(0, &[A]), (100, &[slid])]), [down(&[])]);
        assert_eq!(after(&[(0, &[A]), (50, &[]), (150, &[A]), (200, &[slid])]), [Release]);
    }
}
