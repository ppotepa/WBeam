//! Input for Sway through a virtual pointer and keyboard. It has
//! no way to add a touch screen, so the fingers act as a pointer: a tap clicks
//! and a slide scrolls. Dragging and the right button come from `gestures`.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::fs::FileExt;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::sync::mpsc::UnboundedReceiver;
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use self::protocol::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use self::protocol::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use super::uinput::code;
use crate::capture::{wait_for_events, Call};

#[allow(dead_code, unused_imports, non_upper_case_globals, non_camel_case_types, clippy::all)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/virtual-keyboard.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/virtual-keyboard.xml");
}

/// A finger that moves less than this share of the height only taps.
const STILL: f64 = 0.015;
/// How far one notch of a wheel scrolls.
const WHEEL_STEP: f64 = 15.0;
const SHIFT_SYM: u32 = 0xffe1;
/// The layout when the seat has no keyboard to copy it from.
const PLAIN_KEYMAP: &str = "xkb_keymap {
xkb_keycodes { include \"evdev+aliases(qwerty)\" };
xkb_types { include \"complete\" };
xkb_compat { include \"complete\" };
xkb_symbols { include \"pc+us+inet(evdev)\" };
};
";

/// What the virtual pointer does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pointer {
    To(f64, f64),
    Button(u16, bool),
    /// A finger slid this far; the content follows it.
    Slide(f64, f64),
    /// The sliding finger is gone.
    SlideEnd,
    Wheel { horizontal: bool, steps: i32 },
}

/// The one finger that counts.
struct Finger {
    slot: u32,
    start: (f64, f64),
    last: (f64, f64),
    slides: bool,
}

struct Touch {
    height: f64,
    /// Of the display: the desktop scrolls in its own units, not in pixels.
    scale: f64,
    finger: Option<Finger>,
}

impl Touch {
    fn new(height: u32, scale: f64) -> Self {
        Self { height: f64::from(height), scale, finger: None }
    }

    fn pointer(&mut self, call: Call) -> Vec<Pointer> {
        match call {
            Call::TouchDown { slot, x, y } if self.finger.is_none() => {
                self.finger = Some(Finger { slot, start: (x, y), last: (x, y), slides: false });
                vec![Pointer::To(x, y)]
            }
            Call::TouchMotion { slot, x, y } => {
                let height = self.height;
                let Some(finger) = self.finger.as_mut().filter(|finger| finger.slot == slot) else {
                    return Vec::new();
                };
                let (from, moved) = (finger.last, (x - finger.start.0).hypot(y - finger.start.1));
                finger.last = (x, y);
                finger.slides |= moved > height * STILL;
                let step = (from.0 - x, from.1 - y);
                // A jump is the gestures taking a touch back, not a slide.
                if !finger.slides || step.0.hypot(step.1) > height / 4.0 {
                    return Vec::new();
                }
                vec![Pointer::Slide(step.0 / self.scale, step.1 / self.scale)]
            }
            Call::TouchUp { slot } if self.finger.as_ref().is_some_and(|finger| finger.slot == slot) => {
                match self.finger.take() {
                    Some(finger) if finger.slides => vec![Pointer::SlideEnd],
                    _ => vec![Pointer::Button(code::BTN_LEFT, true), Pointer::Button(code::BTN_LEFT, false)],
                }
            }
            Call::PointerTo { x, y } => vec![Pointer::To(x, y)],
            Call::Button { code, down } => vec![Pointer::Button(code, down)],
            Call::Scroll { horizontal, steps } => vec![Pointer::Wheel { horizontal, steps }],
            _ => Vec::new(),
        }
    }
}

/// The modifier that a key holds, as the bit that xkb gives it.
fn modifier(key: u16, has_level3: bool) -> u32 {
    match key {
        42 | 54 => 1,
        29 | 97 => 4,
        56 => 8,
        // AltGr where the layout has a third level.
        100 if has_level3 => 128,
        100 => 8,
        125 | 126 => 64,
        _ => 0,
    }
}

/// A keymap with one key that types `symbol`.
fn keymap_for(symbol: u32) -> String {
    format!(
        "xkb_keymap {{
xkb_keycodes \"w\" {{ minimum = 8; maximum = 255; <K1> = 9; }};
xkb_types \"w\" {{ include \"complete\" }};
xkb_compat \"w\" {{ include \"complete\" }};
xkb_symbols \"w\" {{ key <K1> {{ [ {symbol:#x} ] }}; }};
}};
"
    )
}

/// The symbol of the capital letter, for a small one that was asked with Shift.
fn capital(symbol: u32) -> u32 {
    type Convert = unsafe extern "C" fn(u32) -> u32;
    static CONVERT: OnceLock<Option<Convert>> = OnceLock::new();
    let convert = CONVERT.get_or_init(|| unsafe {
        // Every Wayland desktop has it; we only borrow this one function.
        let library = libc::dlopen(c"libxkbcommon.so.0".as_ptr(), libc::RTLD_NOW);
        if library.is_null() {
            return None;
        }
        let function = libc::dlsym(library, c"xkb_keysym_to_utf32".as_ptr());
        (!function.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Convert>(function))
    });
    let character = convert.and_then(|convert| char::from_u32(unsafe { convert(symbol) }));
    match character.and_then(|character| character.to_uppercase().next()) {
        // The symbols of Unicode characters, which every layout can take.
        Some(upper) if upper != '\0' => 0x0100_0000 | u32::from(upper),
        _ => symbol,
    }
}

