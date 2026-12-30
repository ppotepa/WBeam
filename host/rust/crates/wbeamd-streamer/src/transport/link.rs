//! What the pipeline and the sender tell each other while the stream runs.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::mpsc::UnboundedSender;

use super::aux_queue::AuxQueue;
use super::latency::{lock, CaptureTimes};

#[derive(Default)]
pub(crate) struct Link {
    /// A shutdown test waits for the producer to find its send queue full.
    #[cfg(test)]
    pub(super) queue_full: Arc<AtomicBool>,
    pub(crate) captures: CaptureTimes,
    pub(crate) aux: AuxQueue,
    /// Frames left out before the encoder since they were last reported.
    pub(crate) left_out: Arc<AtomicU64>,
    /// Width and height of the newest encoded picture, which HELLO names.
    size: Mutex<(u32, u32)>,
    /// A client is being served.
    connected: AtomicBool,
    /// Where the text goes that was copied on the device, with a shared
    /// clipboard.
    paste: OnceLock<UnboundedSender<String>>,
}

impl Link {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            size: Mutex::new((width, height)),
            ..Self::default()
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn on_paste(&self, to: UnboundedSender<String>) {
        let _ = self.paste.set(to);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn shares_clipboard(&self) -> bool {
        self.paste.get().is_some()
    }

    /// Takes what the device copied.
    pub(crate) fn paster(&self) -> Option<UnboundedSender<String>> {
        self.paste.get().cloned()
    }

    #[cfg(any(test, target_os = "linux"))]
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
