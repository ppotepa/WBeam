//! KDE's own screen casting and input, through KWin's Wayland protocols: a new
//! display or a screen that exists, and input through `fake_input`. No driver,
//! no permission and no question. KWin removes the display when our connection
//! closes, however the streamer ends.
//!
//! KWin offers them only to a program that an installed desktop file names, see
//! `config/waybeam-streamer.desktop`.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::sync::mpsc::UnboundedReceiver;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use self::protocol::kde_output_order_v1::{self, KdeOutputOrderV1};
use self::protocol::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use self::protocol::zkde_screencast_stream_unstable_v1::{self, ZkdeScreencastStreamUnstableV1};
use self::protocol::zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1;
use super::mutter::{Call, Remote};
use crate::gnome::{state_file, Placement, SharedPlacement};

#[allow(dead_code, unused_imports, non_upper_case_globals, non_camel_case_types, clippy::all)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/kwin.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/kwin.xml");
}

const SCREENCAST: &str = "zkde_screencast_unstable_v1";
const FAKE_INPUT: &str = "org_kde_kwin_fake_input";
/// The first version of the screencast that can add a display with a name.
const SCREENCAST_VERSION: u32 = 4;
/// The first version of the fake input with keys.
const FAKE_INPUT_VERSION: u32 = 4;
/// From this version the fake input types characters.
const KEYSYM_VERSION: u32 = 6;
/// KWin draws the pointer into the picture.
const CURSOR_EMBEDDED: u32 = 2;
const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// How far one notch of a wheel scrolls.
const WHEEL_STEP: f64 = 15.0;
/// Our displays, as KWin names them.
const OURS: &str = "Virtual-waybeam-";

/// What to show.
pub(crate) enum Show {
    /// A new display of this size, for the device with this number, which the
    /// desktop's settings show under its name.
    NewDisplay { display_id: u32, size: (u32, u32), device_name: Option<String>, scale: Option<f64> },
    /// The screen at this connector, or else the desktop's first one.
    Monitor(Option<String>),
}

/// A running screencast with its input.
pub(crate) struct Screen {
    pub node_id: u32,
    /// KWin's name for the screen that is shown.
    pub name: String,
    /// Takes positions in the screen's own units, from its corner.
    pub remote: Remote,
    /// KWin ended the screencast or went away.
    pub ended: Arc<AtomicBool>,
    pub placement: SharedPlacement,
}

/// Whether KWin offers both interfaces to this program. Binds nothing.
pub(crate) fn available() -> bool {
    globals().is_ok_and(|globals| offers(&globals))
}

fn offers(globals: &[(String, u32)]) -> bool {
    let has = |name: &str, least: u32| {
        globals.iter().any(|(interface, version)| interface == name && *version >= least)
    };
    has(SCREENCAST, SCREENCAST_VERSION) && has(FAKE_INPUT, FAKE_INPUT_VERSION)
}

fn globals() -> Result<Vec<(String, u32)>> {
    struct Probe;
    impl Dispatch<WlRegistry, GlobalListContents> for Probe {
        fn event(
            _: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents,
            _: &Connection, _: &QueueHandle<Self>,
        ) {
        }
    }
    let connection = Connection::connect_to_env()?;
    let (globals, _queue) = registry_queue_init::<Probe>(&connection)?;
    let list = globals.contents().clone_list();
    Ok(list.into_iter().map(|global| (global.interface, global.version)).collect())
}

/// Starts the screencast on threads of their own, which live as long as the
/// program.
pub(crate) fn start(show: Show) -> Result<Screen> {
    let (remote, calls) = Remote::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let placement = SharedPlacement::default();
    let state = State { ended: Arc::clone(&ended), placement: Arc::clone(&placement), ..State::default() };
    let (started, answer) = mpsc::channel();
    thread::Builder::new()
        .name("wbeam-kwin".into())
        .spawn(move || {
            let ended = Arc::clone(&state.ended);
            if let Err(err) = run(show, state, calls, &started) {
                // Heard only before the picture started.
                let _ = started.send(Err(err));
            }
            ended.store(true, Ordering::Release);
        })
        .context("cannot start a thread for KDE's screencast")?;
    let (node_id, name) = answer
        .recv_timeout(ANSWER_WITHIN)
        .context("KDE does not answer. Try again.")?
        .context("KDE did not share the screen")?;
    Ok(Screen { node_id, name, remote, ended, placement })
}

