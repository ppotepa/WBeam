mod capture;
mod cli;
mod encode;
mod gnome;
mod input;
mod packetize;
mod pipeline;
mod sound;
mod transport;

use std::cell::RefCell;
use std::net::SocketAddr;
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

use capture::{prepare_capture, GnomeView, PipeWireStream, PreparedCapture, Remote, Source};
use cli::{resolve_profile, Args, CaptureBackend, ResolvedConfig};
use encode::pick_encoder;
use gnome::SharedPlacement;
use input::{Picture, TouchInput, Viewed};
use pipeline::{make_pipeline, on_first_encoded_frame};
use transport::{hello_mode_bits, spawn_sender, HELLO_AUDIO, HELLO_CODEC_HEVC, HELLO_TOUCH};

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

/// GNOME's own session and where its display is, for as long as we run.
struct Cast {
    remote: Remote,
    ended: Arc<AtomicBool>,
    placement: SharedPlacement,
    mirror: bool,
}

/// Follows the display of GNOME's session. A new one stays where the user put
/// it, and becomes the main screen when the user wants that.
fn follow_cast(port: u16, cfg: &ResolvedConfig, capture: &mut PreparedCapture) -> Option<Cast> {
    let PreparedCapture::Wayland(PipeWireStream { source: Source::Gnome(cast), .. }) = capture else {
        return None;
    };
    let session = input::session::read(port);
    let touch = session.as_ref().is_some_and(|session| session.key.is_some() && session.touch);
    let mirror = matches!(cast.view, GnomeView::Mirror(_));
    let (target, main_screen, memory) = match &mut cast.view {
        GnomeView::NewDisplay { before, lock } => {
            let target = gnome::Target::New {
                before: std::mem::take(before),
                size: (cfg.width, cfg.height),
                lock: lock.take(),
            };
            let main_screen = session
                .filter(|session| session.main_screen)
                .map(|session| forget_main_screen(port, session));
            (target, main_screen, gnome::memory_file(cfg.display_id))
        }
        GnomeView::Mirror(monitor) => (gnome::Target::Known(monitor.clone()), None, None),
    };
    let remote = cast.remote.clone();
    let found: Option<Box<dyn FnOnce(gnome::Placement) + Send>> = if touch {
        Some(Box::new(move |placement| input::warm_up(&remote, placement, mirror)))
    } else {
        None
    };
    let placement = gnome::follow(gnome::Follow { target, main_screen, memory, found });
    Some(Cast { remote: cast.remote.clone(), ended: Arc::clone(&cast.ended), placement, mirror })
}

/// Called when the user moves the top bar back.
fn forget_main_screen(port: u16, session: input::session::Session) -> Box<dyn FnMut() + Send> {
    Box::new(move || {
        if let Err(err) = input::session::forget_main_screen(port, &session) {
            eprintln!("[wbeam-display] a restart will make it the main screen again: {err}");
        }
    })
}

/// A missing permission or an unknown desktop must not cost the picture.
async fn start_touch(
    address: SocketAddr, cfg: &ResolvedConfig, capture: &PreparedCapture, cast: Option<&Cast>,
    viewed: &Viewed,
) -> Option<TouchInput> {
    let session = input::session::read(address.port())?;
    if let Some(cast) = cast {
        // Also without the right to control: the app's size arrives this way.
        session.key.as_ref()?;
        let size = (cfg.width, cfg.height);
        let picture = match cast.mirror {
            true => Picture::Mirrored { scaled_to: Some(size) },
            false => Picture::Whole,
        };
        let placement = Arc::clone(&cast.placement);
        let viewed = Arc::clone(viewed);
        let port = address.port();
        return Some(TouchInput::through_gnome(port, size, picture, &cast.remote, placement, viewed));
    }
    let extends = cfg.capture_backend == CaptureBackend::Evdi;
    let main_screen = session.main_screen && extends;
    let touch = session.key.is_some() && session.touch;
    if !touch && !main_screen {
        return None;
    }
    if let Err(err) = gnome::check().await {
        eprintln!("[wbeam-input] touch and the main screen need the GNOME desktop for now: {err:#}");
        return None;
    }
    let monitor = if extends {
        gnome::Monitor::ours(cfg.display_id)
    } else {
        match shared_monitor(capture).await {
            Ok(monitor) => monitor,
            Err(err) => {
                eprintln!("[wbeam-input] touch is off: {err:#}");
                return None;
            }
        }
    };
    let placement = gnome::follow(gnome::Follow {
        target: gnome::Target::Known(monitor.clone()),
        main_screen: main_screen.then(|| forget_main_screen(address.port(), session)),
        memory: None,
        found: None,
    });
    if !touch {
        return None;
    }
    let size = (cfg.width, cfg.height);
    let picture = if extends {
        Picture::Whole
    } else {
        Picture::Mirrored { scaled_to: (!cfg.skip_videoscale).then_some(size) }
    };
    TouchInput::start(address.port(), size, picture, cfg.display_id, &monitor, placement)
        .inspect_err(|err| eprintln!("[wbeam-input] touch is off: {err:#}"))
        .ok()
}

