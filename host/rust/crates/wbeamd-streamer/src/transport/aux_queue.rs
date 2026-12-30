//! Frames that are no picture: clipboard text and sound. They wait here and go
//! out between pictures.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::latency::lock;

/// A fifth of a second of sound; the oldest goes when it is full.
const SOUND_PACKETS: usize = 10;

const CLIPBOARD: u8 = 1;
const AUDIO: u8 = 2;

#[derive(Default)]
pub(crate) struct AuxQueue {
    /// Only the newest text counts, and sound must not push it out.
    clipboard: Mutex<Option<Vec<u8>>>,
    sound: Mutex<VecDeque<Vec<u8>>>,
}

impl AuxQueue {
    /// The computer's clipboard now holds this text.
    pub(crate) fn clipboard(&self, text: &str) {
        *lock(&self.clipboard) = Some([&[CLIPBOARD], text.as_bytes()].concat());
    }

    /// One Opus packet of 20 ms.
    pub(crate) fn sound(&self, time_ms: u32, packet: &[u8]) {
        let mut queue = lock(&self.sound);
        if queue.len() == SOUND_PACKETS {
            queue.pop_front();
        }
        queue.push_back([&[AUDIO][..], &time_ms.to_be_bytes(), packet].concat());
    }

    /// The payload of the next frame.
    pub(crate) fn pop(&self) -> Option<Vec<u8>> {
        let text = lock(&self.clipboard).take();
        text.or_else(|| lock(&self.sound).pop_front())
    }

    pub(super) fn is_empty(&self) -> bool {
        lock(&self.clipboard).is_none() && lock(&self.sound).is_empty()
    }

    pub(super) fn clear(&self) {
        *lock(&self.clipboard) = None;
        lock(&self.sound).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_sound_goes_and_the_text_stays() {
        let queue = AuxQueue::default();
        queue.clipboard("first");
        queue.clipboard("text");
        for n in 0..SOUND_PACKETS as u32 + 2 {
            queue.sound(n, &[9]);
        }
        assert_eq!(queue.pop(), Some(b"\x01text".to_vec()));
        assert_eq!(queue.pop(), Some(vec![AUDIO, 0, 0, 0, 2, 9]));
        assert_eq!(std::iter::from_fn(|| queue.pop()).count(), SOUND_PACKETS - 1);
        assert!(queue.is_empty());
    }
}
