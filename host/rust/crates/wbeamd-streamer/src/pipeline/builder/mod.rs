//! GStreamer pipeline construction.
//!
//! Builds the PipeWire -> videoconvert -> videoscale -> (optional videorate) ->
//! encoder -> h264parse/h265parse -> appsink pipeline.

mod caps;
mod runtime;

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use crate::capture::PreparedCapture;
use crate::cli::ResolvedConfig;
use crate::encode::{configure_encoder, threads, Encoder, Rate};
use crate::transport::Link;

use super::control::{Control, Scaled};
use super::profile::BufferProfile;
use caps::{raw_caps, sink_caps, source_hint_caps};
use runtime::PipelineRuntime;

struct PipelineElements {
    src: gst::Element,
    q1: gst::Element,
    caps_src: gst::Element,
    convert: gst::Element,
    scale: gst::Element,
    rate: Option<gst::Element>,
    caps1: gst::Element,
    q2: gst::Element,
    upload: Option<gst::Element>,
    enc: gst::Element,
    parse: gst::Element,
    sink: gst::Element,
}

impl PipelineElements {
    fn add_to_pipeline(&self, pipeline: &gst::Pipeline) -> Result<()> {
        pipeline.add_many([
            &self.src,
            &self.q1,
            &self.caps_src,
            &self.convert,
            &self.scale,
        ])?;
        if let Some(rate) = &self.rate {
            pipeline.add(rate)?;
        }
        pipeline.add(&self.caps1)?;
        pipeline.add_many([&self.q2, &self.enc, &self.parse, &self.sink])?;
        if let Some(upload) = &self.upload {
            pipeline.add(upload)?;
        }
        Ok(())
    }

    fn link_source_chain(&self) -> Result<()> {
        if let Some(rate) = &self.rate {
            gst::Element::link_many([
                &self.src,
                &self.q1,
                &self.caps_src,
                &self.convert,
                &self.scale,
                rate,
                &self.caps1,
            ])?;
        } else {
            gst::Element::link_many([
                &self.src,
                &self.q1,
                &self.caps_src,
                &self.convert,
                &self.scale,
                &self.caps1,
            ])?;
        }
        Ok(())
    }

    fn link_output_chain(&self) -> Result<()> {
        gst::Element::link_many([&self.caps1, &self.q2])?;
        match &self.upload {
            Some(upload) => gst::Element::link_many([&self.q2, upload, &self.enc])?,
            None => self.q2.link(&self.enc)?,
        }
        gst::Element::link_many([&self.enc, &self.parse, &self.sink])?;
        Ok(())
    }
}

fn build_element(factory: &str, name: &str) -> Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .name(name)
        .build()
        .with_context(|| format!("{factory} not available"))
}

fn create_scale_element(cfg: &ResolvedConfig) -> Result<gst::Element> {
    if cfg.skip_videoscale {
        return build_element("identity", "scale_passthrough");
    }

    let scale = build_element("videoscale", "scale")?;
    // Use bilinear for streaming — lanczos (13-tap) wastes 15-25% CPU for
    // negligible visual difference at typical 1280×800 / 1920×1080 output.
    let _ = scale.set_property_from_str("method", "bilinear");
    scale.set_property_from_str("n-threads", &threads().to_string());
    Ok(scale)
}

fn create_pipeline_elements(
    capture: &PreparedCapture,
    cfg: &ResolvedConfig,
    runtime: &PipelineRuntime,
) -> Result<PipelineElements> {
    let src = capture.build_source(cfg)?;
    let q1 = build_element("queue", "q1")?;
    let caps_src = build_element("capsfilter", "caps_src")?;
    let convert = build_element("videoconvert", "conv")?;
    convert.set_property("n-threads", threads());
    let scale = create_scale_element(cfg)?;
    let rate = runtime
        .profile
        .use_videorate
        .then(|| build_element("videorate", "rate"))
        .transpose()?;
    let caps1 = build_element("capsfilter", "caps1")?;
    // Converting and encoding then run at the same time. The newest frame waits.
    let q2 = build_element("queue", "q2")?;
    q2.set_property("max-size-buffers", 1u32);
    q2.set_property("max-size-bytes", 0u32);
    q2.set_property("max-size-time", 0u64);
    q2.set_property_from_str("leaky", "downstream");

    let upload = runtime
        .encoder
        .upload()
        .map(|factory| build_element(factory, "upload"))
        .transpose()?;
    let enc = build_element(&runtime.encoder.factory, "enc")?;
    let parse = build_element(runtime.parse_factory(), "parse")?;
    let sink = build_element("appsink", "sink")?;

    Ok(PipelineElements {
        src,
        q1,
        caps_src,
        convert,
        scale,
        rate,
        caps1,
        q2,
        upload,
        enc,
        parse,
        sink,
    })
}

