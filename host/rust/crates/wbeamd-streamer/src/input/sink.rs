//! Where the events go: to a uinput device, or to GNOME's own session, which
//! takes the same events as calls.

use std::io;
use std::sync::OnceLock;

use super::screen::{EventSink, RawEvent};
use super::uinput::{code, Uinput};
use super::wire::MAX_CONTACTS;
use crate::capture::{Call, Remote};

pub(super) enum Sink {
    Uinput(Uinput),
    Gnome(Gnome),
}

impl EventSink for Sink {
    fn emit(&mut self, events: &[RawEvent]) -> io::Result<()> {
        match self {
            Sink::Uinput(device) => device.emit(events),
            Sink::Gnome(session) => session.emit(events),
        }
    }

    fn type_text(&mut self, text: &str) {
        if let Sink::Gnome(session) = self {
            session.type_text(text);
        }
    }
}

/// The size of the shared display in the units that GNOME counts positions in,
/// while there is a display.
pub(super) type Extent = Box<dyn Fn() -> Option<(f64, f64)> + Send>;

#[derive(Clone, Copy, Default)]
struct Finger {
    at: (i32, i32),
    down: bool,
    /// As GNOME knows it.
    sent: bool,
    moved: bool,
}

/// Positions on the events are on a scale of 0 to 65535 across the display.
pub(super) struct Gnome {
    remote: Remote,
    extent: Extent,
    fingers: [Finger; MAX_CONTACTS],
    slot: usize,
    pointer: (i32, i32),
    /// What the current report changes.
    touches: bool,
    pointed: bool,
}

impl Gnome {
    pub(super) fn new(remote: Remote, extent: Extent) -> Self {
        let fingers = [Finger::default(); MAX_CONTACTS];
        Self { remote, extent, fingers, slot: 0, pointer: (0, 0), touches: false, pointed: false }
    }

    fn place(&self, (x, y): (i32, i32)) -> Option<(f64, f64)> {
        let (width, height) = (self.extent)()?;
        Some((f64::from(x) / 65_536.0 * width, f64::from(y) / 65_536.0 * height))
    }

    fn report(&mut self) {
        for index in 0..MAX_CONTACTS {
            let finger = self.fingers[index];
            let slot = index as u32;
            let call = match (finger.sent, finger.down) {
                (false, true) => self.place(finger.at).map(|(x, y)| Call::TouchDown { slot, x, y }),
                (true, true) if finger.moved => {
                    self.place(finger.at).map(|(x, y)| Call::TouchMotion { slot, x, y })
                }
                (true, false) => Some(Call::TouchUp { slot }),
                _ => None,
            };
            if let Some(call) = call {
                self.remote.send(call);
                self.fingers[index].sent = finger.down;
            }
            self.fingers[index].moved = false;
        }
        // A touch screen also reports its first finger as a plain position.
        if self.pointed && !self.touches {
            if let Some((x, y)) = self.place(self.pointer) {
                self.remote.send(Call::PointerTo { x, y });
            }
        }
        self.touches = false;
        self.pointed = false;
    }
}

impl EventSink for Gnome {
    fn emit(&mut self, events: &[RawEvent]) -> io::Result<()> {
        for &(kind, code, value) in events {
            match (kind, code) {
                (code::EV_SYN, _) => self.report(),
                (code::EV_ABS, code::ABS_MT_SLOT) => {
                    self.slot = (value.max(0) as usize).min(MAX_CONTACTS - 1);
                    self.touches = true;
                }
                (code::EV_ABS, code::ABS_MT_TRACKING_ID) => self.fingers[self.slot].down = value >= 0,
                (code::EV_ABS, code::ABS_MT_POSITION_X) => {
                    self.fingers[self.slot].at.0 = value;
                    self.fingers[self.slot].moved = true;
                }
                (code::EV_ABS, code::ABS_MT_POSITION_Y) => {
                    self.fingers[self.slot].at.1 = value;
                    self.fingers[self.slot].moved = true;
                }
                (code::EV_ABS, code::ABS_X) => {
                    self.pointer.0 = value;
                    self.pointed = true;
                }
                (code::EV_ABS, code::ABS_Y) => {
                    self.pointer.1 = value;
                    self.pointed = true;
                }
                (code::EV_KEY, code::BTN_LEFT | code::BTN_RIGHT | code::BTN_MIDDLE) => {
                    self.remote.send(Call::Button { code, down: value != 0 });
                }
                (code::EV_KEY, 1..=code::LAST_KEY) => {
                    self.remote.send(Call::Key { code, down: value != 0 });
                }
                // Up is positive for the kernel, down for GNOME.
                (code::EV_REL, code::REL_WHEEL) => {
                    self.remote.send(Call::Scroll { horizontal: false, steps: -value });
                }
                (code::EV_REL, code::REL_HWHEEL) => {
                    self.remote.send(Call::Scroll { horizontal: true, steps: value });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// GNOME types a character only if the computer's keyboard layout has it.
    fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            let Some((sym, shift)) = keysym(character) else {
                continue;
            };
            if shift {
                self.remote.send(Call::Keysym { sym: SHIFT, down: true });
            }
            self.remote.send(Call::Keysym { sym, down: true });
            self.remote.send(Call::Keysym { sym, down: false });
            if shift {
                self.remote.send(Call::Keysym { sym: SHIFT, down: false });
            }
        }
    }
}

const SHIFT: u32 = 0xffe1;

/// The key symbol of a character, and whether to hold Shift for it.
fn keysym(character: char) -> Option<(u32, bool)> {
    match character {
        '\n' => return Some((0xff0d, false)),
        '\t' => return Some((0xff09, false)),
        '\u{8}' => return Some((0xff08, false)),
        _ if character.is_control() => return None,
        _ => {}
    }
    // Mutter picks the key without Shift for letters such as "Ż", which types
    // the small one.
    let small = {
        let mut lower = character.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(lower), None) if !character.is_ascii() && lower != character => Some(lower),
            _ => None,
        }
    };
    let sym = from_unicode(small.unwrap_or(character));
    (sym != 0).then_some((sym, small.is_some()))
}

