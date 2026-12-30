//! The touch screen and the mouse together: what the fingers do on the desktop.
//! And what the device's pen, keyboard and mouse do.

use std::io;
use std::thread;
use std::time::{Duration, Instant};

use super::gestures::{Action, Gestures};
use super::screen::{Area, EventSink, TouchScreen};
use super::uinput::code;
use super::wire::{self, pen, Contact};
use super::Picture;
use crate::gnome::Placement;

/// One move is enough while the user keeps touching.
const POINTER_STAYS: Duration = Duration::from_secs(3);
/// The desktop looks at touches once per frame. Some programs miss a press that
/// ends in the same one.
const ONE_FRAME: Duration = Duration::from_millis(25);
/// GNOME hides the pointer while the user touches. A button that is pressed
/// before it has brought the pointer back reaches no program.
const POINTER_RETURNS: Duration = Duration::from_millis(60);
/// Farther than a finger may move in a click, on a scale of 65536.
const NO_CLICK: u16 = 2600;
/// A message can be this late, and says that a second finger came or that this
/// one was lifted long ago.
const MAY_BE_LATE: Duration = Duration::from_millis(40);

/// How places on the picture relate to the desktop.
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    /// For the touch screen, which belongs to the display.
    touch: Area,
    /// For the pen's own tablet, a device that belongs to the display too.
    tablet: Area,
    /// As the user sees the display. For the mouse, which belongs to the desktop.
    upright: Area,
    placement: Placement,
    /// The size of a picture of the whole display, which can change.
    picture: Option<(u32, u32)>,
}

impl View {
    /// For input through GNOME's own session, which counts from the display's
    /// corner. A tablet of ours still is a device, and turned like the screen.
    pub(super) fn within_session(picture: Picture, placement: Placement) -> Self {
        let tablet = Self::new(picture, placement).touch;
        Self { tablet, ..Self::new(picture, placement.within()) }
    }

    pub(super) fn new(picture: Picture, placement: Placement) -> Self {
        let turn = placement.turn;
        let (touch, upright) = match picture {
            // Our own display brings its picture as if it were not turned.
            Picture::Whole => {
                let back = match turn {
                    1 => 3,
                    3 => 1,
                    other => other,
                };
                (Area::WHOLE, Area::WHOLE.turned(back))
            }
            Picture::Mirrored { scaled_to } => {
                let area = Area::fitted(placement.pixels, scaled_to.unwrap_or(placement.pixels));
                (area.turned(turn), area)
            }
        };
        let picture = matches!(picture, Picture::Whole).then(|| match placement.pixels {
            (width, height) if turn % 2 == 1 => (height, width),
            pixels => pixels,
        });
        Self { touch, tablet: touch, upright, placement, picture }
    }

    /// On a scale of 0 to 65535 across the whole desktop.
    fn on_desktop(&self, contact: Contact) -> (u16, u16) {
        let (place, _) = self.upright.locate(contact);
        let (from, to) = (self.placement.from, self.placement.to);
        let along = |value: u16, from: f64, to: f64| {
            ((from + f64::from(value) / 65_535.0 * (to - from)) * 65_536.0).clamp(0.0, 65_535.0) as u16
        };
        (along(place.x, from.0, to.0), along(place.y, from.1, to.1))
    }
}

struct Mouse<S> {
    device: S,
    nudge: u16,
}

impl<S: EventSink> Mouse<S> {
    fn move_to(&mut self, (x, y): (u16, u16)) -> io::Result<()> {
        // The kernel drops a position that repeats the last one, although the
        // user may have moved the real mouse since.
        self.nudge ^= 1;
        self.device.emit(&[
            (code::EV_ABS, code::ABS_X, i32::from(x ^ self.nudge)),
            (code::EV_ABS, code::ABS_Y, i32::from(y)),
            (code::EV_SYN, code::SYN_REPORT, 0),
        ])
    }

    fn button(&mut self, button: u16, pressed: bool) -> io::Result<()> {
        self.device.emit(&[
            (code::EV_KEY, button, i32::from(pressed)),
            (code::EV_SYN, code::SYN_REPORT, 0),
        ])
    }

    /// Presses and releases what changed; 1 left, 2 right, 4 middle.
    fn buttons(&mut self, held: &mut u8, wanted: u8) -> io::Result<()> {
        for (bit, button) in [(1, code::BTN_LEFT), (2, code::BTN_RIGHT), (4, code::BTN_MIDDLE)] {
            if (*held ^ wanted) & bit != 0 {
                *held ^= bit;
                self.button(button, wanted & bit != 0)?;
            }
        }
        Ok(())
    }
}