fn configure_queue(q: &gst::Element, profile: &BufferProfile) {
    let _ = q.set_property("max-size-buffers", profile.queue_buffers);
    let _ = q.set_property("max-size-bytes", 50u32 * 1024 * 1024);
    let _ = q.set_property("flush-on-eos", true);
    let _ = q.set_property("silent", true);
    let _ = q.set_property("max-size-time", profile.queue_time_ns);
    // When it is full the oldest frame goes, never the newest: that one may be
    // the last for a long while.
    q.set_property_from_str("leaky", "downstream");
}

fn configure_videorate(rate: &gst::Element, fps: u32, drop_only: bool) {
    let _ = rate.set_property("drop-only", drop_only);
    let _ = rate.set_property("max-rate", fps as i32);
    let _ = rate.set_property("average-period", 1_000_000_000u64 / fps as u64);
}

fn configure_parse(parse: &gst::Element) {
    parse.set_property("disable-passthrough", true);
    // Parameter sets with every keyframe: a new client starts at the cached one.
    parse.set_property("config-interval", -1i32);
}

fn configure_encoder_path(
    elements: &PipelineElements,
    cfg: &ResolvedConfig,
    runtime: &PipelineRuntime,
) -> Rate {
    let rate = configure_encoder(
        &elements.enc,
        &runtime.encoder,
        cfg.bitrate_kbps,
        cfg.fps,
        &cfg.nv_preset,
        cfg.intra_only,
        cfg.h264_gop,
    );
    if let Some(videorate) = &elements.rate {
        configure_videorate(videorate, cfg.fps, runtime.effective_drop_only);
    }
    configure_parse(&elements.parse);
    rate
}

fn configure_appsink(
    sink: &gst::Element,
    runtime: &PipelineRuntime,
    framed: bool,
) -> Result<gst_app::AppSink> {
    let appsink: gst_app::AppSink = sink
        .clone()
        .dynamic_cast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("sink is not an appsink"))?;
    let caps = sink_caps(runtime, framed);
    appsink.set_caps(Some(&caps));
    let _ = appsink.set_property("emit-signals", false);
    appsink.set_sync(runtime.profile.appsink_sync);
    appsink.set_wait_on_eos(false);
    appsink.set_max_buffers(runtime.profile.appsink_buffers);
    // Never drop an encoded frame here: later ones build on it, and nobody would
    // know to ask for a full picture. A slow sender holds back the raw frames.
    appsink.set_drop(false);
    Ok(appsink)
}

fn configure_pipeline_elements(
    elements: &PipelineElements,
    cfg: &ResolvedConfig,
    runtime: &PipelineRuntime,
    framed: bool,
) -> Result<(gst_app::AppSink, Rate)> {
    configure_queue(&elements.q1, &runtime.profile);
    let _ = elements.caps_src.set_property("caps", &source_hint_caps());
    let _ = elements.caps1.set_property("caps", &raw_caps(cfg, runtime));
    let rate = configure_encoder_path(elements, cfg, runtime);
    Ok((configure_appsink(&elements.sink, runtime, framed)?, rate))
}

fn add_and_link_main_path(pipeline: &gst::Pipeline, elements: &PipelineElements) -> Result<()> {
    elements.add_to_pipeline(pipeline)?;
    elements.link_source_chain()?;
    elements.link_output_chain()?;
    Ok(())
}