struct Keyboard {
    device: ZwpVirtualKeyboardV1,
    /// The layout for the keys of a real keyboard.
    layout: String,
    /// The symbol that the keymap of the moment types, if not the layout.
    types: Option<u32>,
    held: u32,
    locked: u32,
    shift_next: bool,
}

impl Keyboard {
    fn upload(&self, keymap: &str) -> Result<()> {
        // Safety: the name is a constant string.
        let fd = unsafe { libc::memfd_create(c"wbeam-keymap".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // Safety: a fresh descriptor that nothing else owns.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(keymap.as_bytes())?;
        file.write_all(&[0])?;
        // 1: the text form of xkb.
        self.device.keymap(1, file.as_fd(), keymap.len() as u32 + 1);
        Ok(())
    }

    fn key(&mut self, time: u32, key: u16, down: bool) -> Result<()> {
        if self.types.take().is_some() {
            self.upload(&self.layout)?;
        }
        self.device.key(time, key.into(), down.into());
        let bit = modifier(key, self.layout.contains("ISO_Level3_Shift"));
        if down {
            self.held |= bit;
            // Caps Lock.
            if key == 58 {
                self.locked ^= 2;
            }
        } else {
            self.held &= !bit;
        }
        // The compositor does not follow the modifiers of a virtual keyboard.
        self.device.modifiers(self.held, 0, self.locked, 0);
        Ok(())
    }

    /// Text from an on-screen keyboard: a symbol at a time, with Shift before it
    /// for a capital that the sender names by its small letter.
    fn symbol(&mut self, time: u32, symbol: u32, down: bool) -> Result<()> {
        if symbol == SHIFT_SYM {
            self.shift_next = down;
            return Ok(());
        }
        if down {
            let symbol = if self.shift_next { capital(symbol) } else { symbol };
            if self.types != Some(symbol) {
                self.upload(&keymap_for(symbol))?;
                self.types = Some(symbol);
            }
            self.device.modifiers(0, 0, 0, 0);
        }
        self.device.key(time, 1, down.into());
        Ok(())
    }
}

#[derive(Default)]
struct State {
    outputs: Vec<(WlOutput, String)>,
    keyboard: Option<WlKeyboard>,
    layout: Option<String>,
}

/// Passes `calls` on to the display `output`, which is `size` pixels large and
/// enlarges by `scale`, on a thread of its own that ends with the channel.
pub(crate) fn start(
    output: &str, size: (u32, u32), scale: f64, calls: UnboundedReceiver<Call>,
) -> Result<()> {
    let connection = Connection::connect_to_env().context("cannot reach the desktop")?;
    let (globals, mut queue): (GlobalList, EventQueue<State>) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 5..=7, ()).context("the desktop has no seat")?;
    let pointers: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 2..=2, ())
        .context("the desktop takes no virtual pointer")?;
    let keyboards: ZwpVirtualKeyboardManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .context("the desktop takes no virtual keyboard")?;
    let mut state = State::default();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let index = state.outputs.len();
            let proxy: WlOutput = globals.registry().bind(global.name, global.version.min(4), &qh, index);
            state.outputs.push((proxy, String::new()));
        }
    }
    // Names, then the seat's keyboard, then its keymap.
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    let shown = state
        .outputs
        .iter()
        .find(|(_, name)| name == output)
        .map(|(proxy, _)| proxy.clone())
        .context("the desktop does not show the new display")?;
    let pointer =
        pointers.create_virtual_pointer_with_output(Some(&seat), Some(&shown), &qh, ());
    let keyboard = Keyboard {
        device: keyboards.create_virtual_keyboard(&seat, &qh, ()),
        layout: state.layout.take().unwrap_or_else(|| PLAIN_KEYMAP.to_string()),
        types: None,
        held: 0,
        locked: 0,
        shift_next: false,
    };
    // Our own keymaps would come back on it.
    if let Some(seen) = state.keyboard.take() {
        seen.release();
    }
    keyboard.upload(&keyboard.layout)?;
    queue.flush()?;
    thread::Builder::new()
        .name("wbeam-wlroots-input".into())
        .spawn(move || {
            if let Err(err) = pass(calls, size, scale, &pointer, keyboard, &mut queue, &mut state) {
                eprintln!("[wbeam-input] input stopped: {err:#}");
            }
        })
        .context("cannot start a thread for input")?;
    Ok(())
}