fn lift_tool(tablet: &mut impl EventSink, tool: u16) -> io::Result<()> {
    tablet.emit(&[
        (code::EV_ABS, code::ABS_PRESSURE, 0),
        (code::EV_KEY, code::BTN_TOUCH, 0),
        (code::EV_KEY, code::BTN_STYLUS, 0),
        (code::EV_KEY, code::BTN_STYLUS2, 0),
        (code::EV_KEY, tool, 0),
        (code::EV_SYN, code::SYN_REPORT, 0),
    ])
}

pub(super) struct Controls<S> {
    screen: TouchScreen<S>,
    /// Without it there are only plain touches.
    mouse: Option<Mouse<S>>,
    gestures: Gestures,
    view: Option<View>,
    /// The fingers on the glass, and whether they went down on the display. The
    /// others are on a border and do nothing until they are lifted.
    fingers: Vec<(u8, bool)>,
    /// We released fingers that are still on the glass. They must not begin
    /// anything new.
    ignoring: bool,
    last_touch: Option<Instant>,
    pressed_at: Option<Instant>,
    /// The last message and when it came, for `tick`.
    latest: Option<(Instant, u32, Vec<Contact>)>,
    /// A real pen with pressure. Without it the pen is the mouse.
    pub(super) tablet: Option<S>,
    pub(super) keyboard: Option<S>,
    /// Types the text of an on-screen keyboard, where the desktop can.
    pub(super) typist: Option<S>,
    /// The tool in range of the tablet, and whether its tip is down.
    tool: Option<u16>,
    tip: bool,
    /// Buttons that the pen and the mouse of the device hold, as in `wire::Mouse`.
    pen_buttons: u8,
    buttons: u8,
    keys: Vec<u16>,
    /// What is left of a wheel step, down and right.
    wheel: (i32, i32),
}

impl<S: EventSink> Controls<S> {
    /// `size` is that of the picture.
    pub(super) fn new(touch: S, mouse: Option<S>, size: (u32, u32)) -> Self {
        Self {
            screen: TouchScreen::new(touch),
            mouse: mouse.map(|device| Mouse { device, nudge: 0 }),
            gestures: Gestures::new(size),
            view: None,
            fingers: Vec::new(),
            ignoring: false,
            last_touch: None,
            pressed_at: None,
            latest: None,
            tablet: None,
            keyboard: None,
            typist: None,
            tool: None,
            tip: false,
            pen_buttons: 0,
            buttons: 0,
            keys: Vec::new(),
            wheel: (0, 0),
        }
    }

    /// The pen's own tablet, which is ready a while after the connection. What
    /// the pen holds as the mouse until then must not stay.
    pub(super) fn plug_in(&mut self, tablet: S) -> io::Result<()> {
        self.tablet = Some(tablet);
        match &mut self.mouse {
            Some(mouse) => mouse.buttons(&mut self.pen_buttons, 0),
            None => Ok(()),
        }
    }

