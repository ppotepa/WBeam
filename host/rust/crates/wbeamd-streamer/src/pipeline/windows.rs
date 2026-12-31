use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::capture::PreparedCapture;
use crate::cli::ResolvedConfig;
use crate::describe_pipeline_error;
use crate::encode::{installed_encoders, Encoder};

use super::builder::{make_pipeline, BuiltPipeline};

const ENCODER_START_TIMEOUT: Duration = Duration::from_secs(3);
const STARTUP_POLL: Duration = Duration::from_millis(20);

/// Write the begin marker before entering a native call. If a plugin blocks,
/// the daemon still has a last known stage when its watchdog stops this process.
pub(crate) struct Startup(Instant);

impl Startup {
    pub(crate) fn new() -> Self {
        Self(Instant::now())
    }

    pub(crate) fn measure<T>(
        &self,
        encoder: &str,
        stage: &str,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let started = Instant::now();
        println!(
            "[wbeam-startup] encoder={encoder} stage={stage} event=begin elapsed_ms={}",
            self.0.elapsed().as_millis()
        );
        let result = action();
        println!(
            "[wbeam-startup] encoder={encoder} stage={stage} event=end elapsed_ms={} duration_ms={} ok={}",
            self.0.elapsed().as_millis(),
            started.elapsed().as_millis(),
            result.is_ok()
        );
        result
    }
}

/// Check factory loading and pipeline linking while everything is still NULL.
pub(crate) fn probe_h264(
    capture: &PreparedCapture,
    cfg: &ResolvedConfig,
    framed: bool,
) -> Result<String> {
    let (encoder, _) = try_h264_encoders(installed_encoders("h264")?, |encoder| {
        make_pipeline(capture, cfg, encoder, framed)
    })?;
    Ok(encoder)
}

pub(crate) fn start_h264(
    startup: &Startup,
    capture: &PreparedCapture,
    cfg: &ResolvedConfig,
    framed: bool,
) -> Result<(BuiltPipeline, gst::Sample)> {
    let candidates = startup.measure("h264", "enumerate", || installed_encoders("h264"))?;
    let names = candidates
        .iter()
        .map(|encoder| encoder.factory.as_str())
        .collect::<Vec<_>>();
    println!("[wbeam-startup] candidates={}", names.join(","));
    let (_, ready) = try_h264_encoders(candidates, |encoder| {
        start_candidate(startup, &encoder.factory, ENCODER_START_TIMEOUT, || {
            make_pipeline(capture, cfg, encoder, framed)
        })
    })?;
    Ok(ready)
}

fn start_candidate<T>(
    startup: &Startup,
    encoder: &str,
    timeout: Duration,
    build: impl FnOnce() -> Result<BuiltPipeline<T>>,
) -> Result<(BuiltPipeline<T>, gst::Sample)> {
    let built = startup.measure(encoder, "build", build)?;
    match start_pipeline(&built.0, &built.1, timeout, startup, encoder) {
        Ok(sample) => Ok((built, sample)),
        Err(error) => {
            // Release every pipeline reference before constructing the next candidate.
            startup.measure(encoder, "release", || {
                drop(built);
                Ok(())
            })?;
            Err(error)
        }
    }
}

fn try_h264_encoders<T>(
    encoders: Vec<Encoder>,
    mut attempt: impl FnMut(&Encoder) -> Result<T>,
) -> Result<(String, T)> {
    let mut failures = Vec::new();
    for encoder in encoders {
        match attempt(&encoder) {
            Ok(result) => return Ok((encoder.factory, result)),
            Err(error) => {
                let failure = format!("{}: {error:#}", encoder.factory);
                eprintln!("[wbeam] H.264 encoder candidate failed: {failure}");
                failures.push(failure);
            }
        }
    }
    if failures.is_empty() {
        bail!("No supported H.264 encoder found. Check the GStreamer plugins in the Windows package.");
    }
    bail!("Windows H.264 pipeline failed ({})", failures.join("; "));
}

fn start_pipeline(
    pipeline: &gst::Pipeline,
    sink: &gst_app::AppSink,
    timeout: Duration,
    startup: &Startup,
    encoder: &str,
) -> Result<gst::Sample> {
    let bus = pipeline.bus().context("pipeline bus")?;
    let (first_sample, received) = mpsc::sync_channel(1);
    let mut first_sample = Some(first_sample);
    startup.measure(encoder, "attach-callback", || {
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    if let Some(first_sample) = first_sample.take() {
                        // Retain the initial keyframe for the sender's startup cache.
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Error)?;
                        let _ = first_sample.send(sample);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        Ok(())
    })?;
    // Preserve the single sample budget, including time spent entering Playing.
    // GStreamer state changes themselves are synchronous native calls.
    let deadline = Instant::now() + timeout;
    let result = startup
        .measure(encoder, "playing", || {
            pipeline.set_state(gst::State::Playing).map_err(|error| {
                bus.pop_filtered(STARTUP_MESSAGES)
                    .map(|message| startup_failure(&message))
                    .unwrap_or_else(|| error.into())
            })
        })
        .and_then(|_| {
            startup.measure(encoder, "first-sample", || {
                wait_for_first_sample(&bus, &received, deadline, timeout)
            })
        });
    if result.is_err() {
        let shutdown = startup.measure(encoder, "null", || {
            pipeline.set_state(gst::State::Null).context("enter Null")
        });
        if let Err(error) = shutdown {
            eprintln!("[wbeam] {encoder} pipeline shutdown failed: {error:#}");
        }
    }
    startup.measure(encoder, "detach-callback", || {
        sink.set_callbacks(gst_app::AppSinkCallbacks::builder().build());
        Ok(())
    })?;
    result
}

