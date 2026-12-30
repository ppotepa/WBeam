//! Turns "these fingers are down now" into the events of a multi-touch screen.

use std::io;

use super::uinput::code;
use super::wire::{Contact, MAX_CONTACTS};

/// (type, code, value)
pub(super) type RawEvent = (u16, u16, i32);

pub(super) trait EventSink {
    fn emit(&mut self, events: &[RawEvent]) -> io::Result<()>;

    /// From an on-screen keyboard. Only GNOME's own session can type it.
    fn type_text(&mut self, _text: &str) {}
}

/// The part of the picture that shows the display, as shares of the picture.
/// The rest are black borders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Area {
    start: (f64, f64),
    size: (f64, f64),
    /// See `Placement::turn`.
    turn: u32,
}

impl Area {
    pub(super) const WHOLE: Self = Self { start: (0.0, 0.0), size: (1.0, 1.0), turn: 0 };

    /// A display of this shape in the middle of a picture of that shape.
    pub(super) fn fitted(display: (u32, u32), picture: (u32, u32)) -> Self {
        let shape = |(width, height): (u32, u32)| f64::from(width.max(1)) / f64::from(height.max(1));
        let ratio = shape(display) / shape(picture);
        let size = if ratio > 1.0 { (1.0, 1.0 / ratio) } else { (ratio, 1.0) };
        Self { start: ((1.0 - size.0) / 2.0, (1.0 - size.1) / 2.0), size, turn: 0 }
    }

    /// The picture is upright, but the desktop expects touches as if the screen
    /// itself were turned, and turns them again.
    pub(super) fn turned(self, turn: u32) -> Self {
        Self { turn, ..self }
    }

    /// The position on the display, and whether it was on the display at all. A
    /// position outside moves to the edge.
    pub(super) fn locate(&self, contact: Contact) -> (Contact, bool) {
        let along = |value: u16, start: f64, size: f64| (f64::from(value) / 65_535.0 - start) / size;
        let x = along(contact.x, self.start.0, self.size.0);
        let y = along(contact.y, self.start.1, self.size.1);
        let whole = |share: f64| (share.clamp(0.0, 1.0) * 65_535.0).round() as u16;
        let inside = (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y);
        let (x, y) = match self.turn {
            1 => (y, 1.0 - x),
            2 => (1.0 - x, 1.0 - y),
            3 => (1.0 - y, x),
            4 => (1.0 - x, y),
            5 => (y, x),
            6 => (x, 1.0 - y),
            7 => (1.0 - y, 1.0 - x),
            _ => (x, y),
        };
        (Contact { x: whole(x), y: whole(y), ..contact }, inside)
    }
}

pub(super) struct TouchScreen<S> {
    pub(super) area: Area,
    sink: S,
    slots: [Option<Contact>; MAX_CONTACTS],
    tracking_id: u16,
}

impl<S: EventSink> TouchScreen<S> {
    pub(super) fn new(sink: S) -> Self {
        Self { area: Area::WHOLE, sink, slots: [None; MAX_CONTACTS], tracking_id: 0 }
    }

    /// `contacts` are all the fingers on the glass, each id at most once.
    pub(super) fn apply(&mut self, contacts: &[Contact]) -> io::Result<()> {
        let was_down = self.pressed() > 0;
        let mut events = Vec::new();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let lifted = slot.is_some_and(|held| contacts.iter().all(|c| c.id != held.id));
            if lifted {
                *slot = None;
                events.push((code::EV_ABS, code::ABS_MT_SLOT, index as i32));
                events.push((code::EV_ABS, code::ABS_MT_TRACKING_ID, -1));
            }
        }
        // A finger may not leave a slot and another one take it in one report.
        if !events.is_empty() && self.pressed() > 0 {
            events.push((code::EV_SYN, code::SYN_REPORT, 0));
        } else if !events.is_empty() {
            events.push((code::EV_KEY, code::BTN_TOUCH, 0));
            events.push((code::EV_SYN, code::SYN_REPORT, 0));
        }
        let was_down = was_down && self.pressed() > 0;