    pub(super) fn pen(&mut self, view: View, state: wire::Pen) -> io::Result<()> {
        let in_range = state.flags & pen::IN_RANGE != 0;
        let eraser = state.flags & pen::ERASER != 0;
        let at = Contact { id: 0, x: state.x, y: state.y };
        let area = if self.tablet.is_some() { view.tablet } else { view.touch };
        let (place, inside) = area.locate(at);
        // A tip that comes down on a border does nothing.
        let tip = in_range && state.flags & pen::TIP != 0 && (inside || self.tip);
        let first = in_range && state.flags & pen::FIRST_BUTTON != 0;
        let second = in_range && state.flags & pen::SECOND_BUTTON != 0;
        let was_touching = std::mem::replace(&mut self.tip, tip);

        if let Some(tablet) = &mut self.tablet {
            let tool = in_range.then_some(if eraser { code::BTN_TOOL_RUBBER } else { code::BTN_TOOL_PEN });
            if let Some(old) = self.tool.filter(|old| tool != Some(*old)) {
                lift_tool(tablet, old)?;
            }
            self.tool = tool;
            let Some(tool) = tool else {
                return Ok(());
            };
            // Without pressure the desktop sees no touch of the tip.
            let pressure = if tip { i32::from(state.pressure.max(1)) } else { 0 };
            let tilt = |degrees: i8| i32::from(degrees.clamp(-90, 90));
            return tablet.emit(&[
                (code::EV_ABS, code::ABS_X, i32::from(place.x)),
                (code::EV_ABS, code::ABS_Y, i32::from(place.y)),
                (code::EV_ABS, code::ABS_PRESSURE, pressure),
                (code::EV_ABS, code::ABS_TILT_X, tilt(state.tilt.0)),
                (code::EV_ABS, code::ABS_TILT_Y, tilt(state.tilt.1)),
                (code::EV_KEY, tool, 1),
                (code::EV_KEY, code::BTN_TOUCH, i32::from(tip)),
                (code::EV_KEY, code::BTN_STYLUS, i32::from(first)),
                (code::EV_KEY, code::BTN_STYLUS2, i32::from(second)),
                (code::EV_SYN, code::SYN_REPORT, 0),
            ]);
        }

        let Some(mouse) = &mut self.mouse else {
            return Ok(());
        };
        // There is no eraser here, and a left button would draw instead.
        let buttons = u8::from(tip && !eraser) | u8::from(first) << 1 | u8::from(second) << 2;
        if in_range {
            mouse.move_to(view.on_desktop(at))?;
            // A pen that touches without hovering first, see `POINTER_RETURNS`.
            if tip && !was_touching && self.pen_buttons == 0 {
                thread::sleep(POINTER_RETURNS);
            }
        }
        mouse.buttons(&mut self.pen_buttons, buttons)
    }

    /// The mouse of the device: where it is, what it holds, how far it scrolled.
    pub(super) fn mouse(&mut self, view: View, state: wire::Mouse) -> io::Result<()> {
        let Some(mouse) = &mut self.mouse else {
            return Ok(());
        };
        mouse.move_to(view.on_desktop(Contact { id: 0, x: state.x, y: state.y }))?;
        mouse.buttons(&mut self.buttons, state.buttons)?;
        let (down, right) = (i32::from(state.wheel_y), i32::from(state.wheel_x));
        if (down, right) == (0, 0) {
            return Ok(());
        }
        self.wheel.0 += down;
        self.wheel.1 += right;
        let steps = (self.wheel.0 / 120, self.wheel.1 / 120);
        self.wheel = (self.wheel.0 % 120, self.wheel.1 % 120);
        // The kernel counts up as positive. Programs read either the fine or
        // the whole steps.
        let mut events = vec![
            (code::EV_REL, code::REL_WHEEL_HI_RES, -down),
            (code::EV_REL, code::REL_HWHEEL_HI_RES, right),
        ];
        if steps.0 != 0 {
            events.push((code::EV_REL, code::REL_WHEEL, -steps.0));
        }
        if steps.1 != 0 {
            events.push((code::EV_REL, code::REL_HWHEEL, steps.1));
        }
        events.push((code::EV_SYN, code::SYN_REPORT, 0));
        mouse.device.emit(&events)
    }

    pub(super) fn key(&mut self, key: u16, down: bool) -> io::Result<()> {
        let held = self.keys.contains(&key);
        if !(1..=code::LAST_KEY).contains(&key) || held == down {
            return Ok(());
        }
        let Some(keyboard) = &mut self.keyboard else {
            return Ok(());
        };
        if down {
            self.keys.push(key);
        } else {
            self.keys.retain(|other| *other != key);
        }
        keyboard.emit(&[
            (code::EV_KEY, key, i32::from(down)),
            (code::EV_SYN, code::SYN_REPORT, 0),
        ])
    }

    pub(super) fn text(&mut self, text: &str) {
        if let Some(typist) = &mut self.typist {
            typist.type_text(text);
        }
    }

    /// Releases what the pen, the keyboard and the mouse of the device hold.
    pub(super) fn release_held(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for key in self.keys.clone() {
            result = result.and(self.key(key, false));
        }
        self.wheel = (0, 0);
        result.and(self.release_pointers())
    }

    /// Lifts the pen and releases the buttons of the pen and the mouse.
    pub(super) fn release_pointers(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        if let (Some(tool), Some(tablet)) = (self.tool.take(), &mut self.tablet) {
            result = result.and(lift_tool(tablet, tool));
        }
        if let Some(mouse) = &mut self.mouse {
            result = result.and(mouse.buttons(&mut self.pen_buttons, 0));
            result = result.and(mouse.buttons(&mut self.buttons, 0));
        }
        self.tip = false;
        result
    }

