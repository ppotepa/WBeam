//! Touch from the device.
//!
//! It arrives on the video connection, whose other direction is unused, and
//! drives a virtual touch screen that the desktop maps to the WayBeam display,
//! and a mouse for what a touch screen can't do, see `gestures`.
//! Whoever may send touches controls the computer, so every message has to be
//! signed with the key that the panel gave to the app. See `session`, `wire`.

mod controls;
mod gestures;
mod screen;
pub(crate) mod session;
mod uinput;
mod wire;

use std::io::{ErrorKind, Read};
use std::net::{Shutdown, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::gnome::{Monitor, SharedPlacement};
use controls::{Controls, View};
use uinput::Uinput;
use wire::{Decoder, Event};

const READ_TIMEOUT: Duration = Duration::from_millis(200);
/// While it depends on the time what a touch is.
const SHORT_READ_TIMEOUT: Duration = Duration::from_millis(15);
/// The app repeats its state four times a second while a finger is down. After
/// this silence the connection is gone and nothing may stay pressed.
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

/// How the picture relates to the display that it shows.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Picture {
    /// Every pixel as the display gets it.
    Whole,
    /// Upright, and with borders if it was scaled to a size of another shape.
    Mirrored { scaled_to: Option<(u32, u32)> },
}

pub(crate) struct TouchInput {
    port: u16,
    controls: Arc<Mutex<Controls<Uinput>>>,
    placement: SharedPlacement,
    picture: Picture,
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
        map_to_display(product, monitor)?;
        let touch = Uinput::touch_screen(product, size)
            .context("cannot create a touch screen through /dev/uinput")?;
        // Plain touches work without it.
        let mouse = Uinput::pointer(product)
            .inspect_err(|err| eprintln!("[wbeam-input] cannot create a mouse: {err}"))
            .ok();
        Ok(Self {
            port,
            controls: Arc::new(Mutex::new(Controls::new(touch, mouse, size))),
            placement,
            picture,
        })
    }

    /// Reads touches from this client until the returned value is dropped,
    /// which also closes the connection.
    pub(crate) fn serve(&self, conn: &TcpStream, session_id: u64) -> Option<InputReader> {
        // Read again for each client: the panel makes a new key for each start.
        let key = session::read(self.port)?.key?;
        let stream = conn.try_clone().ok()?;
        let source = conn.try_clone().ok()?;
        source.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
        let controls = Arc::clone(&self.controls);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let port = self.port;
        let (placement, picture) = (Arc::clone(&self.placement), self.picture);
        let worker = thread::spawn(move || {
            let permission = || {
                if session::read(port).and_then(|session| session.key).as_ref() != Some(&key) {
                    Permission::Ended
                } else if !uinput::may_create() {
                    // logind takes the access away while another user is active.
                    Permission::Paused
                } else {
                    Permission::Granted
                }
            };
            let view = || lock(&placement).map(|now| View::new(picture, now));
            let decoder = Decoder::new(&key, session_id);
            let mut source = Patient { stream: source, waits: READ_TIMEOUT };
            read_touches(&mut source, decoder, &controls, &stopped, &view, &permission);
            report(lock(&controls).cancel());
        });
        Some(InputReader { stream, stop, worker: Some(worker) })
    }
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
        eprintln!("[wbeam-input] cannot send a touch: {err}");
    }
}

fn read_touches<S: screen::EventSink>(
    source: &mut impl Source,
    mut decoder: Decoder,
    controls: &Mutex<Controls<S>>,
    stop: &AtomicBool,
    view: &dyn Fn() -> Option<View>,
    permission: &dyn Fn() -> Permission,
) {
    let mut chunk = [0u8; 1024];
    let mut last_touch = Instant::now();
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
                        Event::Accepted => println!("[wbeam-input] touch is on"),
                        // Keep reading, or the sender would not notice the end
                        // of a connection with unread data.
                        Event::Refused => println!("[wbeam-input] touch refused: wrong key"),
                        Event::Cancel => report(lock(controls).cancel()),
                        Event::Touch(_, contacts) if allowed != Permission::Granted => {
                            report(lock(controls).refuse(&contacts));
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
        if allowed != Permission::Granted || last_touch.elapsed() >= HOLD_LIMIT {
            report(lock(controls).release());
        }
        if lock(controls).is_waiting() {
            report(lock(controls).tick(view()));
        }
    }
}

fn map_to_display(product: u16, monitor: &Monitor) -> Result<()> {
    let vendor = uinput::VENDOR;
    let schema = format!(
        "org.gnome.desktop.peripherals.touchscreen:/org/gnome/desktop/peripherals/touchscreens/{vendor:04x}:{product:04x}/"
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
    use wire::tests::{touch, touch_at, Signer, CANCEL};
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
        read_touches(&mut Chunks(chunks), Decoder::new(KEY, 7), &controls, &stop, &view, permission);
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
        read_touches(&mut Chunks(chunks), decoder, &controls, &stop, &view, &|| Permission::Granted);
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
