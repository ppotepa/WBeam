//! Frames that are no picture, such as clipboard text and sound. They wait in a
//! short queue and go out between pictures.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::latency::lock;

/// A fifth of a second of sound; the oldest goes when it is full.
const CAPACITY: usize = 10;

/// The kinds of such frames.
#[allow(dead_code)] // For the clipboard.
pub(crate) const AUX_CLIPBOARD: u8 = 1;
#[allow(dead_code)] // For the sound.
pub(crate) const AUX_AUDIO: u8 = 2;

#[derive(Default)]
pub(crate) struct AuxQueue(Mutex<VecDeque<Vec<u8>>>);

impl AuxQueue {
    /// Queue one frame for the client that is connected.
    #[allow(dead_code)] // For the clipboard and the sound.
    pub(crate) fn push(&self, kind: u8, data: &[u8]) {
        let mut queue = lock(&self.0);
        if queue.len() == CAPACITY {
            queue.pop_front();
        }
        queue.push_back([&[kind], data].concat());
    }

    /// The payload of the next frame.
    pub(super) fn pop(&self) -> Option<Vec<u8>> {
        lock(&self.0).pop_front()
    }

    pub(super) fn is_empty(&self) -> bool {
        lock(&self.0).is_empty()
    }

    pub(super) fn clear(&self) {
        lock(&self.0).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_loses_the_oldest_and_never_grows() {
        let queue = AuxQueue::default();
        for n in 0..CAPACITY as u8 + 2 {
            queue.push(AUX_AUDIO, &[n]);
        }
        assert_eq!(queue.pop(), Some(vec![AUX_AUDIO, 2]));
        assert_eq!(std::iter::from_fn(|| queue.pop()).count(), CAPACITY - 1);
        queue.push(AUX_CLIPBOARD, b"text");
        assert_eq!(queue.pop(), Some(b"\x01text".to_vec()));
    }
}