    /// Nothing of this device stays pressed.
    pub(super) fn cancel_all(&mut self) -> io::Result<()> {
        let held = self.release_held();
        self.cancel().and(held)
    }

    /// `contacts` are all the fingers on the glass at this time.
    pub(super) fn update(&mut self, view: View, time: u32, contacts: &[Contact]) -> io::Result<()> {
        self.latest = Some((Instant::now(), time, contacts.to_vec()));
        self.follow(view, time, contacts)
    }

    fn follow(&mut self, view: View, time: u32, contacts: &[Contact]) -> io::Result<()> {
        if self.ignoring {
            self.ignoring = !contacts.is_empty();
            return Ok(());
        }
        let busy = !self.gestures.is_up() || self.screen.pressed() > 0;
        if busy && self.view.is_some_and(|before| before.placement != view.placement) {
            // The display was moved or turned under the fingers.
            return self.refuse(contacts);
        }
        self.view = Some(view);
        self.screen.area = view.touch;
        if let Some(size) = view.picture {
            self.gestures.resize(size);
        }
        let known = std::mem::take(&mut self.fingers);
        let on_display = |contact: &Contact| match known.iter().find(|finger| finger.0 == contact.id) {
            Some(finger) => finger.1,
            None => view.touch.locate(*contact).1,
        };
        self.fingers = contacts.iter().map(|contact| (contact.id, on_display(contact))).collect();
        let contacts: Vec<Contact> = contacts.iter().filter(|contact| on_display(contact)).copied().collect();

        let actions = match self.mouse {
            Some(_) => self.gestures.update(time, &contacts),
            None => vec![Action::Touch(contacts)],
        };
        self.perform(view, actions)
    }

    /// Time alone can decide what a touch is, so `tick` is needed soon.
    pub(super) fn is_waiting(&self) -> bool {
        self.gestures.is_waiting()
    }

    /// The fingers did not change since the last message. Without a `view` the
    /// desktop does not show the display.
    pub(super) fn tick(&mut self, view: Option<View>) -> io::Result<()> {
        let (true, Some((at, time, contacts))) = (self.is_waiting(), self.latest.clone()) else {
            return Ok(());
        };
        match view {
            Some(view) => {
                let passed = at.elapsed().saturating_sub(MAY_BE_LATE);
                self.follow(view, time.wrapping_add(passed.as_millis() as u32), &contacts)
            }
            None => self.release(),
        }
    }

    /// Like `cancel`, while these fingers are on the glass.
    pub(super) fn refuse(&mut self, contacts: &[Contact]) -> io::Result<()> {
        let released = self.cancel();
        self.ignoring = !contacts.is_empty();
        released
    }

    /// Like `cancel`, while the fingers may still be on the glass.
    pub(super) fn release(&mut self) -> io::Result<()> {
        let held = self.ignoring || !self.fingers.is_empty();
        let released = self.cancel();
        self.ignoring = held;
        released
    }

    /// The fingers are gone. Nothing stays pressed, and nothing counts as a click.
    pub(super) fn cancel(&mut self) -> io::Result<()> {
        self.ignoring = false;
        self.fingers.clear();
        let actions = self.gestures.cancel();
        let released = match self.view {
            Some(view) => self.perform(view, actions),
            None => Ok(()),
        };
        self.screen.apply(&[]).and(released)
    }