const STARTUP_MESSAGES: &[gst::MessageType] = &[gst::MessageType::Error, gst::MessageType::Eos];

fn wait_for_first_sample(
    bus: &gst::Bus,
    first_sample: &mpsc::Receiver<gst::Sample>,
    deadline: Instant,
    timeout: Duration,
) -> Result<gst::Sample> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let poll_time =
            gst::ClockTime::from_nseconds(remaining.min(STARTUP_POLL).as_nanos() as u64);
        if let Some(message) = bus.timed_pop_filtered(poll_time, STARTUP_MESSAGES) {
            return Err(startup_failure(&message));
        }
        match first_sample.try_recv() {
            Ok(sample) => return Ok(sample),
            Err(mpsc::TryRecvError::Disconnected) => {
                bail!("first-sample callback closed without an encoded sample")
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if remaining.is_zero() {
            bail!("no encoded sample arrived within {timeout:?}");
        }
    }
}

fn startup_failure(message: &gst::Message) -> anyhow::Error {
    match message.view() {
        gst::MessageView::Error(error) => anyhow!(describe_pipeline_error(error)),
        _ => anyhow!("pipeline ended before startup completed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates() -> Vec<Encoder> {
        use crate::encode::Kind;
        [
            ("nvh264enc", Kind::Nvenc),
            ("mfh264enc", Kind::MediaFoundation),
            ("x264enc", Kind::X264),
            ("openh264enc", Kind::OpenH264),
        ]
        .map(|(factory, kind)| Encoder {
            kind,
            hevc: false,
            factory: factory.to_string(),
        })
        .to_vec()
    }

    fn pipeline_with_sink(source: &str) -> (gst::Pipeline, gst_app::AppSink) {
        gst::init().unwrap();
        let pipeline = gst::parse::launch(&format!(
            "{source} ! appsink name=sink sync=false max-buffers=1 drop=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = pipeline.by_name("sink").unwrap().downcast().unwrap();
        (pipeline, sink)
    }

    #[test]
    fn fallback_waits_for_a_sample_and_stops_a_failed_pipeline() {
        let mut attempted = Vec::new();
        let (backend, (pipeline, sink, startup_sample)) =
            try_h264_encoders(candidates(), |backend| {
                let backend = backend.factory.as_str();
                attempted.push(backend.to_owned());
                let source = if backend == "nvh264enc" {
                    "fakesrc is-live=true ! identity error-after=1"
                } else {
                    "fakesrc is-live=true"
                };
                let (pipeline, sink) = pipeline_with_sink(source);
                let first_sample = start_pipeline(
                    &pipeline,
                    &sink,
                    ENCODER_START_TIMEOUT,
                    &Startup::new(),
                    backend,
                )
                .inspect_err(|error| {
                    assert_eq!(pipeline.current_state(), gst::State::Null);
                    assert!(error.to_string().contains("pipeline error from"));
                })?;
                Ok((pipeline, sink, first_sample))
            })
            .unwrap();
        assert_eq!(attempted, ["nvh264enc", "mfh264enc"]);
        assert_eq!(backend, "mfh264enc");
        assert!(startup_sample.buffer().is_some());
        let first = sink.try_pull_sample(gst::ClockTime::from_seconds(1));
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(first.is_some());
    }

    #[test]
    fn a_pipeline_with_no_sample_expires() {
        let (pipeline, sink) = pipeline_with_sink("appsrc is-live=true");
        let result = start_pipeline(
            &pipeline,
            &sink,
            Duration::from_millis(50),
            &Startup::new(),
            "test",
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("no encoded sample"));
        assert_eq!(pipeline.current_state(), gst::State::Null);
    }

    #[test]
    fn no_sample_releases_the_first_pipeline_before_fallback() {
        let startup = Startup::new();
        let mut previous = None::<gst::glib::WeakRef<gst::Pipeline>>;
        let mut attempts = Vec::new();
        let (backend, (built, sample)) = try_h264_encoders(candidates(), |backend| {
            let backend = backend.factory.as_str();
            attempts.push(backend.to_owned());
            let silent = backend == "nvh264enc";
            let timeout = if silent {
                Duration::from_millis(50)
            } else {
                ENCODER_START_TIMEOUT
            };
            start_candidate(&startup, backend, timeout, || {
                if let Some(first) = previous.take() {
                    assert!(first.upgrade().is_none(), "failed pipeline still retained");
                }
                let source = if silent {
                    "appsrc is-live=true"
                } else {
                    "fakesrc is-live=true"
                };
                let (pipeline, sink) = pipeline_with_sink(source);
                previous = Some(pipeline.downgrade());
                Ok((pipeline, sink, Default::default(), ()))
            })
        })
        .unwrap();
        built.0.set_state(gst::State::Null).unwrap();
        assert_eq!(attempts, ["nvh264enc", "mfh264enc"]);
        assert_eq!(backend, "mfh264enc");
        assert!(sample.buffer().is_some());
    }

    #[test]
    fn closed_callback_channel_is_an_immediate_failure() {
        gst::init().unwrap();
        let bus = gst::Bus::new();
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(sender);
        let result = wait_for_first_sample(&bus, &receiver, Instant::now(), Duration::ZERO);
        assert!(result.unwrap_err().to_string().contains("callback closed"));
    }

    #[test]
    fn exhausted_candidates_keep_each_startup_failure_in_order() {
        let error =
            try_h264_encoders::<()>(candidates(), |encoder| match encoder.factory.as_str() {
                "nvh264enc" => bail!("no sample"),
                "mfh264enc" => bail!("cannot link"),
                _ => bail!("cannot play"),
            })
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("nvh264enc: no sample; mfh264enc: cannot link; x264enc: cannot play"));
    }
}