/// The screen that the user picked in the desktop's sharing window.
async fn shared_monitor(capture: &PreparedCapture) -> Result<gnome::Monitor> {
    let PreparedCapture::Wayland(PipeWireStream { source: Source::Portal { position, .. }, .. }) =
        capture
    else {
        anyhow::bail!("this picture does not show a display");
    };
    let position = position.context("the desktop does not say which screen it shares")?;
    gnome::monitor_at(position).await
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
    // Fail before capture consent/setup if the socket is unavailable.
    let listener = transport::listen(args.port)
        .with_context(|| format!("bind video listener at 127.0.0.1:{}", args.port))?;
    let listen_address = listener.local_addr()?;
    gst::init()?;

    let cfg = resolve_profile(&args)?;
    println!(
        "[wbeam] preset=default mode={:?} capture={:?} wayland_source={:?} size={}x{} fps={} bitrate={}kbps encoder={} cursor={} skip_videoscale={}",
        cfg.stream_mode,
        cfg.capture_backend,
        cfg.wayland_source_type,
        cfg.width,
        cfg.height,
        cfg.fps,
        cfg.bitrate_kbps,
        cfg.encoder,
        args.cursor_mode,
        cfg.skip_videoscale
    );
    // Before capture, which may ask the user to pick a screen.
    let encoder = pick_encoder(&cfg.encoder, cfg.width, cfg.height, cfg.fps, cfg.bitrate_kbps, &cfg.nv_preset)?;
    let mut capture = prepare_capture(&cfg).await?;
    capture.announce_startup();
    let cast = follow_cast(listen_address.port(), &cfg, &mut capture);

    let (pipeline, appsink, fps_counter, control) = make_pipeline(&capture, &cfg, &encoder, args.framed)?;
    control.listen_stdin();

    let bus = pipeline.bus().context("pipeline bus")?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let codec_bits = if encoder.hevc { HELLO_CODEC_HEVC } else { 0x00 };
    let viewed = Viewed::default();
    let touch = start_touch(listen_address, &cfg, &capture, cast.as_ref(), &viewed).await;
    // Without the right to control there is still a reader for the app's size.
    let allowed = input::session::read(listen_address.port()).is_some_and(|session| session.touch);
    let touch_bit = if touch.is_some() && allowed { HELLO_TOUCH } else { 0 };
    // Without a key any program could listen in, so sound needs one.
    sound::repair();
    let shared = input::session::read(listen_address.port()).filter(|session| session.key.is_some());
    let sound = shared.as_ref().and_then(|session| {
        let name = args.device_name.as_deref();
        sound::start(cfg.display_id, name, session.audio, control.link())
    });
    let sound_bit = if sound.is_some() { HELLO_AUDIO } else { 0 };
    let codec_flags = codec_bits | hello_mode_bits(cfg.stream_mode) | touch_bit | sound_bit;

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
        touch,
        control.link(),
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
    // The daemon stops us with a signal, and the default sound output has to
    // come back. It waits only a moment before it kills.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let main_loop = main_loop.clone();
        glib::unix_signal_add_local(signal, move || {
            main_loop.quit();
            glib::ControlFlow::Continue
        });
    }
    main_loop.run();

    drop(sound);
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