fn pass(
    mut calls: UnboundedReceiver<Call>, size: (u32, u32), scale: f64, pointer: &ZwlrVirtualPointerV1,
    mut keyboard: Keyboard, queue: &mut EventQueue<State>, state: &mut State,
) -> Result<()> {
    let began = Instant::now();
    let mut touch = Touch::new(size.1, scale);
    while let Some(call) = calls.blocking_recv() {
        let time = began.elapsed().as_millis() as u32;
        match call {
            Call::Key { code, down } => keyboard.key(time, code, down)?,
            Call::Keysym { sym, down } => keyboard.symbol(time, sym, down)?,
            call => {
                for action in touch.pointer(call) {
                    do_pointer(pointer, time, size, action);
                    pointer.frame();
                }
            }
        }
        // Reads what the desktop sent meanwhile, or it gives up on us.
        wait_for_events(queue, state, Duration::ZERO)?;
    }
    Ok(())
}

fn do_pointer(pointer: &ZwlrVirtualPointerV1, time: u32, size: (u32, u32), action: Pointer) {
    let within = |value: f64, most: u32| value.clamp(0.0, f64::from(most)).round() as u32;
    let axis = |horizontal: bool| {
        if horizontal {
            Axis::HorizontalScroll
        } else {
            Axis::VerticalScroll
        }
    };
    match action {
        Pointer::To(x, y) => {
            pointer.motion_absolute(time, within(x, size.0), within(y, size.1), size.0, size.1);
        }
        Pointer::Button(button, down) => {
            let state = if down { ButtonState::Pressed } else { ButtonState::Released };
            pointer.button(time, button.into(), state);
        }
        Pointer::Slide(x, y) => {
            pointer.axis_source(AxisSource::Finger);
            for (horizontal, value) in [(true, x), (false, y)] {
                if value != 0.0 {
                    pointer.axis(time, axis(horizontal), value);
                }
            }
        }
        Pointer::SlideEnd => {
            pointer.axis_source(AxisSource::Finger);
            pointer.axis_stop(time, Axis::HorizontalScroll);
            pointer.axis_stop(time, Axis::VerticalScroll);
        }
        Pointer::Wheel { horizontal, steps } => {
            pointer.axis_source(AxisSource::Wheel);
            pointer.axis_discrete(time, axis(horizontal), f64::from(steps) * WHEEL_STEP, steps);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents,
        _: &Connection, _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, usize> for State {
    fn event(
        state: &mut Self, _: &WlOutput, event: wl_output::Event, index: &usize, _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = state.outputs.get_mut(*index) {
                output.1 = name;
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = event {
            if has.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() && state.layout.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event {
            if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                return;
            }
            let mut bytes = vec![0; size as usize];
            if File::from(fd).read_exact_at(&mut bytes, 0).is_ok() {
                let text = String::from_utf8_lossy(&bytes);
                state.layout = Some(text.trim_end_matches('\0').to_string());
            }
        }
    }
}

delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn run(calls: &[Call]) -> Vec<Pointer> {
        let mut touch = Touch::new(1000, 1.0);
        calls.iter().flat_map(|call| touch.pointer(*call)).collect()
    }

    const LEFT: u16 = code::BTN_LEFT;

    #[test]
    fn a_tap_clicks_where_the_finger_is() {
        let tap = [
            Call::TouchDown { slot: 0, x: 300.0, y: 200.0 },
            // A finger is never quite still.
            Call::TouchMotion { slot: 0, x: 303.0, y: 204.0 },
            Call::TouchUp { slot: 0 },
        ];
        assert_eq!(
            run(&tap),
            [Pointer::To(300.0, 200.0), Pointer::Button(LEFT, true), Pointer::Button(LEFT, false)]
        );
    }

    #[test]
    fn a_slide_scrolls_and_clicks_nothing() {
        let slide = [
            Call::TouchDown { slot: 0, x: 300.0, y: 500.0 },
            Call::TouchMotion { slot: 0, x: 300.0, y: 450.0 },
            // A second finger changes nothing.
            Call::TouchDown { slot: 1, x: 10.0, y: 10.0 },
            Call::TouchUp { slot: 1 },
            Call::TouchMotion { slot: 0, x: 300.0, y: 430.0 },
            Call::TouchUp { slot: 0 },
        ];
        assert_eq!(
            run(&slide),
            [
                Pointer::To(300.0, 500.0),
                Pointer::Slide(0.0, 50.0),
                Pointer::Slide(0.0, 20.0),
                Pointer::SlideEnd
            ]
        );
    }

    #[test]
    fn the_content_follows_the_finger_also_when_the_display_enlarges() {
        let mut touch = Touch::new(1000, 2.0);
        touch.pointer(Call::TouchDown { slot: 0, x: 300.0, y: 500.0 });
        let moved = touch.pointer(Call::TouchMotion { slot: 0, x: 300.0, y: 450.0 });
        assert_eq!(moved, [Pointer::Slide(0.0, 25.0)]);
    }

    #[test]
    fn altgr_reaches_the_third_level_of_a_layout_that_has_one() {
        assert_eq!((modifier(100, true), modifier(100, false), modifier(42, true)), (128, 8, 1));
    }
}
