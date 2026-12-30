mod contacts;
mod native;
mod session;

use std::io::{ErrorKind, Read};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::Result;

use crate::capture::WindowsMonitor;

use super::wire::{Decoder, Event};
use contacts::{Contacts, Phase, Pointer, View};
use native::{Injector, Monitor, PhysicalCoordinates};

pub(crate) struct TouchInput {
    authorization: session::Source,
    monitor: Monitor,
    view: View,
    controls: Arc<Mutex<(Contacts, Injector)>>,
}

impl TouchInput {
    pub(crate) fn start(
        port: u16,
        monitor: WindowsMonitor,
        scaled_to: Option<(u32, u32)>,
    ) -> Result<Option<Self>> {
        if std::env::var_os("WBEAM_TOUCH_DISABLED").is_some_and(|disabled| disabled == "1") {
            return Ok(None);
        }
        let Some(authorization) = session::Source::new(port) else {
            return Ok(None);
        };
        let _physical = PhysicalCoordinates::enter()?;
        let Some(monitor) = Monitor::selected(monitor) else {
            return Ok(None);
        };
        let Some(view) = View::new(monitor.bounds(), scaled_to) else {
            return Ok(None);
        };
        Ok(Some(Self {
            authorization,
            monitor,
            view,
            controls: Arc::default(),
        }))
    }

    /// The panel may grant touch after startup. Check at HELLO, then again
    /// after the proof so a revoked or replaced grant cannot authorize input.
    pub(crate) fn allowed(&self, key: &str) -> bool {
        self.authorization
            .authorize()
            .is_some_and(|grant| grant.key() == key)
    }

    pub(crate) fn serve(
        &self,
        connection: &TcpStream,
        decoder: &mut Option<Decoder>,
    ) -> Option<InputReader> {
        if !connection.local_addr().ok()?.ip().is_loopback()
            || !connection.peer_addr().ok()?.ip().is_loopback()
        {
            return None;
        }
        // The panel publishes the key after the streamer starts and before connecting Android.
        let key = decoder.as_ref()?.key();
        let grant = self
            .authorization
            .authorize()
            .filter(|grant| grant.key() == key)?;
        let _physical = PhysicalCoordinates::enter().ok()?;
        if !native::interactive_desktop() || !self.monitor.is_current() {
            return None;
        }

        let stream = connection.try_clone().ok()?;
        let source = connection.try_clone().ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let controls = Arc::clone(&self.controls);
        let (monitor, view) = (self.monitor, self.view);
        // Until this point the caller can still start a feedback-only reader.
        let decoder = decoder.take()?;
        let worker = thread::Builder::new()
            .name("wbeam-touch".into())
            .spawn(move || {
                let physical = PhysicalCoordinates::enter();
                let permission = || {
                    if !grant.is_current() {
                        Permission::Revoked
                    } else if physical.is_err()
                        || !native::interactive_desktop()
                        || !monitor.is_current()
                    {
                        Permission::Paused
                    } else {
                        Permission::Allowed
                    }
                };
                let mut controls = controls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let (contacts, injector) = &mut *controls;
                let mut send = |frame: &[Pointer]| {
                    physical.is_ok()
                        && (!stopped.load(Ordering::Acquire)
                            || frame.iter().all(|pointer| pointer.phase == Phase::Cancel))
                        && injector.send(frame)
                };
                read_touches(
                    &mut crate::transport::windows::Input(&source),
                    decoder,
                    contacts,
                    &stopped,
                    view,
                    permission,
                    Instant::now,
                    &mut send,
                );
                // The sender doesn't peek the socket while a receiver owns its read side.
                let _ = source.shutdown(Shutdown::Both);
            })
            .ok()?;
        Some(InputReader {
            stream,
            stop,
            worker: Some(worker),
        })
    }
}

pub(crate) struct InputReader {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    Allowed,
    Paused,
    Revoked,
}

fn read_touches(
    source: &mut impl Read,
    mut decoder: Decoder,
    contacts: &mut Contacts,
    stop: &AtomicBool,
    view: View,
    mut permission: impl FnMut() -> Permission,
    mut now: impl FnMut() -> Instant,
    send: &mut impl FnMut(&[Pointer]) -> bool,
) {
    let mut buffer = [0; 1024];
    let mut revoked = false;
    contacts.cancel(send);
    'reading: while !stop.load(Ordering::Acquire) {
        let count = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                0
            }
            Err(_) => break,
        };
        // Continue processing authenticated display feedback even if touch was revoked.
        let events = decoder.push(&buffer[..count]);
        // A bad signature invalidates the connection's touch stream. Still drain it for video.
        revoked |= events.contains(&Event::Refused);
        let idle = events.is_empty();
        for event in events.into_iter().map(Some).chain(idle.then_some(None)) {
            if stop.load(Ordering::Acquire) {
                break 'reading;
            }
            match if revoked {
                Permission::Revoked
            } else {
                permission()
            } {
                Permission::Allowed => {}
                Permission::Paused => {
                    match event {
                        Some(Event::Touch(_, snapshot)) => contacts.refuse(&snapshot, send),
                        Some(Event::Cancel) => contacts.cancel(send),
                        _ => contacts.pause(send),
                    }
                    continue;
                }
                Permission::Revoked => {
                    revoked = true;
                    contacts.pause(send);
                    continue;
                }
            }
            let now = now();
            contacts.check_timeout(now, send);
            match event {
                Some(Event::Touch(_, snapshot)) => contacts.update(view, &snapshot, now, send),
                Some(Event::Cancel) => contacts.cancel(send),
                _ => contacts.keepalive(now, send),
            }
        }
    }
    contacts.cancel(send);
}

#[cfg(test)]
mod tests;
