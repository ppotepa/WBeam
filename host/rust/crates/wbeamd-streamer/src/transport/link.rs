//! What the pipeline and the sender tell each other while the stream runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::aux_queue::AuxQueue;
use super::latency::{lock, CaptureTimes};

#[derive(Default)]
pub(crate) struct Link {
    pub(crate) captures: CaptureTimes,
    pub(crate) aux: AuxQueue,
    /// Width and height of the newest encoded picture, which HELLO names.
    size: Mutex<(u32, u32)>,
    /// A client is being served.
    connected: AtomicBool,
}

impl Link {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            size: Mutex::new((width, height)),
            ..Self::default()
        }
    }

    pub(crate) fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub(super) fn set_connected(&self, connected: bool) {
        self.connected.store(connected, Ordering::Relaxed);
    }

    pub(super) fn size(&self) -> (u32, u32) {
        *lock(&self.size)
    }

    /// True when the pictures have another size from now on.
    pub(super) fn resize(&self, size: (u32, u32)) -> bool {
        std::mem::replace(&mut *lock(&self.size), size) != size
    }
}
