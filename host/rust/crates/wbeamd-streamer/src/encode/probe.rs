//! A few test pictures through an encoder, set up as for the stream.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gstreamer as gst;
use gstreamer::prelude::*;

use super::Encoder;

/// A driver that does not answer must not hold up the start.
const TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(3);
const PICTURES: i32 = 3;

pub(super) struct Picture {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Why `encoder` cannot encode such pictures, if it cannot. `configure` sets it
/// up as the stream would.
pub(super) fn try_out(
    encoder: &Encoder,
    picture: &Picture,
    configure: impl Fn(&gst::Element),
) -> Result<(), String> {
    let make = |factory: &str| {
        gst::ElementFactory::make(factory)
            .build()
            .map_err(|_| format!("{factory} cannot be created"))
    };
    let source = make("videotestsrc")?;
    source.set_property("num-buffers", PICTURES);
    let caps = make("capsfilter")?;
    caps.set_property(
        "caps",
        gst::Caps::builder("video/x-raw")
            .field("format", encoder.raw_format())
            .field("width", picture.width as i32)
            .field("height", picture.height as i32)
            .field("framerate", gst::Fraction::new(picture.fps as i32, 1))
            .build(),
    );
    let enc = make(&encoder.factory)?;
    configure(&enc);
    let sink = make("fakesink")?;
    sink.set_property("sync", false);

    let mut chain = vec![source, caps];
    if let Some(upload) = encoder.upload() {
        chain.push(make(upload)?);
    }
    chain.extend([enc.clone(), sink.clone()]);
    let pipeline = gst::Pipeline::new();
    pipeline.add_many(&chain).map_err(|err| err.to_string())?;
    gst::Element::link_many(&chain).map_err(|_| "it does not take these pictures".to_string())?;

    let encoded = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&encoded);
    if let Some(pad) = sink.static_pad("sink") {
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            seen.store(true, Ordering::Release);
            gst::PadProbeReturn::Ok
        });
    }
    let bus = pipeline.bus().ok_or("no message bus")?;
    let started = pipeline.set_state(gst::State::Playing);
    let message = bus.timed_pop_filtered(
        // Why a start failed is on the bus already.
        if started.is_ok() { TIMEOUT } else { gst::ClockTime::ZERO },
        &[gst::MessageType::Eos, gst::MessageType::Error],
    );
    let result = match message.as_ref().map(|message| message.view()) {
        Some(gst::MessageView::Error(err)) => Err(err.error().to_string()),
        Some(_) if encoded.load(Ordering::Acquire) => Ok(()),
        Some(_) => Err("it encoded nothing".to_string()),
        None if started.is_err() => Err("it does not start".to_string()),
        None => Err("no answer within 3 seconds".to_string()),
    };
    let _ = pipeline.set_state(gst::State::Null);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::Kind;

    #[test]
    fn only_an_element_that_really_encodes_passes() {
        gst::init().unwrap();
        let picture = Picture { width: 640, height: 400, fps: 60 };
        let element = |factory: &str| Encoder {
            kind: Kind::X264,
            hevc: false,
            factory: factory.into(),
        };
        // `identity` stands in for an element that passes pictures on.
        assert_eq!(try_out(&element("identity"), &picture, |_| {}), Ok(()));
        // Installed, but the hardware fails at the first picture.
        let broken = try_out(&element("identity"), &picture, |enc| {
            enc.set_property("error-after", 1i32);
        });
        assert!(broken.is_err());
        assert!(try_out(&element("no-such-encoder"), &picture, |_| {}).is_err());
    }
}
