//! Touch, pen, keys and mouse from the device.
//!
//! They arrive on the video connection, whose other direction is unused. For a
//! display of GNOME's own they go back to GNOME's session. Otherwise they drive
//! virtual devices: a touch screen and a pen that the desktop maps to the WayBeam
//! display, a keyboard, and a mouse, also for what a touch screen can't do, see
//! `gestures`.
//! Whoever may send input controls the computer, so every message has to be
//! signed with the key that the panel gave to the app. See `session`, `wire`.

mod controls;
mod gestures;
mod plasma;
mod screen;
pub(crate) mod session;
mod sink;
mod uinput;
pub(crate) mod wire;
pub(crate) mod wlroots;

use std::io::{ErrorKind, Read};
use std::net::{Shutdown, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::capture::{Call, Remote};
use crate::gnome::{Monitor, Placement, SharedPlacement};
use controls::{Controls, View};
use sink::{Extent, Sink};
use uinput::Uinput;
use wire::{Decoder, Event};

const READ_TIMEOUT: Duration = Duration::from_millis(200);
/// While it depends on the time what a touch is.
const SHORT_READ_TIMEOUT: Duration = Duration::from_millis(15);
/// The app repeats its state four times a second while a finger, the pen or a
/// mouse button is down. After this silence the connection is gone and none of
/// them may stay pressed.
const HOLD_LIMIT: Duration = Duration::from_secs(1);
const PERMISSION_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Permission {
    Granted,
    /// Another user is at the computer now; the touches are not for them.
    Paused,
    /// The user pressed Stop or started again, with or without touch.
    Ended,
}

/// Which screen a pen tablet of our own belongs to, in the desktop's words.
pub(crate) enum PenScreen {
    /// GNOME's, known once it shows the display.
    Gnome(Receiver<Monitor>),
    /// KWin's name for it.
    Kde(String),
}

/// How the picture relates to the display that it shows.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Picture {
    /// Every pixel as the display gets it.
    Whole,
    /// Upright, and with borders if it was scaled to a size of another shape.
    Mirrored { scaled_to: Option<(u32, u32)> },
}

/// The size that the app can fill now, and when it said so.
pub(crate) type Viewed = Arc<Mutex<Option<((u32, u32), Instant)>>>;

pub(crate) struct TouchInput {
    port: u16,
    controls: Arc<Mutex<Controls<Sink>>>,
    placement: SharedPlacement,
    picture: Picture,
    /// For GNOME's own session, which counts positions from the display's corner.
    gnome: bool,
    viewed: Viewed,
}

/// A mirrored screen keeps its own size, a new display has the picture's.
fn extent(placement: Placement, mirror: bool) -> (f64, f64) {
    match mirror {
        true => (f64::from(placement.pixels.0), f64::from(placement.pixels.1)),
        false => placement.size,
    }
}

/// GNOME only announces a touch screen at its first touch, which programs then
/// miss. This one is in the bottom corner, and moves, so that it clicks nothing.
pub(crate) fn warm_up(remote: &Remote, placement: Placement, mirror: bool) {
    let (width, height) = extent(placement, mirror);
    let slot = wire::MAX_CONTACTS as u32;
    let (x, y) = (width - 1.0, height - 1.0);
    remote.send(Call::TouchDown { slot, x, y });
    remote.send(Call::TouchMotion { slot, x, y: y - 40.0 });
    remote.send(Call::TouchUp { slot });
}

impl TouchInput {
    /// `size` is that of the picture.
    pub(crate) fn start(
        port: u16, size: (u32, u32), picture: Picture, display_id: u32, monitor: &Monitor,
        placement: SharedPlacement,
    ) -> Result<Self> {
        // GNOME and the kernel know the device by this number, so every device
        // needs its own.
        let product = (display_id as u16).max(1);
        // Before the device exists: unmapped touches would hit other displays.
        map_to_display(Kind::TouchScreen, product, monitor)?;
        let touch = Uinput::touch_screen(product, size)
            .context("cannot create a touch screen through /dev/uinput")?;
        // Plain touches work without the others.
        let optional = |device: std::io::Result<Uinput>, what| {
            device
                .inspect_err(|err| eprintln!("[wbeam-input] cannot create {what}: {err}"))
                .ok()
                .map(Sink::Uinput)
        };
        let mouse = optional(Uinput::pointer(product), "a mouse");
        let mut controls = Controls::new(Sink::Uinput(touch), mouse, size);
        controls.keyboard = optional(Uinput::keyboard(product), "a keyboard");
        // Keys can't type every character; GNOME can.
        let typist = sink::Gnome::new(Remote::keys_only(), Box::new(|| None));
        controls.typist = Some(Sink::Gnome(typist));
        // Unmapped, the pen would be spread over every screen.
        match map_to_display(Kind::Tablet, product, monitor) {
            Ok(()) => controls.tablet = optional(Uinput::tablet(product, size), "a pen"),
            Err(err) => eprintln!("[wbeam-input] no pen: {err:#}"),
        }
        Ok(Self {
            port,
            controls: Arc::new(Mutex::new(controls)),
            placement,
            picture,
            gnome: false,
            viewed: Viewed::default(),
        })
    }

