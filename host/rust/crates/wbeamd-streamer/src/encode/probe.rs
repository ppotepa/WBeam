//! A few test pictures through an encoder, set up as for the stream.

use std::sync::atomic::{AtomicI32, Ordering};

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
    // Without an end: openh264enc warns about a parameter error when drained.
    let source = make("videotestsrc")?;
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

    let bus = pipeline.bus().ok_or("no message bus")?;
    let (done, encoded) = (bus.clone(), AtomicI32::new(0));
    if let Some(pad) = sink.static_pad("sink") {
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            if encoded.fetch_add(1, Ordering::AcqRel) + 1 == PICTURES {
                let message = gst::message::Application::new(gst::Structure::new_empty("encoded"));
                let _ = done.post(message);
            }
            gst::PadProbeReturn::Ok
        });
    }
    let started = pipeline.set_state(gst::State::Playing);
    let message = bus.timed_pop_filtered(
        // Why a start failed is on the bus already.
        if started.is_ok() { TIMEOUT } else { gst::ClockTime::ZERO },
        &[gst::MessageType::Application, gst::MessageType::Error],
    );
    let result = match message.as_ref().map(|message| message.view()) {
        Some(gst::MessageView::Error(err)) => Err(why(err.error(), err.debug())),
        Some(_) => Ok(()),
        None if started.is_err() => Err("it does not start".to_string()),
        None => Err("it encoded nothing within 3 seconds".to_string()),
    };
    let _ = pipeline.set_state(gst::State::Null);
    result
}

/// The element's own sentence is often only "could not configure the library".
/// What the driver refused stands after the place in the source code.
fn why(error: gst::glib::Error, debug: Option<gst::glib::GString>) -> String {
    match debug.as_ref().and_then(|debug| debug.split_once('\n')) {
        Some((_, said)) if !said.trim().is_empty() => format!("{error} ({})", said.trim()),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::Kind;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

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

    #[test]
    fn the_trial_never_drains_the_encoder() {
        gst::init().unwrap();
        let picture = Picture { width: 640, height: 400, fps: 60 };
        let element = Encoder { kind: Kind::X264, hevc: false, factory: "identity".into() };
        let drained = Arc::new(AtomicBool::new(false));
        let tried = try_out(&element, &picture, |enc| {
            let drained = Arc::clone(&drained);
            let pad = enc.static_pad("sink").unwrap();
            pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                if info.event().is_some_and(|event| event.type_() == gst::EventType::Eos) {
                    drained.store(true, Ordering::Release);
                }
                gst::PadProbeReturn::Ok
            });
        });
        assert_eq!(tried, Ok(()));
        assert!(!drained.load(Ordering::Acquire));
    }
}