/// The usual symbol, as layouts name it: "ą" is `aogonek`, not U+0105.
fn from_unicode(character: char) -> u32 {
    type Convert = unsafe extern "C" fn(u32) -> u32;
    static CONVERT: OnceLock<Option<Convert>> = OnceLock::new();
    let convert = CONVERT.get_or_init(|| unsafe {
        // Every GNOME desktop has it; we only borrow this one function.
        let library = libc::dlopen(c"libxkbcommon.so.0".as_ptr(), libc::RTLD_NOW);
        if library.is_null() {
            return None;
        }
        let symbol = libc::dlsym(library, c"xkb_utf32_to_keysym".as_ptr());
        (!symbol.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Convert>(symbol))
    });
    match convert {
        Some(convert) => unsafe { convert(u32::from(character)) },
        None => 0x0100_0000 | u32::from(character),
    }
}

#[cfg(test)]
mod tests {
    use super::super::screen::TouchScreen;
    use super::super::wire::Contact;
    use super::*;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn session() -> (Gnome, UnboundedReceiver<Call>) {
        let (remote, calls) = Remote::recorded();
        (Gnome::new(remote, Box::new(|| Some((1280.0, 800.0)))), calls)
    }

    fn taken(calls: &mut UnboundedReceiver<Call>) -> Vec<Call> {
        std::iter::from_fn(|| calls.try_recv().ok()).collect()
    }

    #[test]
    fn fingers_reach_gnome_at_their_places() {
        let (gnome, mut calls) = session();
        let mut screen = TouchScreen::new(gnome);
        let at = |id, x, y| Contact { id, x, y };
        screen.apply(&[at(3, 32_768, 16_384)]).unwrap();
        screen.apply(&[at(3, 32_768, 32_768), at(8, 0, 0)]).unwrap();
        screen.apply(&[at(8, 0, 0)]).unwrap();
        screen.apply(&[]).unwrap();
        assert_eq!(taken(&mut calls), [
            Call::TouchDown { slot: 0, x: 640.0, y: 200.0 },
            Call::TouchMotion { slot: 0, x: 640.0, y: 400.0 },
            Call::TouchDown { slot: 1, x: 0.0, y: 0.0 },
            Call::TouchUp { slot: 0 },
            Call::TouchUp { slot: 1 },
        ]);
    }

    #[test]
    fn the_mouse_moves_clicks_and_scrolls() {
        let (mut gnome, mut calls) = session();
        gnome
            .emit(&[
                (code::EV_ABS, code::ABS_X, 49_152),
                (code::EV_ABS, code::ABS_Y, 0),
                (code::EV_SYN, code::SYN_REPORT, 0),
                (code::EV_KEY, code::BTN_RIGHT, 1),
                (code::EV_SYN, code::SYN_REPORT, 0),
                (code::EV_REL, code::REL_WHEEL_HI_RES, -240),
                (code::EV_REL, code::REL_WHEEL, -2),
                (code::EV_REL, code::REL_HWHEEL, 1),
                (code::EV_SYN, code::SYN_REPORT, 0),
            ])
            .unwrap();
        assert_eq!(taken(&mut calls), [
            Call::PointerTo { x: 960.0, y: 0.0 },
            Call::Button { code: code::BTN_RIGHT, down: true },
            Call::Scroll { horizontal: false, steps: 2 },
            Call::Scroll { horizontal: true, steps: 1 },
        ]);
    }

    #[test]
    fn text_is_typed_with_the_keys_of_the_layout() {
        let (mut gnome, mut calls) = session();
        gnome.type_text("aŻ\r\n");
        let typed: Vec<_> = taken(&mut calls)
            .into_iter()
            .map(|call| match call {
                Call::Keysym { sym, down } => (sym, down),
                other => panic!("{other:?}"),
            })
            .collect();
        // The small letter with Shift for "Ż", and Return for the line's end.
        assert_eq!(typed, [
            (0x61, true), (0x61, false),
            (SHIFT, true), (0x1bf, true), (0x1bf, false), (SHIFT, false),
            (0xff0d, true), (0xff0d, false),
        ]);
    }
}