    /// Input through the desktop's own session. `size` is that of the picture.
    pub(crate) fn through_session(
        port: u16, size: (u32, u32), picture: Picture, remote: &Remote, placement: SharedPlacement,
        viewed: Viewed, display_id: u32, pen: Option<PenScreen>,
    ) -> Self {
        // A screen that GNOME mirrors counts in its own pixels.
        let mirror = matches!(picture, Picture::Mirrored { .. });
        let sink = || {
            let placement = Arc::clone(&placement);
            let size: Extent = Box::new(move || lock(&placement).map(|now| extent(now, mirror)));
            Sink::Gnome(sink::Gnome::new(remote.clone(), size))
        };
        let mut controls = Controls::new(sink(), Some(sink()), size);
        controls.keyboard = Some(sink());
        controls.typist = Some(sink());
        let controls = Arc::new(Mutex::new(controls));
        if let Some(screen) = pen.filter(|_| uinput::may_create()) {
            add_tablet(Arc::clone(&controls), display_id, size, screen);
        }
        Self {
            port,
            controls,
            placement,
            picture,
            gnome: true,
            viewed,
        }
    }

    /// Reads touches from this client until the returned value is dropped,
    /// which also closes the connection. The decoder has seen the client prove
    /// the key.
    pub(crate) fn serve(&self, conn: &TcpStream, decoder: Decoder) -> Option<InputReader> {
        let key = decoder.key().to_string();
        let stream = conn.try_clone().ok()?;
        let source = conn.try_clone().ok()?;
        source.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
        let controls = Arc::clone(&self.controls);
        let permitted = Arc::clone(&self.controls);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let (port, gnome) = (self.port, self.gnome);
        let (placement, picture) = (Arc::clone(&self.placement), self.picture);
        let viewed = Arc::clone(&self.viewed);
        let worker = thread::spawn(move || {
            let permission = || match session::read(port) {
                Some(session) if session.key.as_ref() == Some(&key) => {
                    // logind takes the access to uinput away while another user
                    // is active; GNOME's session does that by itself.
                    let devices = !gnome || lock(&permitted).tablet.is_some();
                    if session.touch && (!devices || uinput::may_create()) {
                        Permission::Granted
                    } else {
                        Permission::Paused
                    }
                }
                _ => Permission::Ended,
            };
            let view = || {
                lock(&placement).map(|now| match gnome {
                    true => View::within_session(picture, now),
                    false => View::new(picture, now),
                })
            };
            let resized = |size| *lock(&viewed) = Some((size, Instant::now()));
            if permission() == Permission::Granted {
                println!("[wbeam-input] input is on");
            }
            let mut source = Patient { stream: source, waits: READ_TIMEOUT };
            read_touches(&mut source, decoder, &controls, &stopped, &view, &permission, &resized);
            report(lock(&controls).cancel_all());
        });
        Some(InputReader { stream, stop, worker: Some(worker) })
    }
}

/// A desktop's session has no pressure, so the pen gets a tablet of its own where
/// we may make one. Without it the pen is the mouse.
fn add_tablet(
    controls: Arc<Mutex<Controls<Sink>>>, display_id: u32, size: (u32, u32),
    screen: PenScreen,
) {
    let product = (display_id as u16).max(1);
    thread::spawn(move || {
        let tablet = match screen {
            PenScreen::Gnome(shown) => {
                let Ok(monitor) = shown.recv() else {
                    return;
                };
                map_to_display(Kind::Tablet, product, &monitor)
                    .and_then(|()| Ok(Uinput::tablet(product, size)?))
            }
            PenScreen::Kde(output) => plasma::tablet(product, size, &output),
        };
        match tablet {
            Ok(tablet) => report(lock(&controls).plug_in(Sink::Uinput(tablet))),
            Err(err) => eprintln!("[wbeam-input] no pressure for the pen: {err:#}"),
        }
    });
}