#[derive(Default)]
struct State {
    outputs: Vec<Output>,
    xdg: Option<ZxdgOutputManagerV1>,
    /// The names of the screens, the desktop's first one first.
    order: Vec<String>,
    next_order: Vec<String>,
    node: Option<u32>,
    failed: Option<String>,
    ended: Arc<AtomicBool>,
    /// The name of the screen that we show.
    shown: String,
    placement: SharedPlacement,
    /// Where that screen is on the desktop.
    origin: Arc<Mutex<(f64, f64)>>,
    /// A new display that still needs the device's size of text.
    enlarge: Option<Enlarge>,
}

struct Enlarge {
    display_id: u32,
    wanted: f64,
    /// Of the picture, in pixels.
    width: u32,
}

struct Output {
    proxy: WlOutput,
    global: u32,
    name: String,
    position: (i32, i32),
    size: (i32, i32),
}

impl State {
    fn add_output(&mut self, registry: &WlRegistry, global: u32, version: u32, qh: &QueueHandle<Self>) {
        // Version 4 brings the name.
        let proxy: WlOutput = registry.bind(global, version.min(4), qh, global);
        if let Some(xdg) = &self.xdg {
            xdg.get_xdg_output(&proxy, qh, global);
        }
        let name = String::new();
        self.outputs.push(Output { proxy, global, name, position: (0, 0), size: (0, 0) });
    }

    fn output(&mut self, global: u32) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|output| output.global == global)
    }

    /// Tells the input where the shown screen is now.
    fn place(&mut self) {
        let shown = self.outputs.iter().find(|output| output.name == self.shown);
        let placement = shown.filter(|output| output.size.0 > 0 && output.size.1 > 0).map(|output| {
            *lock(&self.origin) = (f64::from(output.position.0), f64::from(output.position.1));
            let (width, height) = output.size;
            Placement {
                corner: Some((65_400, 65_400)),
                from: (0.0, 0.0),
                to: (1.0, 1.0),
                pixels: (width as u32, height as u32),
                size: (f64::from(width), f64::from(height)),
                turn: 0,
            }
        });
        *lock(&self.placement) = placement;
        if let Some((shown, new)) = placement.and_then(|shown| Some((shown, self.enlarge.take()?))) {
            let name = self.shown.clone();
            let current = f64::from(new.width) / shown.size.0;
            thread::spawn(move || enlarge(new.display_id, &name, new.wanted, current));
        }
    }
}

/// The scale for our display, if another one than it has. KWin remembers it by
/// the display's name, and also what the user sets later; `then` is the device's
/// size of text at which the remembered one was made.
fn new_scale(then: Option<f64>, wanted: f64, current: f64) -> Option<f64> {
    let scale = match then {
        // Never sized by us: any other scale than 1 is the user's choice.
        None if (current - 1.0).abs() < 0.01 => wanted,
        None => current,
        Some(then) => (current * wanted / then).max(1.0),
    };
    ((scale - current).abs() > 0.02).then_some(scale)
}

/// Sets the scale of the new display `name` so that its text is as large as the
/// device's own. The request for the display takes a scale too, but KWin's
/// backends read the size beside it differently.
fn enlarge(display_id: u32, name: &str, wanted: f64, current: f64) {
    let Some(memory) = state_file(&format!("kde-scale-{display_id}")) else {
        return;
    };
    let then = std::fs::read_to_string(&memory).ok().and_then(|text| text.trim().parse().ok());
    if let Some(scale) = new_scale(then, wanted, current) {
        let set = Command::new("kscreen-doctor").arg(format!("output.{name}.scale.{scale}")).output();
        if !set.is_ok_and(|done| done.status.success()) {
            eprintln!(
                "[wbeam-display] cannot enlarge the new display. Set its scale in the display settings."
            );
            return;
        }
    }
    let written = memory
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&memory, wanted.to_string()));
    if let Err(err) = written {
        eprintln!("[wbeam-display] cannot keep the size of text of the display: {err}");
    }
}