fn attach_fps_probe(sink: &gst::Element) -> Arc<AtomicU64> {
    let fps_counter = Arc::new(AtomicU64::new(0));
    if let Some(pad) = sink.static_pad("sink") {
        let counter = fps_counter.clone();
        let _ = pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });
    }
    fps_counter
}

/// Ask the encoder upstream of `sink_pad` for an IDR frame.
///
/// The request travels upstream, so it is pushed out of the sink pad. Sending
/// it to that pad is the downstream direction, which GStreamer refuses.
fn push_keyframe_request(sink_pad: &gst::Pad) -> bool {
    sink_pad.push_event(
        gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build(),
    )
}

/// Ask for an IDR frame, so that a new client can decode from the start.
pub fn request_keyframe(sink: &impl IsA<gst::Element>) -> bool {
    sink.static_pad("sink")
        .is_some_and(|pad| push_keyframe_request(&pad))
}

/// Call `callback` once, when the first encoded frame reaches the sink.
pub fn on_first_encoded_frame(
    sink: &impl IsA<gst::Element>,
    callback: impl Fn() + Send + Sync + 'static,
) {
    if let Some(pad) = sink.static_pad("sink") {
        let _ = pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            callback();
            gst::PadProbeReturn::Remove
        });
    }
}

fn log_encoder_selection(cfg: &ResolvedConfig, runtime: &PipelineRuntime) {
    println!(
        "[wbeam] encoder-select requested={} backend={} raw_format={} fps={} bitrate={}kbps gop={} intra_only={}",
        cfg.encoder,
        runtime.encoder.factory,
        runtime.encoder.raw_format(),
        cfg.fps,
        cfg.bitrate_kbps,
        runtime.effective_gop,
        cfg.intra_only
    );
}

fn log_effective_runtime(cfg: &ResolvedConfig, runtime: &PipelineRuntime) {
    log_encoder_selection(cfg, runtime);
    println!(
        "[wbeam-effective] requested_encoder={} resolved_backend={} raw_format={} size={}x{} fps={} bitrate_kbps={} cursor_mode={:?} gop={} intra_only={} stream_mode={:?} queue_max_buffers={} queue_max_time_ms={} appsink_max_buffers={} appsink_sync={} capture_backend={} parse_mode={} timeout_pull_ms={} timeout_write_ms={} timeout_disconnect={} videorate_drop_only={} pipewire_keepalive_ms={} portal_queue_time_ns={}",
        cfg.encoder,
        runtime.encoder.factory,
        runtime.encoder.raw_format(),
        cfg.width,
        cfg.height,
        cfg.fps,
        cfg.bitrate_kbps,
        cfg.cursor_mode,
        runtime.effective_gop,
        cfg.intra_only,
        cfg.stream_mode,
        runtime.profile.queue_buffers,
        cfg.queue_max_time_ms.max(1),
        cfg.appsink_max_buffers.max(1),
        runtime.profile.appsink_sync,
        runtime.capture_backend_name,
        runtime.parse_mode,
        cfg.pull_timeout_ms,
        cfg.write_timeout_ms,
        cfg.disconnect_on_timeout,
        runtime.effective_drop_only,
        cfg.pipewire_keepalive_ms,
        runtime.profile.queue_time_ns
    );
}

/// Note when each frame comes from the capture, for the latency.
fn attach_capture_probe(first: &gst::Element, link: Arc<Link>) {
    let Some(pad) = first.static_pad("sink") else {
        return;
    };
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let segment = pad.sticky_event::<gst::event::Segment>(0);
        let running_time = segment
            .as_ref()
            .and_then(|event| event.segment().downcast_ref::<gst::ClockTime>())
            .and_then(|segment| segment.to_running_time(info.buffer()?.pts()));
        if let Some(time) = running_time {
            link.captures.captured(time.nseconds());
        }
        gst::PadProbeReturn::Ok
    });
}

pub(super) type BuiltPipeline<C = Arc<Control>> = (gst::Pipeline, gst_app::AppSink, Arc<AtomicU64>, C);