        let reports = events.len();
        for contact in contacts.iter().take(MAX_CONTACTS) {
            let known = self.slots.iter().position(|s| s.is_some_and(|held| held.id == contact.id));
            let (contact, _) = self.area.locate(*contact);
            let Some(index) = known.or_else(|| self.slots.iter().position(Option::is_none)) else {
                break;
            };
            if self.slots[index] == Some(contact) {
                continue;
            }
            events.push((code::EV_ABS, code::ABS_MT_SLOT, index as i32));
            if known.is_none() {
                self.tracking_id = self.tracking_id.wrapping_add(1);
                events.push((code::EV_ABS, code::ABS_MT_TRACKING_ID, i32::from(self.tracking_id)));
            }
            events.push((code::EV_ABS, code::ABS_MT_POSITION_X, i32::from(contact.x)));
            events.push((code::EV_ABS, code::ABS_MT_POSITION_Y, i32::from(contact.y)));
            self.slots[index] = Some(contact);
        }
        if events.len() > reports {
            if !was_down {
                events.push((code::EV_KEY, code::BTN_TOUCH, 1));
            }
            // For programs that only know a single finger.
            if let Some(first) = self.slots.iter().flatten().next() {
                events.push((code::EV_ABS, code::ABS_X, i32::from(first.x)));
                events.push((code::EV_ABS, code::ABS_Y, i32::from(first.y)));
            }
            events.push((code::EV_SYN, code::SYN_REPORT, 0));
        }
        if events.is_empty() {
            return Ok(());
        }
        self.sink.emit(&events)
    }

    pub(super) fn pressed(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[derive(Default)]
    pub(in crate::input) struct Recorder(Vec<RawEvent>);

    impl Recorder {
        pub(in crate::input) fn take(&mut self) -> Vec<RawEvent> {
            std::mem::take(&mut self.0)
        }
    }

    impl<S> TouchScreen<S> {
        pub(in crate::input) fn sink(&mut self) -> &mut S {
            &mut self.sink
        }
    }

    impl EventSink for Recorder {
        fn emit(&mut self, events: &[RawEvent]) -> io::Result<()> {
            self.0.extend_from_slice(events);
            Ok(())
        }
    }

    fn at(id: u8, x: u16, y: u16) -> Contact {
        Contact { id, x, y }
    }

    fn after(screen: &mut TouchScreen<Recorder>, contacts: &[Contact]) -> Vec<RawEvent> {
        screen.sink.0.clear();
        screen.apply(contacts).unwrap();
        screen.sink.0.clone()
    }

    const SYN: RawEvent = (code::EV_SYN, code::SYN_REPORT, 0);

    #[test]
    fn a_tap_is_one_press_and_one_release() {
        let mut screen = TouchScreen::new(Recorder::default());
        assert_eq!(
            after(&mut screen, &[at(4, 100, 200)]),
            [
                (code::EV_ABS, code::ABS_MT_SLOT, 0),
                (code::EV_ABS, code::ABS_MT_TRACKING_ID, 1),
                (code::EV_ABS, code::ABS_MT_POSITION_X, 100),
                (code::EV_ABS, code::ABS_MT_POSITION_Y, 200),
                (code::EV_KEY, code::BTN_TOUCH, 1),
                (code::EV_ABS, code::ABS_X, 100),
                (code::EV_ABS, code::ABS_Y, 200),
                SYN,
            ]
        );
        // The repeated state of a finger that does not move.
        assert!(after(&mut screen, &[at(4, 100, 200)]).is_empty());
        assert_eq!(
            after(&mut screen, &[]),
            [
                (code::EV_ABS, code::ABS_MT_SLOT, 0),
                (code::EV_ABS, code::ABS_MT_TRACKING_ID, -1),
                (code::EV_KEY, code::BTN_TOUCH, 0),
                SYN,
            ]
        );
        assert!(after(&mut screen, &[]).is_empty());
    }

    #[test]
    fn a_second_finger_keeps_its_slot_when_the_first_leaves() {
        let mut screen = TouchScreen::new(Recorder::default());
        after(&mut screen, &[at(0, 1, 1), at(1, 2, 2)]);
        let events = after(&mut screen, &[at(1, 3, 3)]);
        assert_eq!(events[..3], [
            (code::EV_ABS, code::ABS_MT_SLOT, 0),
            (code::EV_ABS, code::ABS_MT_TRACKING_ID, -1),
            SYN,
        ]);
        assert_eq!(events[3], (code::EV_ABS, code::ABS_MT_SLOT, 1));
        // One finger is still down, so the screen as a whole stays pressed.
        assert!(events.iter().all(|e| e.1 != code::BTN_TOUCH || e.0 != code::EV_KEY));
        assert_eq!(screen.pressed(), 1);
    }

    #[test]
    fn borders_do_not_count_as_the_display() {
        // A 16:10 display in a 16:9 picture has borders of a twentieth each.
        let area = Area::fitted((1920, 1200), (1920, 1080));
        let place = |x, y| {
            let (contact, inside) = area.locate(at(0, x, y));
            (contact.x, contact.y, inside)
        };
        assert_eq!(place(32768, 32768), (32768, 32768, true));
        assert_eq!(place(3277, 0), (0, 0, true));
        assert_eq!(place(3000, 100).2, false);
        assert_eq!(place(65535, 65535), (65535, 65535, false));
        assert_eq!(Area::fitted((1920, 1080), (1280, 720)), Area::WHOLE);
        assert_eq!(Area::fitted((800, 1280), (1920, 1080)).start.1, 0.0);
    }

    #[test]
    fn a_turned_display_gets_turned_touches() {
        let turned = |turn| {
            let (contact, inside) = Area::WHOLE.turned(turn).locate(at(0, 6554, 13107));
            assert!(inside);
            let tenths = |value: u16| (f64::from(value) / 6553.5).round() as u32;
            (tenths(contact.x), tenths(contact.y))
        };
        // A tenth from the left, two tenths from the top.
        let expected = [(1, 2), (2, 9), (9, 8), (8, 1), (9, 2), (2, 1), (1, 8), (8, 9)];
        assert_eq!((0..8).map(turned).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn another_finger_in_the_same_message_is_a_new_press() {
        let mut screen = TouchScreen::new(Recorder::default());
        after(&mut screen, &[at(0, 1, 1)]);
        let events = after(&mut screen, &[at(7, 9, 9)]);
        let release = events.iter().position(|e| *e == (code::EV_KEY, code::BTN_TOUCH, 0)).unwrap();
        let sync = events.iter().position(|e| *e == SYN).unwrap();
        let press = events.iter().position(|e| *e == (code::EV_KEY, code::BTN_TOUCH, 1)).unwrap();
        assert!(release < sync && sync < press);
        assert_eq!(events.last(), Some(&SYN));
    }
}