fn run(
    show: Show, mut state: State, calls: UnboundedReceiver<Call>, started: &mpsc::Sender<Result<(u32, String)>>,
) -> Result<()> {
    let connection = Connection::connect_to_env().context("cannot reach the desktop")?;
    let (globals, mut queue): (_, EventQueue<State>) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let screencast: ZkdeScreencastUnstableV1 = globals.bind(&qh, SCREENCAST_VERSION..=5, ())?;
    let input: OrgKdeKwinFakeInput = globals.bind(&qh, FAKE_INPUT_VERSION..=KEYSYM_VERSION, ())?;
    state.xdg = globals.bind(&qh, 2..=3, ()).ok();
    let _order: Option<KdeOutputOrderV1> = globals.bind(&qh, 1..=1, ()).ok();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            state.add_output(globals.registry(), global.name, global.version, &qh);
        }
    }
    // The screens' names and places.
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    input.authenticate("WayBeam".into(), "touch, mouse and keys from your device".into());

    // Dropped, the object would still be there; kept for the sake of reading.
    let _stream: ZkdeScreencastStreamUnstableV1 = match show {
        Show::NewDisplay { display_id, size: (width, height), device_name, scale } => {
            let name = format!("waybeam-{display_id}");
            state.shown = format!("Virtual-{name}");
            state.enlarge = scale.map(|wanted| Enlarge { display_id, wanted, width });
            screencast.stream_virtual_output_with_description(
                name, format!("WayBeam {}", device_name.as_deref().unwrap_or("display")),
                width as i32, height as i32, 1.0, CURSOR_EMBEDDED,
                &qh, (),
            )
        }
        Show::Monitor(connector) => {
            let names: Vec<&str> = state.outputs.iter().map(|output| output.name.as_str()).collect();
            let Some(chosen) = mirrored(&names, &state.order, connector.as_deref()) else {
                match connector {
                    Some(name) => bail!("There is no screen {name}. Choose one that KDE's display settings show."),
                    None => bail!("KDE shows no screen that could be mirrored."),
                }
            };
            state.shown = state.outputs[chosen].name.clone();
            screencast.stream_output(&state.outputs[chosen].proxy, CURSOR_EMBEDDED, &qh, ())
        }
    };
    while state.node.is_none() {
        if let Some(error) = state.failed.take() {
            return Err(anyhow!(error));
        }
        queue.blocking_dispatch(&mut state)?;
    }
    state.place();
    let origin = Arc::clone(&state.origin);
    let sender = connection.clone();
    thread::Builder::new()
        .name("wbeam-kwin-input".into())
        .spawn(move || pass_on(&sender, &input, calls, &origin))
        .context("cannot start a thread for the input")?;
    started.send(Ok((state.node.unwrap_or_default(), state.shown.clone()))).ok();
    while !state.ended.load(Ordering::Acquire) {
        queue.blocking_dispatch(&mut state)?;
    }
    Ok(())
}

/// The screen at `connector`, or the first of the desktop's order that is not
/// one of ours.
fn mirrored(names: &[&str], order: &[String], connector: Option<&str>) -> Option<usize> {
    let at = |wanted: &str| names.iter().position(|name| *name == wanted);
    if let Some(connector) = connector {
        return at(connector);
    }
    let real = |name: &str| !name.starts_with(OURS);
    let first = order.iter().filter(|name| real(name)).find_map(|name| at(name));
    first.or_else(|| names.iter().position(|name| real(name)))
}

