//! The data rate limit of an encoder, also while it runs.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use gstreamer as gst;
use gstreamer::prelude::*;

use super::props::set;
use super::{h265, hardware, Encoder, Kind};

/// A configured encoder whose limit can change.
pub struct Rate {
    enc: gst::Element,
    encoder: Encoder,
    /// Read by the probes that hand out the bits over time.
    limit_kbps: Arc<AtomicU32>,
    left_out: Arc<AtomicU64>,
}

impl Rate {
    pub(super) fn new(
        enc: &gst::Element,
        encoder: &Encoder,
        limit_kbps: Arc<AtomicU32>,
        left_out: Arc<AtomicU64>,
    ) -> Self {
        Self {
            enc: enc.clone(),
            encoder: encoder.clone(),
            limit_kbps,
            left_out,
        }
    }

    /// Frames left out to keep the limit, counted up until someone takes them.
    pub fn left_out(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.left_out)
    }

    pub fn kbps(&self) -> u32 {
        self.limit_kbps.load(Ordering::Relaxed)
    }

    /// All encoders take a new limit while they play. x265enc does so by
    /// starting its library anew, which costs a full picture.
    pub fn set(&self, kbps: u32) {
        let before = self.limit_kbps.swap(kbps, Ordering::Relaxed);
        if before == kbps {
            return;
        }
        let enc = &self.enc;
        match (self.encoder.kind, self.encoder.hevc) {
            (Kind::Nvenc, _) => {
                set(enc, "bitrate", kbps);
                set(enc, "max-bitrate", kbps * 3 / 2);
            }
            (Kind::Va, _) => {
                set(enc, "bitrate", kbps);
                set(enc, "cpb-size", hardware::burst_kbit(kbps));
            }
            #[cfg(windows)]
            (Kind::MediaFoundation, _) => set(enc, "bitrate", kbps),
            (Kind::Vulkan, _) => set(enc, "bitrate", kbps),
            (Kind::OpenH264, _) => {
                // The maximum must never be below the target in between.
                let both = [("max-bitrate", kbps * 1500), ("bitrate", kbps * 1000)];
                let first = usize::from(kbps < before);
                for (name, value) in [both[first], both[1 - first]] {
                    set(enc, name, value);
                }
            }
            (Kind::X264, _) => set(enc, "bitrate", kbps),
            (Kind::X265, _) => set(enc, "bitrate", kbps.min(h265::X265_MAX_BITRATE_KBPS)),
        }
        println!("[wbeam] data rate limit of {} now {kbps} kbit/s", enc.factory().map_or_else(String::new, |f| f.name().to_string()));
    }
}
