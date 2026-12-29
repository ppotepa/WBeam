mod capture;
mod cli;
mod encode;
mod packetize;
mod pipeline;
mod transport;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use anyhow::{Context, Result};
use clap::Parser;
use gst::glib;
use gst::prelude::*;
use gstreamer as gst;

use capture::prepare_capture;
use cli::{resolve_profile, Args};
use encode::{backend_is_hevc, is_png, pick_encoder};
use pipeline::{make_pipeline, on_first_encoded_frame};
use transport::{hello_mode_bits, spawn_sender, HELLO_CODEC_HEVC, HELLO_CODEC_PNG};

/// One line that names the failing element, for the daemon's `last_error`.
fn describe_pipeline_error(error: &gst::message::Error) -> String {
    let source = error
        .src()
        .map(|src| src.name().to_string())
        .unwrap_or_else(|| "pipeline".to_string());
    let debug = error.debug().unwrap_or_default();
    let detail = debug.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("pipeline error from {source}: {} ({detail})", error.error())
}

/// The daemon shows what follows `Error: ` in this one line to the user.
fn describe_exit(err: &anyhow::Error) -> String {
    let causes = format!("{err:#}");
    let causes = causes.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("Error: {causes}")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{}", describe_exit(&err));
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args = Args::parse();
    let stream_bind_env = std::env::var("WBEAM_STREAM_BIND_ADDR").ok();
    let stream_allow_env = std::env::var("WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM").ok();
    let listen_address = transport::bind::resolve_bind_address(
        args.port,
        args.stream_bind_address,
        args.allow_unauthenticated_lan_stream,
        stream_bind_env.as_deref(),
        stream_allow_env.as_deref(),
    ).map_err(anyhow::Error::msg)?;
    // Fail before capture consent/setup if the policy or socket is unavailable.
    let listener = transport::bind::bind_listener(listen_address)
        .with_context(|| format!("bind video listener at {listen_address}"))?;
    gst::init()?;

    let cfg = resolve_profile(&args)?;
    println!(
        "[wbeam] preset=default mode={:?} capture={:?} wayland_source={:?} size={}x{} fps={} bitrate={}kbps encoder={} cursor={} skip_videoscale={} benchmark_game={}",
        cfg.stream_mode,
        cfg.capture_backend,
        cfg.wayland_source_type,
        cfg.width,
        cfg.height,
        cfg.fps,
        cfg.bitrate_kbps,
        cfg.encoder,
        args.cursor_mode,
        cfg.skip_videoscale,
        cfg.benchmark_game
    );
    // Before capture, which may ask the user to pick a screen.
    let selected_encoder = pick_encoder(&cfg.encoder)?;
    let capture = prepare_capture(&cfg).await?;
    capture.announce_startup();

    let (pipeline, appsink, fps_counter) =
        make_pipeline(&capture, &cfg, &args.debug_dir, args.debug_fps, args.framed)?;

    let bus = pipeline.bus().context("pipeline bus")?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let codec_bits = if is_png(&cfg.encoder) {
        HELLO_CODEC_PNG
    } else if backend_is_hevc(selected_encoder) {
        HELLO_CODEC_HEVC
    } else {
        0x00
    };
    let codec_flags = codec_bits | hello_mode_bits(cfg.stream_mode);

    // The daemon and the client treat this as "video flows", so it waits for
    // the first frame that went through capture and encoder.
    let announcement = capture.streaming_announcement(listen_address);
    on_first_encoded_frame(&appsink, move || println!("{announcement}"));

    let sender_handle = spawn_sender(
        appsink,
        listener,
        cfg.fps,
        cfg.clone(),
        cfg.stream_mode,
        stop_flag.clone(),
        fps_counter,
        codec_flags,
    );

    let main_loop = glib::MainLoop::new(None, false);
    let main_loop_clone = main_loop.clone();
    let failure = Rc::new(RefCell::new(None::<String>));
    let failure_slot = failure.clone();
    let _watch = bus.add_watch_local(move |_bus, msg: &gst::Message| {
        use gst::MessageView;
        match msg.view() {
            MessageView::Eos(..) => {
                println!("[gst] EOS received, stopping");
                main_loop_clone.quit();
                glib::ControlFlow::Break
            }
            MessageView::Error(err) => {
                *failure_slot.borrow_mut() = Some(describe_pipeline_error(err));
                main_loop_clone.quit();
                glib::ControlFlow::Break
            }
            _ => glib::ControlFlow::Continue,
        }
    })?;

    if args.debug_fps > 0 {
        println!(
            "[wbeam] Debug frames: {} ({} fps, max 300 files)",
            args.debug_dir, args.debug_fps
        );
    }

    if let Err(err) = pipeline.set_state(gst::State::Playing) {
        // The element that refused explains why on the bus.
        let reason = bus.pop_filtered(&[gst::MessageType::Error]).and_then(|msg| {
            match msg.view() {
                gst::MessageView::Error(error) => Some(describe_pipeline_error(error)),
                _ => None,
            }
        });
        let _ = pipeline.set_state(gst::State::Null);
        anyhow::bail!(reason.unwrap_or_else(|| err.to_string()));
    }
    main_loop.run();

    stop_flag.store(true, Ordering::Release);
    let _ = sender_handle.join();
    pipeline.set_state(gst::State::Null)?;

    if let Some(reason) = failure.take() {
        anyhow::bail!(reason);
    }
    println!("[wbeam] streamer exit");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_line_holds_the_whole_reason() {
        let err = anyhow::anyhow!("Address already in use\n  (os error 98)")
            .context("bind video listener at 127.0.0.1:5000");
        assert_eq!(
            describe_exit(&err),
            "Error: bind video listener at 127.0.0.1:5000: Address already in use (os error 98)"
        );
    }
}