/// Build the full capture -> encode -> appsink pipeline.
///
/// The returned counter is incremented by a pad probe on the appsink's sink pad
/// on every buffer. The control changes the running stream.
pub fn make_pipeline(
    capture: &PreparedCapture,
    cfg: &ResolvedConfig,
    encoder: &Encoder,
    framed: bool,
) -> Result<BuiltPipeline> {
    let pipeline = gst::Pipeline::with_name("wbeam-capture-pipeline");
    let runtime = PipelineRuntime::new(capture, cfg, encoder.clone(), framed);
    let elements = create_pipeline_elements(capture, cfg, &runtime)?;
    let (appsink, rate) = configure_pipeline_elements(&elements, cfg, &runtime, framed)?;
    log_effective_runtime(cfg, &runtime);
    add_and_link_main_path(&pipeline, &elements)?;

    let mut link = Link::new(cfg.width, cfg.height);
    link.left_out = rate.left_out();
    let link = Arc::new(link);
    attach_capture_probe(&elements.q1, Arc::clone(&link));
    let fps_counter = attach_fps_probe(&elements.sink);
    let scaled = Scaled {
        caps: elements.caps1.clone(),
        encoder: encoder.clone(),
        fps: cfg.fps,
        nv_preset: cfg.nv_preset.clone(),
    };
    Ok((pipeline, appsink, fps_counter, Control::new(rate, link, scaled)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::StreamMode;
    use crate::encode::{pick_encoder, runs_here, Kind};
    use crate::pipeline::profile::buffer_profile;
    use std::sync::Once;

    static GST_INIT: Once = Once::new();

    fn init_gst() {
        GST_INIT.call_once(|| {
            gst::init().expect("gst init");
        });
    }

    fn test_profile(use_videorate: bool) -> BufferProfile {
        BufferProfile {
            queue_buffers: 1,
            appsink_buffers: 1,
            appsink_sync: false,
            use_videorate,
            queue_time_ns: 8_000_000,
        }
    }

    fn software(kind: Kind) -> Encoder {
        let factory = match kind {
            Kind::X264 => "x264enc",
            Kind::X265 => "x265enc",
            _ => "openh264enc",
        };
        Encoder { kind, hevc: kind == Kind::X265, factory: factory.into() }
    }

    /// The encoders of graphics cards; their tests skip themselves without one.
    const CARDS: [(Kind, &str); 6] = [
        (Kind::Nvenc, "nvcudah264enc"),
        (Kind::Nvenc, "nvcudah265enc"),
        (Kind::Nvenc, "nvh264enc"),
        (Kind::Nvenc, "nvh265enc"),
        (Kind::Va, "vah264enc"),
        (Kind::Va, "vah265enc"),
    ];

    fn card(kind: Kind, factory: &str) -> Encoder {
        Encoder { kind, hevc: factory.contains("h265"), factory: factory.into() }
    }

    fn test_runtime(hevc: bool, use_videorate: bool) -> PipelineRuntime {
        PipelineRuntime {
            encoder: software(if hevc { Kind::X265 } else { Kind::X264 }),
            profile: test_profile(use_videorate),
            capture_backend_name: "benchmark_game",
            effective_drop_only: false,
            effective_gop: 30,
            parse_mode: if hevc { "h265_au" } else { "h264_au" },
        }
    }

    fn test_config() -> ResolvedConfig {
        use crate::cli::{CaptureBackend, StreamMode, CursorMode};
        #[cfg(target_os = "linux")]
        use crate::cli::WaylandSourceType;

        ResolvedConfig {
            width: 1280,
            height: 800,
            fps: 60,
            bitrate_kbps: 10_000,
            encoder: "h265".to_string(),
            nv_preset: "p4".to_string(),
            cursor_mode: CursorMode::Hidden,
            stream_mode: StreamMode::Ultra,
            skip_videoscale: false,
            capture_backend: CaptureBackend::Auto,
            #[cfg(windows)]
            monitor_index: None,
            #[cfg(windows)]
            monitor_handle: None,
            benchmark_game: true,
            intra_only: false,
            queue_max_buffers: 1,
            queue_max_time_ms: 8,
            appsink_max_buffers: 1,
            pull_timeout_ms: 20,
            write_timeout_ms: 40,
            disconnect_on_timeout: false,
            videorate_drop_only: false,
            pipewire_keepalive_ms: 12,
            h264_gop: 30,
            #[cfg(target_os = "linux")]
            restore_token_file: None,
            #[cfg(target_os = "linux")]
            portal_persist_mode: 2,
            #[cfg(target_os = "linux")]
            wayland_source_type: WaylandSourceType::Monitor,
            #[cfg(target_os = "linux")]
            display_id: 1,
            dpi: 96,
            scale: None,
        }
    }

    #[test]
    fn raw_caps_only_include_framerate_when_videorate_is_enabled() {
        init_gst();
        let cfg = test_config();

        let caps_with_rate = raw_caps(&cfg, &test_runtime(true, true));
        assert!(caps_with_rate
            .to_string()
            .contains("framerate=(fraction)60/1"));

        let caps_without_rate = raw_caps(&cfg, &test_runtime(false, false));
        assert!(!caps_without_rate.to_string().contains("framerate="));
    }

    #[test]
    fn the_benchmark_scene_reaches_the_sink() {
        init_gst();
        let cfg = ResolvedConfig {
            encoder: "h264".to_string(),
            width: 640,
            height: 400,
            ..test_config()
        };
        let capture = PreparedCapture::BenchmarkGame;
        // Whatever encoder works here, chosen as at a start.
        let Ok(encoder) = pick_encoder("h264", cfg.width, cfg.height, cfg.fps, cfg.bitrate_kbps, "p4")
        else {
            eprintln!("skipped: no H.264 encoder is installed");
            return;
        };
        let (pipeline, sink, _, control) = make_pipeline(&capture, &cfg, &encoder, true).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let frame = sink.try_pull_sample(gst::ClockTime::from_seconds(5));
        let error = pipeline.bus().unwrap().pop_filtered(&[gst::MessageType::Error]);
        pipeline.set_state(gst::State::Null).unwrap();
        let frame = frame.unwrap_or_else(|| panic!("no frame: {error:?}"));
        // The latency is measured by this time, also when an encoder shifts its
        // timestamps as x264enc does.
        let running_time = frame
            .segment()
            .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
            .and_then(|segment| segment.to_running_time(frame.buffer().unwrap().pts()))
            .unwrap();
        assert!(control.link().captures.of(running_time.nseconds()).is_some());
    }

    #[test]
    fn a_full_capture_queue_keeps_the_newest_frame_in_every_mode() {
        init_gst();
        for mode in [StreamMode::Ultra, StreamMode::Stable, StreamMode::Quality] {
            let src = build_element("appsrc", "src").unwrap();
            let queue = build_element("queue", "q").unwrap();
            configure_queue(&queue, &buffer_profile(mode, 60));
            let sink = build_element("appsink", "sink").unwrap();
            let pipeline = gst::Pipeline::new();
            pipeline.add_many([&src, &queue, &sink]).unwrap();
            gst::Element::link_many([&src, &queue, &sink]).unwrap();
            // Nothing leaves the queue for now.
            let out = queue.static_pad("src").unwrap();
            let blocked = out
                .add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, |_, _| gst::PadProbeReturn::Ok)
                .unwrap();
            let src = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
            src.set_format(gst::Format::Time);
            let sink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
            sink.set_sync(false);
            pipeline.set_state(gst::State::Playing).unwrap();
            for n in 0..30u64 {
                let mut frame = gst::Buffer::from_slice(vec![0u8; 16]);
                frame.get_mut().unwrap().set_pts(gst::ClockTime::from_mseconds(n));
                src.push_buffer(frame).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            out.remove_probe(blocked);
            let last = std::iter::from_fn(|| sink.try_pull_sample(gst::ClockTime::from_seconds(1)))
                .filter_map(|sample| sample.buffer().and_then(|buffer| buffer.pts()))
                .last();
            pipeline.set_state(gst::State::Null).unwrap();
            assert_eq!(last, Some(gst::ClockTime::from_mseconds(29)), "{mode:?}");
        }
    }

    /// The size and whether it is a full picture, of the next encoded frame.
    fn next_picture(sink: &gst_app::AppSink) -> (i32, i32, bool) {
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(5)).expect("no frame");
        let caps = sample.caps().unwrap().structure(0).unwrap();
        let is_key = !sample.buffer().unwrap().flags().contains(gst::BufferFlags::DELTA_UNIT);
        (caps.get("width").unwrap(), caps.get("height").unwrap(), is_key)
    }

    #[test]
    fn a_new_size_reaches_every_running_encoder() {
        init_gst();
        let cfg = ResolvedConfig {
            encoder: "h264".to_string(),
            width: 640,
            height: 400,
            ..test_config()
        };
        let software = [Kind::X264, Kind::X265, Kind::OpenH264].map(software);
        for encoder in software.into_iter().chain(CARDS.map(|(kind, factory)| card(kind, factory))) {
            if !runs_here(&encoder) {
                continue;
            }
            let capture = PreparedCapture::BenchmarkGame;
            let (pipeline, sink, _, control) =
                make_pipeline(&capture, &cfg, &encoder, true).unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            assert_eq!(next_picture(&sink), (640, 400, true));

            let sizes = control.sizes();
            // No encoder here can do the first; the odd sides of the second are
            // made even.
            for wanted in [(20_000, 400), (801, 501)] {
                sizes.send(wanted).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            let first_new = (0..300)
                .map(|_| next_picture(&sink))
                .find(|picture| picture.0 != 640)
                .expect("the size stayed");
            let error = pipeline.bus().unwrap().pop_filtered(&[gst::MessageType::Error]);
            pipeline.set_state(gst::State::Null).unwrap();
            // A decoder can start with the first picture of the new size.
            assert_eq!(first_new, (800, 500, true), "{}: {error:?}", encoder.factory);
        }
    }

    /// One white BGRx frame without a pixel aspect ratio, as EVDI delivers it,
    /// through the converter, the scaler and the raw caps of `cfg`. Returns the
    /// luma plane and its stride.
    fn scale_white_frame(source: (i32, i32), cfg: &ResolvedConfig) -> (Vec<u8>, usize) {
        let runtime = test_runtime(false, false);
        let src = build_element("appsrc", "src").unwrap();
        let convert = build_element("videoconvert", "conv").unwrap();
        let scale = create_scale_element(cfg).unwrap();
        let caps = build_element("capsfilter", "caps1").unwrap();
        caps.set_property("caps", raw_caps(cfg, &runtime));
        let sink = build_element("appsink", "sink").unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([&src, &convert, &scale, &caps, &sink])
            .unwrap();
        gst::Element::link_many([&src, &convert, &scale, &caps, &sink]).unwrap();

        let appsrc = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
        appsrc.set_format(gst::Format::Time);
        appsrc.set_caps(Some(
            &gst::Caps::builder("video/x-raw")
                .field("format", "BGRx")
                .field("width", source.0)
                .field("height", source.1)
                .field("framerate", gst::Fraction::new(60, 1))
                .build(),
        ));
        pipeline.set_state(gst::State::Playing).unwrap();
        let white = vec![255u8; (source.0 * source.1 * 4) as usize];
        appsrc.push_buffer(gst::Buffer::from_slice(white)).unwrap();
        let sample = sink
            .dynamic_cast::<gst_app::AppSink>()
            .unwrap()
            .try_pull_sample(gst::ClockTime::from_seconds(5))
            .expect("raw caps did not negotiate");
        pipeline.set_state(gst::State::Null).unwrap();

        let info = gst_video::VideoInfo::from_caps(sample.caps().unwrap()).unwrap();
        assert_eq!((info.width(), info.height()), (cfg.width, cfg.height));
        assert_eq!(info.par(), gst::Fraction::new(1, 1));
        let buffer = sample.buffer().unwrap().map_readable().unwrap();
        (buffer.as_slice().to_vec(), info.stride()[0] as usize)
    }

    #[test]
    fn a_source_of_another_shape_gets_borders_instead_of_being_squashed() {
        init_gst();
        if gst::ElementFactory::find("videoscale").is_none() {
            eprintln!("skipped: gstreamer1.0-plugins-base is not installed");
            return;
        }
        let portrait = ResolvedConfig {
            width: 800,
            height: 1280,
            ..test_config()
        };
        let (luma, stride) = scale_white_frame((1280, 800), &portrait);
        // 1280x800 fits as 800x500, with 390 black lines above and below.
        let is_white = |x: usize, y: usize| luma[y * stride + x] > 200;
        assert!(!is_white(400, 380));
        assert!(is_white(400, 400));
        assert!(is_white(5, 640) && is_white(795, 640));
        assert!(is_white(400, 880));
        assert!(!is_white(400, 900));

        // The usual case, source and output alike, is left untouched. It also
        // has to negotiate without a scaler.
        for skip_videoscale in [false, true] {
            let same = ResolvedConfig {
                skip_videoscale,
                ..test_config()
            };
            let (luma, stride) = scale_white_frame((1280, 800), &same);
            for (x, y) in [(0, 0), (1279, 0), (0, 799), (1279, 799)] {
                assert!(luma[y * stride + x] > 200, "border at {x},{y}");
            }
        }
    }

    #[test]
    fn a_keyframe_request_travels_upstream_to_the_encoder() {
        init_gst();
        let src = build_element("fakesrc", "src").unwrap();
        src.set_property("is-live", true);
        let encoder = build_element("identity", "enc").unwrap();
        let sink = build_element("fakesink", "sink").unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &encoder, &sink]).unwrap();
        gst::Element::link_many([&src, &encoder, &sink]).unwrap();

        let requests = Arc::new(AtomicU64::new(0));
        let seen = requests.clone();
        let encoder_src = encoder.static_pad("src").unwrap();
        encoder_src.add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
            if info
                .event()
                .is_some_and(|event| gst_video::ForceKeyUnitEvent::is(event))
            {
                seen.fetch_add(1, Ordering::Relaxed);
            }
            gst::PadProbeReturn::Ok
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        request_keyframe(&sink);
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn x264_honours_every_keyframe_request() {
        assert_honours_every_keyframe_request(&software(Kind::X264));
    }

    #[test]
    fn x265_honours_every_keyframe_request() {
        assert_honours_every_keyframe_request(&software(Kind::X265));
    }

    #[test]
    fn openh264_honours_every_keyframe_request() {
        assert_honours_every_keyframe_request(&software(Kind::OpenH264));
    }

    #[test]
    fn every_graphics_card_honours_every_keyframe_request() {
        for (kind, factory) in CARDS {
            assert_honours_every_keyframe_request(&card(kind, factory));
        }
    }

    fn assert_honours_every_keyframe_request(encoder: &Encoder) {
        // The wake probe always asks for one with the first frame.
        let requests = [0, 2, 5, 6];
        let Some(frames) = encode(encoder, 600, &requests) else {
            return;
        };
        let keyframes: Vec<_> = (0..).zip(&frames).filter(|(_, (key, _))| *key).collect();
        let positions: Vec<u64> = keyframes.iter().map(|(second, _)| *second).collect();
        assert_eq!(positions, requests, "{}", encoder.factory);
    }

    #[test]
    fn every_h265_keyframe_can_start_a_decoder() {
        const VPS_SPS_PPS: [u8; 3] = [32, 33, 34];
        let Some(frames) = encode(&software(Kind::X265), 3, &[]) else {
            return;
        };
        let keyframes: Vec<_> = frames.iter().filter(|(key, _)| *key).collect();
        assert!(keyframes.len() >= 2);
        for (_, data) in keyframes {
            let nal_types: Vec<u8> = data
                .windows(4)
                .filter(|bytes| bytes[..3] == [0, 0, 1])
                .map(|bytes| (bytes[3] >> 1) & 0x3f)
                .collect();
            assert_eq!(nal_types[..3], VPS_SPS_PPS);
        }
    }

    /// Encode eight frames, one per second as on a static screen, and request a
    /// keyframe before those in `requests`. None if the encoder is missing.
    fn encode(
        choice: &Encoder,
        gop: u32,
        requests: &[u64],
    ) -> Option<Vec<(bool, Vec<u8>)>> {
        init_gst();
        let factory = choice.factory.as_str();
        let parser = if choice.hevc { "h265parse" } else { "h264parse" };
        if !runs_here(choice) {
            return None;
        }
        let src = build_element("appsrc", "src").unwrap();
        let encoder = build_element(factory, "enc").unwrap();
        configure_encoder(&encoder, choice, 2_000, 60, "p4", false, gop);
        let parse = build_element(parser, "parse").unwrap();
        configure_parse(&parse);
        let sink = build_element("appsink", "sink").unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &encoder, &parse, &sink]).unwrap();
        gst::Element::link_many([&src, &encoder, &parse, &sink]).unwrap();
        let appsrc = src.dynamic_cast::<gst_app::AppSrc>().unwrap();
        appsrc.set_format(gst::Format::Time);
        appsrc.set_caps(Some(
            &gst::Caps::builder("video/x-raw")
                // Match production negotiation. NVIDIA takes NV12, while
                // the software encoders take planar I420 of the same size.
                .field("format", choice.raw_format())
                .field("width", 320i32)
                .field("height", 240i32)
                .field("framerate", gst::Fraction::new(60, 1))
                .build(),
        ));
        let appsink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
        appsink.set_sync(false);
        appsink.set_caps(Some(
            &gst::Caps::builder(if parser == "h265parse" {
                "video/x-h265"
            } else {
                "video/x-h264"
            })
            .field("stream-format", "byte-stream")
            .field("alignment", "au")
            .build(),
        ));
        pipeline.set_state(gst::State::Playing).unwrap();

        let mut encoded = Vec::new();
        for second in 0..8 {
            if requests.contains(&second) {
                assert!(request_keyframe(&appsink));
            }
            let mut frame = gst::Buffer::from_slice(vec![128u8; 320 * 240 * 3 / 2]);
            frame
                .get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_seconds(second));
            appsrc.push_buffer(frame).unwrap();
            let sample = appsink
                .try_pull_sample(gst::ClockTime::from_seconds(5))
                .expect("the encoder holds frames back");
            let buffer = sample.buffer().unwrap();
            let is_key = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
            encoded.push((is_key, buffer.map_readable().unwrap().to_vec()));
        }
        pipeline.set_state(gst::State::Null).unwrap();
        Some(encoded)
    }

    #[test]
    fn the_first_encoded_frame_is_reported_once_and_not_earlier() {
        init_gst();
        let src = build_element("fakesrc", "src").unwrap();
        src.set_property("num-buffers", 5i32);
        let sink = build_element("fakesink", "sink").unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &sink]).unwrap();
        gst::Element::link_many([&src, &sink]).unwrap();

        let reports = Arc::new(AtomicU64::new(0));
        let counter = reports.clone();
        on_first_encoded_frame(&sink, move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        pipeline.set_state(gst::State::Ready).unwrap();
        assert_eq!(reports.load(Ordering::Relaxed), 0);
        pipeline.set_state(gst::State::Playing).unwrap();
        let _ = pipeline.bus().unwrap().timed_pop_filtered(
            gst::ClockTime::from_seconds(5),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!(reports.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn sink_caps_follow_output_mode() {
        init_gst();

        let h265_caps = sink_caps(&test_runtime(true, true), true);
        let h265_caps_str = h265_caps.to_string();
        assert!(h265_caps_str.contains("video/x-h265"));
        assert!(h265_caps_str.contains("alignment=(string)au"));

        let h264_caps = sink_caps(&test_runtime(false, true), false);
        let h264_caps_str = h264_caps.to_string();
        assert!(h264_caps_str.contains("video/x-h264"));
        assert!(h264_caps_str.contains("alignment=(string)nal"));
    }

    #[test]
    fn the_parser_follows_the_codec() {
        assert_eq!(test_runtime(true, true).parse_factory(), "h265parse");
        assert_eq!(test_runtime(false, true).parse_factory(), "h264parse");
    }
}