/// Sends the input to KWin, which counts positions on the whole desktop.
fn pass_on(
    connection: &Connection, input: &OrgKdeKwinFakeInput, mut calls: UnboundedReceiver<Call>,
    origin: &Mutex<(f64, f64)>,
) {
    let types = wayland_client::Proxy::version(input) >= KEYSYM_VERSION;
    let mut told = false;
    while let Some(call) = calls.blocking_recv() {
        let (left, top) = *lock(origin);
        match call {
            Call::TouchDown { slot, x, y } => {
                input.touch_down(slot, left + x, top + y);
                input.touch_frame();
            }
            Call::TouchMotion { slot, x, y } => {
                input.touch_motion(slot, left + x, top + y);
                input.touch_frame();
            }
            Call::TouchUp { slot } => {
                input.touch_up(slot);
                input.touch_frame();
            }
            Call::PointerTo { x, y } => input.pointer_motion_absolute(left + x, top + y),
            Call::Button { code, down } => input.button(code.into(), down.into()),
            // The axes of a Wayland pointer: 0 up and down, 1 sideways.
            Call::Scroll { horizontal, steps } => {
                input.axis(horizontal.into(), f64::from(steps) * WHEEL_STEP);
            }
            Call::Key { code, down } => input.keyboard_key(code.into(), down.into()),
            Call::Keysym { sym, down } if types => input.keyboard_keysym(sym, down.into()),
            Call::Keysym { .. } => {
                if !std::mem::replace(&mut told, true) {
                    eprintln!("[wbeam-input] this version of KDE can't type text for us");
                }
            }
        }
        // Without the desktop there is nothing to control.
        let _ = connection.flush();
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &GlobalListContents,
        _: &Connection, qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.retain(|output| output.global != name);
                state.place();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self, _: &WlOutput, event: wl_output::Event, global: &u32, _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = state.output(*global) {
                output.name = name;
                state.place();
            }
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self, _: &ZxdgOutputV1, event: zxdg_output_v1::Event, global: &u32,
        _: &Connection, _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output(*global) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.position = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => output.size = (width, height),
            _ => return,
        }
        state.place();
    }
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, ()> for State {
    fn event(
        state: &mut Self, _: &ZkdeScreencastStreamUnstableV1,
        event: zkde_screencast_stream_unstable_v1::Event, _: &(), _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zkde_screencast_stream_unstable_v1::Event;
        match event {
            Event::Created { node } => state.node = Some(node),
            Event::Failed { error } => state.failed = Some(error),
            Event::Closed => state.ended.store(true, Ordering::Release),
            Event::Serial { .. } => {}
        }
    }
}

impl Dispatch<KdeOutputOrderV1, ()> for State {
    fn event(
        state: &mut Self, _: &KdeOutputOrderV1, event: kde_output_order_v1::Event, _: &(),
        _: &Connection, _: &QueueHandle<Self>,
    ) {
        match event {
            kde_output_order_v1::Event::Output { output_name } => state.next_order.push(output_name),
            kde_output_order_v1::Event::Done => state.order = std::mem::take(&mut state.next_order),
        }
    }
}

delegate_noop!(State: ZkdeScreencastUnstableV1);
delegate_noop!(State: OrgKdeKwinFakeInput);
delegate_noop!(State: ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_is_only_offered_with_screencast_and_input() {
        let globals = |list: &[(&str, u32)]| {
            list.iter().map(|(name, version)| (name.to_string(), *version)).collect::<Vec<_>>()
        };
        assert!(offers(&globals(&[(SCREENCAST, 6), (FAKE_INPUT, 6)])));
        // What a program without the desktop file, or an old KDE, gets.
        assert!(!offers(&globals(&[("wl_compositor", 6)])));
        assert!(!offers(&globals(&[(SCREENCAST, 6)])));
        assert!(!offers(&globals(&[(SCREENCAST, 3), (FAKE_INPUT, 6)])));
    }

    #[test]
    fn the_scale_of_a_new_display_is_set_once_and_then_the_users() {
        // The first time.
        assert_eq!(new_scale(None, 1.8, 1.0), Some(1.8));
        // What the user set before, or since.
        assert_eq!(new_scale(None, 1.8, 1.5), None);
        assert_eq!(new_scale(Some(1.8), 1.8, 1.25), None);
        assert_eq!(new_scale(Some(1.8), 1.8, 1.0), None, "1 too is a choice");
        // A smaller picture keeps the user's proportion.
        assert_eq!(new_scale(Some(2.0), 1.6, 1.25), Some(1.0));
        assert_eq!(new_scale(Some(1.0), 2.0, 1.0), Some(2.0));
    }

    #[test]
    fn the_first_real_screen_is_mirrored_or_the_chosen_one() {
        let names = ["DP-1", "Virtual-waybeam-1", "HDMI-A-1"];
        let order = ["Virtual-waybeam-1", "HDMI-A-1", "DP-1"].map(String::from);
        assert_eq!(mirrored(&names, &order, None), Some(2));
        assert_eq!(mirrored(&names, &[], None), Some(0));
        assert_eq!(mirrored(&names, &order, Some("DP-1")), Some(0));
        assert_eq!(mirrored(&names, &order, Some("DP-9")), None);
    }
}