    fn perform(&mut self, view: View, actions: Vec<Action>) -> io::Result<()> {
        for action in actions {
            match (action, self.mouse.as_mut()) {
                (Action::Touch(contacts), mouse) => {
                    // Desktops open new windows where the pointer is, not the finger.
                    let paused = self.last_touch.is_none_or(|at| at.elapsed() >= POINTER_STAYS);
                    if let (Some(mouse), Some(corner), true, false) =
                        (mouse, view.placement.corner, paused, contacts.is_empty())
                    {
                        mouse.move_to(corner)?;
                    }
                    if contacts.is_empty() {
                        let shown = self.pressed_at.take().map_or(ONE_FRAME, |at| at.elapsed());
                        thread::sleep(ONE_FRAME.saturating_sub(shown));
                    } else {
                        self.pressed_at.get_or_insert_with(Instant::now);
                    }
                    self.screen.apply(&contacts)?;
                }
                (Action::LiftUnclicked(fingers), _) => {
                    let aside = |x| if x < 32_768 { x + NO_CLICK } else { x - NO_CLICK };
                    let moved: Vec<_> = fingers.iter().map(|at| Contact { x: aside(at.x), ..*at }).collect();
                    self.screen.apply(&moved)?;
                    thread::sleep(ONE_FRAME);
                    // Back again, so that nothing was scrolled or moved.
                    self.screen.apply(&fingers)?;
                    thread::sleep(ONE_FRAME);
                    self.pressed_at = None;
                    self.screen.apply(&[])?;
                }
                (Action::Press(place), Some(mouse)) => {
                    mouse.move_to(view.on_desktop(place))?;
                    thread::sleep(POINTER_RETURNS);
                    mouse.button(code::BTN_LEFT, true)?;
                    thread::sleep(ONE_FRAME);
                }
                (Action::MoveTo(place), Some(mouse)) => mouse.move_to(view.on_desktop(place))?,
                (Action::Release, Some(mouse)) => {
                    // Programs begin to drag at the first move, and only while
                    // the button is down.
                    thread::sleep(ONE_FRAME);
                    mouse.button(code::BTN_LEFT, false)?;
                }
                (Action::RightClick(place), Some(mouse)) => {
                    mouse.move_to(view.on_desktop(place))?;
                    thread::sleep(POINTER_RETURNS);
                    mouse.button(code::BTN_RIGHT, true)?;
                    thread::sleep(ONE_FRAME);
                    mouse.button(code::BTN_RIGHT, false)?;
                }
                (_, None) => {}
            }
            self.last_touch = Some(Instant::now());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::input::screen::tests::Recorder;
    use crate::input::screen::RawEvent;

    /// The right half of the desktop.
    pub(in crate::input) const RIGHT: Placement = Placement {
        corner: Some((65_000, 65_000)),
        from: (0.5, 0.0),
        to: (1.0, 1.0),
        pixels: (1920, 1080),
        size: (1920.0, 1080.0),
        turn: 0,
    };

    impl Controls<Recorder> {
        pub(in crate::input) fn recorded() -> Self {
            Self::new(Recorder::default(), Some(Recorder::default()), (1920, 1080))
        }

        /// The fingers on the touch screen and whether a button is held.
        pub(in crate::input) fn pressed(&mut self) -> (usize, bool) {
            (self.screen.pressed(), !self.gestures.is_up() && self.screen.pressed() == 0)
        }

        pub(in crate::input) fn taken(&mut self) -> (Vec<RawEvent>, Vec<RawEvent>) {
            (self.screen.sink().take(), self.mouse.as_mut().unwrap().device.take())
        }
    }

    fn at(id: u8, x: u16, y: u16) -> Contact {
        Contact { id, x, y }
    }

    fn view() -> View {
        View::new(Picture::Whole, RIGHT)
    }

    /// Positions in thousandths of the desktop, and buttons.
    fn mouse_events(events: &[RawEvent]) -> Vec<(u16, i32)> {
        events
            .iter()
            .filter(|event| event.0 != code::EV_SYN)
            .map(|event| match event.0 {
                code::EV_KEY => (event.1, event.2),
                _ => (event.1, (f64::from(event.2) / 65.536).round() as i32),
            })
            .collect()
    }

    #[test]
    fn a_drag_after_a_tap_uses_the_mouse_on_the_right_display() {
        let mut controls = Controls::recorded();
        controls.update(view(), 0, &[at(0, 0, 32_768)]).unwrap();
        controls.update(view(), 50, &[]).unwrap();
        controls.taken();
        controls.update(view(), 150, &[at(0, 0, 32_768)]).unwrap();
        controls.update(view(), 160, &[at(0, 32_768, 32_768)]).unwrap();
        controls.update(view(), 170, &[]).unwrap();
        let (touch, mouse) = controls.taken();
        assert!(touch.is_empty());
        let (x, y) = (code::ABS_X, code::ABS_Y);
        assert_eq!(
            mouse_events(&mouse),
            [(x, 500), (y, 500), (code::BTN_LEFT, 1), (x, 750), (y, 500), (code::BTN_LEFT, 0)]
        );
    }

    #[test]
    fn a_right_click_is_no_touch() {
        let mut controls = Controls::recorded();
        controls.update(view(), 0, &[at(0, 20_000, 20_000), at(1, 24_000, 20_000)]).unwrap();
        controls.update(view(), 60, &[]).unwrap();
        let (touch, mouse) = controls.taken();
        assert!(touch.is_empty());
        assert_eq!(mouse_events(&mouse)[2..], [(code::BTN_RIGHT, 1), (code::BTN_RIGHT, 0)]);
    }

    #[test]
    fn the_mouse_finds_the_place_on_a_turned_display() {
        // A tenth from the left, two tenths from the top of the picture.
        let place = |picture, turn| {
            let placement = Placement { from: (0.0, 0.0), turn, ..RIGHT };
            let (x, y) = View::new(picture, placement).on_desktop(at(0, 6554, 13_107));
            let tenths = |value: u16| (f64::from(value) / 6553.6).round() as u32;
            (tenths(x), tenths(y))
        };
        // Our own display: seen by the user, its picture lies on the side.
        let ours: Vec<_> = (0..4).map(|turn| place(Picture::Whole, turn)).collect();
        assert_eq!(ours, [(1, 2), (8, 1), (9, 8), (2, 9)]);
        let mirrored = Picture::Mirrored { scaled_to: None };
        assert!((0..8).all(|turn| place(mirrored, turn) == (1, 2)));
    }

    #[test]
    fn the_pen_of_a_turned_screen_lands_where_it_points() {
        // Mirrored and upright in the picture; the screen itself is turned.
        let placement = Placement { turn: 1, ..RIGHT };
        let mirrored = Picture::Mirrored { scaled_to: None };
        let mut controls = Controls::recorded();
        controls.tablet = Some(Recorder::default());
        let view = View::within_session(mirrored, placement);
        controls.pen(view, pen_at(pen::IN_RANGE, 0, 0)).unwrap();
        let events = controls.tablet.as_mut().unwrap().take();
        let at = |code| events.iter().find(|e| e.1 == code).unwrap().2;
        // The left middle of the picture, as the turned device counts it.
        assert_eq!((at(code::ABS_X), at(code::ABS_Y)), (32_768, 65_535));
    }

    #[test]
    fn fingers_on_a_border_do_nothing() {
        // A 16:10 display in a 16:9 picture has borders of a twentieth each.
        let placement = Placement { pixels: (1920, 1200), ..RIGHT };
        let view = View::new(Picture::Mirrored { scaled_to: Some((1920, 1080)) }, placement);
        let mut controls = Controls::recorded();
        for time in [0, 100] {
            controls.update(view, time, &[at(0, 100, 100)]).unwrap();
            controls.update(view, time + 50, &[]).unwrap();
        }
        controls.update(view, 200, &[at(0, 100, 100)]).unwrap();
        controls.update(view, 900, &[at(0, 20_000, 100)]).unwrap();
        controls.update(view, 980, &[at(0, 20_000, 100)]).unwrap();
        controls.update(view, 990, &[]).unwrap();
        assert!(controls.taken().0.is_empty(), "slid onto it");
        // One that slides out stays at the edge until it is lifted.
        controls.update(view, 2000, &[at(0, 20_000, 100)]).unwrap();
        controls.update(view, 2100, &[at(0, 100, 100)]).unwrap();
        assert!(controls.taken().0.contains(&(code::EV_ABS, code::ABS_MT_POSITION_X, 0)));
        assert_eq!(controls.pressed(), (1, false));
    }

    #[test]
    fn the_pointer_moves_to_the_corner_when_the_user_starts_to_touch() {
        let mut controls = Controls::recorded();
        let tap = |controls: &mut Controls<Recorder>, time| {
            controls.update(view(), time, &[at(0, 9, 9), at(1, 60_000, 9)]).unwrap();
            controls.update(view(), time + 90, &[]).unwrap();
            mouse_events(&controls.taken().1)
        };
        let corner = [(code::ABS_X, 992), (code::ABS_Y, 992)];
        assert_eq!(tap(&mut controls, 0), corner);
        assert_eq!(tap(&mut controls, 1000), []);
        controls.last_touch = Instant::now().checked_sub(POINTER_STAYS);
        assert_eq!(tap(&mut controls, 5000), corner);
    }

    #[test]
    fn a_resting_finger_is_passed_on_without_another_message() {
        let mut controls = Controls::recorded();
        controls.update(view(), 0, &[at(0, 20_000, 9)]).unwrap();
        controls.latest.as_mut().unwrap().0 -= Duration::from_millis(60);
        controls.tick(Some(view())).unwrap();
        assert!(controls.is_waiting() && controls.taken().0.is_empty(), "a second finger may be late");
        controls.latest.as_mut().unwrap().0 -= Duration::from_millis(40);
        controls.tick(Some(view())).unwrap();
        assert!(!controls.is_waiting());
        assert_eq!(controls.pressed(), (1, false));

        // Taken away now, it moves aside and back before it is lifted.
        controls.taken();
        controls.cancel().unwrap();
        let events = controls.taken().0;
        let moves = events.iter().filter(|e| e.1 == code::ABS_MT_POSITION_X).map(|e| e.2);
        assert_eq!(moves.collect::<Vec<_>>(), [22_600, 20_000]);
        assert_eq!(controls.pressed(), (0, false));
    }

    #[test]
    fn a_finger_that_was_released_begins_nothing_new() {
        let moved = View::new(Picture::Whole, Placement { from: (0.0, 0.0), to: (0.5, 1.0), ..RIGHT });
        let finger = [at(0, 20_000, 9)];
        let ways: [&dyn Fn(&mut Controls<Recorder>) -> io::Result<()>; 3] = [
            &|controls| controls.release(),
            &|controls| controls.refuse(&finger),
            // The display is somewhere else now.
            &|controls| controls.update(moved, 160, &finger),
        ];
        for (way, tap) in ways.iter().zip([false, true, true]) {
            let mut controls = Controls::recorded();
            if tap {
                controls.update(view(), 0, &finger).unwrap();
                controls.update(view(), 40, &[]).unwrap();
            }
            controls.update(view(), 100, &finger).unwrap();
            controls.update(view(), 150, &[at(0, 40_000, 9)]).unwrap();
            assert_eq!(controls.pressed(), (usize::from(!tap), tap));
            way(&mut controls).unwrap();
            controls.release().unwrap();
            assert_eq!(controls.pressed(), (0, false));
            controls.taken();
            controls.update(moved, 1400, &finger).unwrap();
            controls.update(moved, 1500, &finger).unwrap();
            controls.update(moved, 1510, &[]).unwrap();
            assert!(controls.taken().0.is_empty());
            // Lifted and down again, it counts.
            controls.update(moved, 1700, &finger).unwrap();
            controls.update(moved, 1800, &finger).unwrap();
            assert_eq!(controls.pressed(), (1, false));
        }
    }

    #[test]
    fn a_waiting_touch_is_dropped_when_the_display_goes_off() {
        let mut controls = Controls::recorded();
        controls.update(view(), 0, &[at(0, 20_000, 9)]).unwrap();
        controls.tick(None).unwrap();
        controls.update(view(), 10, &[]).unwrap();
        assert!(controls.taken().0.is_empty());
    }

    #[test]
    fn a_quick_tap_lasts_a_frame() {
        let mut controls = Controls::recorded();
        let begin = Instant::now();
        controls.update(view(), 0, &[at(0, 9, 9)]).unwrap();
        controls.update(view(), 5, &[]).unwrap();
        assert!(begin.elapsed() >= ONE_FRAME);
        assert_eq!(controls.taken().0.iter().filter(|e| e.1 == code::BTN_TOUCH).count(), 2);
    }

    fn pen_at(flags: u8, x: u16, pressure: u16) -> wire::Pen {
        wire::Pen { flags, x, y: 32_768, pressure, tilt: (10, -10) }
    }

    #[test]
    fn a_pen_draws_with_pressure_and_erases() {
        let mut controls = Controls::recorded();
        controls.tablet = Some(Recorder::default());
        let near = pen::IN_RANGE;
        let down = near | pen::TIP;
        for state in [
            pen_at(near, 100, 0),
            pen_at(down, 200, 30_000),
            pen_at(down | pen::ERASER, 300, 0),
            pen_at(0, 300, 0),
        ] {
            controls.pen(view(), state).unwrap();
        }
        let events = controls.tablet.as_mut().unwrap().take();
        let of = |code| events.iter().filter(move |e| e.1 == code).map(|e| e.2).collect::<Vec<_>>();
        // Hovering, drawing, the eraser end, and gone.
        assert_eq!(of(code::ABS_PRESSURE), [0, 30_000, 0, 1, 0]);
        assert_eq!(of(code::BTN_TOOL_PEN), [1, 1, 0]);
        assert_eq!(of(code::BTN_TOOL_RUBBER), [1, 0]);
        assert_eq!(of(code::ABS_TILT_X), [10, 10, 10]);
        assert!(controls.taken().1.is_empty(), "the mouse is left alone");
    }

    #[test]
    fn a_tablet_that_arrives_under_the_pen_leaves_no_button_held() {
        let mut controls = Controls::recorded();
        controls.pen(view(), pen_at(pen::IN_RANGE | pen::TIP, 0, 5)).unwrap();
        controls.taken();
        controls.plug_in(Recorder::default()).unwrap();
        assert_eq!(mouse_events(&controls.taken().1), [(code::BTN_LEFT, 0)]);
    }

    #[test]
    fn without_a_tablet_the_pen_is_the_mouse() {
        let mut controls = Controls::recorded();
        let near = pen::IN_RANGE;
        controls.pen(view(), pen_at(near, 0, 0)).unwrap();
        controls.pen(view(), pen_at(near | pen::TIP, 0, 5)).unwrap();
        controls.pen(view(), pen_at(near | pen::FIRST_BUTTON, 0, 0)).unwrap();
        controls.pen(view(), pen_at(near | pen::TIP | pen::ERASER, 0, 5)).unwrap();
        controls.release_held().unwrap();
        let buttons: Vec<_> = controls.taken().1.into_iter().filter(|e| e.0 == code::EV_KEY).collect();
        let key = |button, pressed| (code::EV_KEY, button, pressed);
        let (left, right) = (code::BTN_LEFT, code::BTN_RIGHT);
        assert_eq!(buttons, [key(left, 1), key(left, 0), key(right, 1), key(right, 0)]);
    }

    #[test]
    fn a_mouse_scrolls_in_steps_and_releases_its_buttons() {
        let mut controls = Controls::recorded();
        let state = |buttons, wheel_y| wire::Mouse { x: 0, y: 0, buttons, wheel_y, wheel_x: 0 };
        for wheel in [50, 50, 50, -30] {
            controls.mouse(view(), state(5, wheel)).unwrap();
        }
        controls.cancel_all().unwrap();
        let events = controls.taken().1;
        let of = |kind, code| {
            events.iter().filter(move |e| e.0 == kind && e.1 == code).map(|e| e.2).collect::<Vec<_>>()
        };
        // Down is negative for the kernel. 120 make one step.
        assert_eq!(of(code::EV_REL, code::REL_WHEEL), [-1]);
        assert_eq!(of(code::EV_REL, code::REL_WHEEL_HI_RES), [-50, -50, -50, 30]);
        assert_eq!(of(code::EV_KEY, code::BTN_LEFT), [1, 0]);
        assert_eq!(of(code::EV_KEY, code::BTN_MIDDLE), [1, 0]);
    }

    #[test]
    fn held_keys_are_released_and_other_codes_ignored() {
        let mut controls = Controls::recorded();
        controls.keyboard = Some(Recorder::default());
        for (key, down) in [(42, true), (30, true), (30, true), (30, false), (code::BTN_LEFT, true)] {
            controls.key(key, down).unwrap();
        }
        // The fingers go silent: the key stays.
        controls.release().unwrap();
        controls.release_held().unwrap();
        let events = controls.keyboard.as_mut().unwrap().take();
        let keys: Vec<_> = events.iter().filter(|e| e.0 == code::EV_KEY).map(|e| (e.1, e.2)).collect();
        assert_eq!(keys, [(42, 1), (30, 1), (30, 0), (42, 0)]);
    }

    #[test]
    fn a_cancel_releases_the_button() {
        let mut controls = Controls::recorded();
        controls.cancel().unwrap();
        controls.update(view(), 0, &[at(0, 9, 9)]).unwrap();
        controls.update(view(), 50, &[]).unwrap();
        controls.update(view(), 150, &[at(0, 9, 9)]).unwrap();
        controls.update(view(), 700, &[at(0, 9, 9)]).unwrap();
        assert_eq!(controls.pressed(), (0, true));
        controls.taken();
        controls.cancel().unwrap();
        assert_eq!(mouse_events(&controls.taken().1), [(code::BTN_LEFT, 0)]);
        assert_eq!(controls.pressed(), (0, false));
    }

    #[test]
    fn without_a_mouse_all_touches_pass() {
        let mut controls = Controls::new(Recorder::default(), None, (1920, 1080));
        for (time, contacts) in [(0, vec![at(0, 9, 9)]), (50, vec![]), (150, vec![at(0, 9, 9)])] {
            controls.update(view(), time, &contacts).unwrap();
        }
        assert_eq!(controls.screen.pressed(), 1);
        controls.cancel().unwrap();
        assert_eq!(controls.screen.pressed(), 0);
    }
}