trait Source: Read {
    /// How long the next `read` may wait for data.
    fn wait_at_most(&mut self, limit: Duration);
}

struct Patient {
    stream: TcpStream,
    waits: Duration,
}

impl Read for Patient {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Source for Patient {
    fn wait_at_most(&mut self, limit: Duration) {
        if self.waits != limit && self.stream.set_read_timeout(Some(limit)).is_ok() {
            self.waits = limit;
        }
    }
}

pub(crate) struct InputReader {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for InputReader {
    fn drop(&mut self) {
        // Whatever is still unread must not be acted on.
        self.stop.store(true, Ordering::Release);
        // The clones keep the connection open otherwise.
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn report(result: std::io::Result<()>) {
    if let Err(err) = result {
        eprintln!("[wbeam-input] cannot pass on input: {err}");
    }
}

fn read_touches<S: screen::EventSink>(
    source: &mut impl Source,
    mut decoder: Decoder,
    controls: &Mutex<Controls<S>>,
    stop: &AtomicBool,
    view: &dyn Fn() -> Option<View>,
    permission: &dyn Fn() -> Permission,
    resized: &dyn Fn((u32, u32)),
) {
    let mut chunk = [0u8; 1024];
    let mut last_touch = Instant::now();
    // Of the pen or the mouse, whose state the app repeats while one is down.
    let mut last_pointer = Instant::now();
    let mut last_check = Instant::now();
    let mut allowed = permission();
    while !stop.load(Ordering::Acquire) {
        let waiting = lock(controls).is_waiting();
        source.wait_at_most(if waiting { SHORT_READ_TIMEOUT } else { READ_TIMEOUT });
        match source.read(&mut chunk) {
            Ok(0) => return,
            Ok(count) => {
                for event in decoder.push(&chunk[..count]) {
                    match event {
                        Event::Accepted => println!("[wbeam-input] the device is connected"),
                        // Keep reading, or the sender would not notice the end
                        // of a connection with unread data.
                        Event::Refused => println!("[wbeam-input] touch refused: wrong key"),
                        Event::View(width, height) => resized((width.into(), height.into())),
                        Event::Cancel => report(lock(controls).cancel()),
                        Event::Touch(_, contacts) if allowed != Permission::Granted => {
                            report(lock(controls).refuse(&contacts));
                        }
                        Event::Pen(_) | Event::Mouse(_) | Event::Key(..) | Event::Text(_)
                            if allowed != Permission::Granted => {}
                        Event::Key(key, down) => report(lock(controls).key(key, down)),
                        Event::Text(text) => lock(controls).text(&text),
                        Event::Pen(state) => {
                            last_pointer = Instant::now();
                            let mut controls = lock(controls);
                            report(match view() {
                                Some(view) => controls.pen(view, state),
                                None => controls.release_held(),
                            });
                        }
                        Event::Mouse(state) => {
                            last_pointer = Instant::now();
                            let mut controls = lock(controls);
                            report(match view() {
                                Some(view) => controls.mouse(view, state),
                                None => controls.release_held(),
                            });
                        }
                        Event::Touch(time, contacts) => {
                            last_touch = Instant::now();
                            let mut controls = lock(controls);
                            report(match view() {
                                // The desktop has switched the display off, and
                                // would spread its touches over the others.
                                None => controls.refuse(&contacts),
                                Some(view) => controls.update(view, time, &contacts),
                            });
                        }
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        // Once ended it stays so: the next start has a new key.
        if allowed != Permission::Ended && last_check.elapsed() >= PERMISSION_INTERVAL {
            last_check = Instant::now();
            allowed = permission();
        }
        if allowed != Permission::Granted {
            report(lock(controls).release_held());
        }
        if allowed != Permission::Granted || last_touch.elapsed() >= HOLD_LIMIT {
            report(lock(controls).release());
        }
        if last_pointer.elapsed() >= HOLD_LIMIT {
            report(lock(controls).release_pointers());
        }
        if lock(controls).is_waiting() {
            report(lock(controls).tick(view()));
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    TouchScreen,
    Tablet,
}

fn map_to_display(kind: Kind, product: u16, monitor: &Monitor) -> Result<()> {
    let vendor = uinput::VENDOR;
    let (schema, path) = match kind {
        Kind::TouchScreen => ("touchscreen", "touchscreens"),
        Kind::Tablet => ("tablet", "tablets"),
    };
    let schema = format!(
        "org.gnome.desktop.peripherals.{schema}:/org/gnome/desktop/peripherals/{path}/{vendor:04x}:{product:04x}/"
    );
    let value = string_list(&monitor.name);
    let output = Command::new("gsettings")
        .args(["set", &schema, "output", &value])
        .output()
        .context("cannot run gsettings")?;
    if !output.status.success() {
        bail!("gsettings: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// The names come from the monitors, so they can contain anything.
fn string_list(values: &[String]) -> String {
    let quoted: Vec<String> = values
        .iter()
        .map(|value| format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use controls::tests::RIGHT;
    use wire::tests::{message, touch, touch_at, Signer, CANCEL};
    use std::io;

    /// Gives one chunk per read; an empty chunk stands for a read timeout.
    struct Chunks(Vec<Vec<u8>>);

    impl Read for Chunks {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let chunk = self.0.remove(0);
            if chunk.is_empty() {
                thread::sleep(HOLD_LIMIT / 2);
                return Err(ErrorKind::WouldBlock.into());
            }
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    impl Source for Chunks {
        fn wait_at_most(&mut self, _: Duration) {}
    }

    const KEY: &str = "00112233445566778899aabbccddeeff";

    fn view() -> Option<View> {
        Some(View::new(Picture::Whole, RIGHT))
    }

    /// The fingers and the mouse buttons that are down at the end.
    fn run_with(chunks: Vec<Vec<u8>>, permission: &dyn Fn() -> Permission) -> usize {
        let controls = Mutex::new(Controls::recorded());
        let stop = AtomicBool::new(false);
        let decoder = Decoder::new(KEY, 7);
        read_touches(&mut Chunks(chunks), decoder, &controls, &stop, &view, permission, &|_| {});
        let (fingers, button) = lock(&controls).pressed();
        fingers + usize::from(button)
    }

    fn run(chunks: Vec<Vec<u8>>) -> usize {
        run_with(chunks, &|| Permission::Granted)
    }

    fn finger_down() -> Vec<u8> {
        Signer::new(KEY, 7).seal(&touch(&[(0, 10, 10)]))
    }

    #[test]
    fn monitor_names_are_quoted() {
        let names = ["DEL".to_string(), "Bob's \\ 24".to_string()];
        assert_eq!(string_list(&names), r"['DEL', 'Bob\'s \\ 24']");
    }

    #[test]
    fn a_silent_connection_releases_the_finger() {
        assert_eq!(run(vec![finger_down(), vec![]]), 1);
        assert_eq!(run(vec![finger_down(), vec![], vec![]]), 0);
    }

    #[test]
    fn nothing_is_pressed_without_the_key() {
        let wrong = KEY.replace("ff", "fe");
        assert_eq!(run(vec![Signer::new(&wrong, 7).seal(&touch(&[(0, 10, 10)]))]), 0);
        assert_eq!(run(vec![touch(&[(0, 10, 10)])]), 0);
    }

    #[test]
    fn a_held_button_is_released_like_a_finger() {
        let mut signer = Signer::new(KEY, 7);
        let finger = [(0, 10, 10)];
        let chunks: Vec<_> = [(0, &finger[..]), (50, &[]), (150, &finger), (900, &finger)]
            .map(|(time, contacts)| signer.seal(&touch_at(time, contacts)))
            .into();
        assert_eq!(run(chunks.clone()), 1);
        assert_eq!(run([chunks.clone(), vec![vec![], vec![]]].concat()), 0);
        assert_eq!(run([chunks, vec![signer.seal(&CANCEL)]].concat()), 0);
    }

    /// What the keyboard and the mouse got after these chunks.
    fn held_after(chunks: Vec<Vec<u8>>) -> (Vec<i32>, Vec<i32>) {
        let mut controls = Controls::recorded();
        controls.keyboard = Some(Default::default());
        let controls = Mutex::new(controls);
        let stop = AtomicBool::new(false);
        let decoder = Decoder::new(KEY, 7);
        let granted = || Permission::Granted;
        read_touches(&mut Chunks(chunks), decoder, &controls, &stop, &view, &granted, &|_| {});
        let mut controls = lock(&controls);
        let presses = |events: Vec<(u16, u16, i32)>| {
            events.into_iter().filter(|e| e.0 == 1).map(|e| e.2).collect::<Vec<_>>()
        };
        let keys = controls.keyboard.as_mut().unwrap().take();
        (presses(keys), presses(controls.taken().1))
    }

    /// Shift on the device's keyboard and its left mouse button go down.
    fn shift_and_button(signer: &mut Signer) -> Vec<Vec<u8>> {
        vec![
            signer.seal(&message(4, &[0, 42, 1])),
            signer.seal(&message(6, &[0, 0, 0, 0, 1, 0, 0, 0, 0])),
        ]
    }

    #[test]
    fn a_cancel_of_the_fingers_leaves_keys_and_buttons() {
        let mut signer = Signer::new(KEY, 7);
        let mut chunks = shift_and_button(&mut signer);
        chunks.push(signer.seal(&CANCEL));
        assert_eq!(held_after(chunks), (vec![1], vec![1]));
    }

    #[test]
    fn a_silent_connection_releases_the_mouse_button_but_no_key() {
        let mut chunks = shift_and_button(&mut Signer::new(KEY, 7));
        chunks.extend([vec![], vec![], vec![]]);
        assert_eq!(held_after(chunks), (vec![1], vec![1, 0]));
    }

    #[test]
    fn a_display_that_is_switched_off_gets_no_touches() {
        let controls = Mutex::new(Controls::recorded());
        let mut signer = Signer::new(KEY, 7);
        let mut down = |time| signer.seal(&touch_at(time, &[(0, 10, 10)]));
        let chunks = vec![down(0), down(100), down(200), down(300), down(400)];
        let calls = std::cell::Cell::new(0);
        // Asked again while the first touch waits. There, gone, and there again.
        let view = || {
            calls.set(calls.get() + 1);
            view().filter(|_| calls.get() != 4)
        };
        let stop = AtomicBool::new(false);
        let decoder = Decoder::new(KEY, 7);
        let granted = || Permission::Granted;
        read_touches(&mut Chunks(chunks), decoder, &controls, &stop, &view, &granted, &|_| {});
        let taken = lock(&controls).taken().0;
        let keys: Vec<_> = taken.iter().filter(|e| e.0 == 1).map(|e| e.2).collect();
        assert_eq!((calls.get(), keys, lock(&controls).pressed()), (6, vec![1, 0], (0, false)));
    }

    #[test]
    fn a_lost_permission_releases_the_finger_and_ends_or_resumes() {
        for (later, pressed_after) in [(Permission::Paused, 1), (Permission::Ended, 0)] {
            let mut signer = Signer::new(KEY, 7);
            let mut down = || signer.seal(&touch(&[(0, 10, 10)]));
            let calls = std::cell::Cell::new(0);
            // Granted at first, lost at the first check, granted again later.
            let permission = || {
                calls.set(calls.get() + 1);
                if calls.get() == 2 { later } else { Permission::Granted }
            };
            assert_eq!(run_with(vec![down(), vec![], down(), vec![]], &permission), 0, "{later:?}");
            calls.set(0);
            let mut signer = Signer::new(KEY, 7);
            let mut message = |contacts: &[_]| signer.seal(&touch(contacts));
            let finger = [(0, 10, 10)];
            let mut chunks = vec![message(&finger), vec![], vec![], vec![], vec![]];
            // Lifted, and down again.
            chunks.extend([message(&[]), message(&finger)]);
            assert_eq!(run_with(chunks, &permission), pressed_after, "{later:?}");
        }
    }

    #[test]
    fn the_size_of_the_app_is_known_without_the_right_to_control() {
        let controls = Mutex::new(Controls::recorded());
        let mut signer = Signer::new(KEY, 7);
        let chunks = vec![
            signer.seal(&message(8, &[4, 176, 7, 208])),
            signer.seal(&message(6, &[0, 0, 0, 0, 1, 0, 0, 0, 0])),
            signer.seal(&touch(&[(0, 10, 10)])),
        ];
        let size = std::cell::Cell::new((0, 0));
        let stop = AtomicBool::new(false);
        let paused = || Permission::Paused;
        let decoder = Decoder::new(KEY, 7);
        let resized = |new| size.set(new);
        read_touches(&mut Chunks(chunks), decoder, &controls, &stop, &view, &paused, &resized);
        assert_eq!(size.get(), (1200, 2000));
        let (touch, mouse) = lock(&controls).taken();
        assert!(touch.is_empty() && mouse.is_empty());
    }

    #[test]
    fn a_dropped_reader_closes_the_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (conn, _) = listener.accept().unwrap();
        let worker_side = conn.try_clone().unwrap();
        let worker = thread::spawn(move || {
            let _ = (&worker_side).read(&mut [0u8; 8]);
        });
        let stop = Arc::new(AtomicBool::new(false));
        drop(InputReader { stream: conn.try_clone().unwrap(), stop, worker: Some(worker) });
        drop(conn);
        assert_eq!(client.read(&mut [0u8; 8]).unwrap(), 0);
    }
}
