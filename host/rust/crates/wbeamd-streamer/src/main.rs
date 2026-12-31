#[cfg(target_os = "linux")]
mod capture;
#[cfg(windows)]
#[path = "capture/windows.rs"]
mod capture;
mod cli;
#[cfg(target_os = "linux")]
mod clipboard;
mod encode;
#[cfg(target_os = "linux")]
mod gnome;
#[cfg(target_os = "linux")]
mod input;
#[cfg(windows)]
mod input {
    pub(crate) mod session;
    pub(crate) mod wire;
    mod windows;
    pub(crate) use windows::TouchInput;
}
mod packetize;
mod pipeline;
#[cfg(target_os = "linux")]
mod sound;
mod transport;

use std::cell::RefCell;
use std::net::SocketAddr;
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
use std::process::ExitCode;
#[cfg(target_os = "linux")]
use std::process::Command;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[cfg(target_os = "linux")]
use std::sync::mpsc;
#[cfg(target_os = "linux")]
use std::thread;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use gst::glib;
use gst::prelude::*;
use gstreamer as gst;

use capture::{prepare_capture, PreparedCapture};
#[cfg(target_os = "linux")]
use capture::{GnomeView, PipeWireStream, Remote, Source, NEW_DISPLAY_SIZE};
use cli::{resolve_profile, Args, ResolvedConfig};
#[cfg(target_os = "linux")]
use cli::CaptureBackend;
use encode::pick_encoder;
#[cfg(target_os = "linux")]
use gnome::SharedPlacement;
use input::TouchInput;
#[cfg(target_os = "linux")]
use input::{PenScreen, Picture, Viewed};
use pipeline::{make_pipeline, on_first_encoded_frame, read_service};
#[cfg(target_os = "linux")]
use pipeline::watch_pipewire;
use transport::{hello_mode_bits, spawn_sender, HELLO_CODEC_HEVC};
#[cfg(target_os = "linux")]
use transport::{HELLO_AUDIO, HELLO_CLIPBOARD, HELLO_TOUCH};

/// A new display of GNOME shows its first frame at once, or never.
#[cfg(target_os = "linux")]
const FIRST_FRAME_WITHIN: Duration = Duration::from_secs(5);
/// The size that a restart takes over, see `parse_view`.
#[cfg(target_os = "linux")]
const NEW_VIEW: &str = "WBEAM_VIEW";
/// Set for the second try, so that there is no third.
#[cfg(target_os = "linux")]
const SECOND_TRY: &str = "WBEAM_SECOND_TRY";
/// Time for GNOME to set the mode of a new display.
#[cfg(target_os = "linux")]
const NEW_MODE_SETTLES: Duration = Duration::from_secs(1);
/// A turn of the device reports several sizes; only the last counts.
#[cfg(target_os = "linux")]
const VIEW_SETTLES: Duration = Duration::from_millis(400);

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

/// The desktop's own session and where its display is, for as long as we run.
#[cfg(target_os = "linux")]
struct Cast {
    remote: Remote,
    ended: Arc<AtomicBool>,
    placement: SharedPlacement,
    mirror: bool,
    kde: bool,
    /// Where a pen with pressure belongs.
    pen: Option<PenScreen>,
}

/// Follows the display of GNOME's session. A new one stays where the user put
/// it, and becomes the main screen when the user wants that.
#[cfg(target_os = "linux")]
fn follow_cast(port: u16, cfg: &ResolvedConfig, capture: &mut PreparedCapture) -> Option<Cast> {
    // Sway is followed like KDE: a new size starts anew.
    if let PreparedCapture::Wlroots(screen) = capture {
        let (remote, ended) = (screen.remote.clone(), Arc::clone(&screen.ended));
        let placement = Arc::clone(&screen.placement);
        return Some(Cast { remote, ended, placement, mirror: false, kde: true, pen: None });
    }
    let PreparedCapture::Wayland(PipeWireStream { source, .. }) = capture else {
        return None;
    };
    let cast = match source {
        Source::Gnome(cast) => cast,
        // KDE follows its display itself, and its input needs no warm-up.
        Source::Kde(kde) => {
            let (remote, ended) = (kde.remote.clone(), Arc::clone(&kde.ended));
            let (placement, mirror) = (Arc::clone(&kde.placement), kde.mirror);
            let pen = Some(PenScreen::Kde(kde.screen.clone()));
            return Some(Cast { remote, ended, placement, mirror, kde: true, pen });
        }
        Source::Portal { .. } => return None,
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
    let (display, shown) = mpsc::channel();
    let remote = cast.remote.clone();
    let found: Option<Box<dyn FnOnce(gnome::Placement, &gnome::Monitor) + Send>> = if touch {
        Some(Box::new(move |placement, monitor| {
            input::warm_up(&remote, placement, mirror);
            let _ = display.send(monitor.clone());
        }))
    } else {
        None
    };
    let scale = cfg.scale;
    let placement = gnome::follow(gnome::Follow { target, main_screen, memory, scale, found });
    let (remote, ended) = (cast.remote.clone(), Arc::clone(&cast.ended));
    let pen = Some(PenScreen::Gnome(shown));
    Some(Cast { remote, ended, placement, mirror, kde: false, pen })
}

/// Called when the user moves the top bar back.
#[cfg(target_os = "linux")]
fn forget_main_screen(port: u16, session: input::session::Session) -> Box<dyn FnMut() + Send> {
    Box::new(move || {
        if let Err(err) = input::session::forget_main_screen(port, &session) {
            eprintln!("[wbeam-display] a restart will make it the main screen again: {err}");
        }
    })
}

/// A missing permission or an unknown desktop must not cost the picture.
#[cfg(target_os = "linux")]
async fn start_touch(
    address: SocketAddr, cfg: &ResolvedConfig, capture: &PreparedCapture, cast: Option<&mut Cast>,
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
        let (remote, display_id, pen) = (&cast.remote, cfg.display_id, cast.pen.take());
        let input = TouchInput::through_session(
            port, size, picture, remote, placement, viewed, display_id, pen,
        );
        return Some(input);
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
        scale: None,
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
#[cfg(target_os = "linux")]
async fn shared_monitor(capture: &PreparedCapture) -> Result<gnome::Monitor> {
    let PreparedCapture::Wayland(PipeWireStream { source: Source::Portal { position, .. }, .. }) =
        capture
    else {
        anyhow::bail!("this picture does not show a display");
    };
    let position = position.context("the desktop does not say which screen it shares")?;
    gnome::monitor_at(position).await
}

#[cfg(windows)]
fn start_touch(
    address: SocketAddr, cfg: &ResolvedConfig, capture: &PreparedCapture,
) -> Option<TouchInput> {
    let PreparedCapture::Windows(monitor) = capture else {
        return None;
    };
    if !address.ip().is_loopback() {
        return None;
    }
    let scaled_to = (!cfg.skip_videoscale).then_some((cfg.width, cfg.height));
    TouchInput::start(address.port(), *monitor, scaled_to)
        .inspect_err(|err| eprintln!("[wbeam-input] touch is off: {err:#}"))
        .ok()
        .flatten()
}

#[cfg(windows)]
fn windows_encoder(cfg: &ResolvedConfig) -> Result<encode::Encoder> {
    pick_encoder(&cfg.encoder, cfg.width, cfg.height, cfg.fps, cfg.bitrate_kbps, &cfg.nv_preset)
}

#[cfg(windows)]
fn probe_windows(args: &Args) -> Result<()> {
    gst::init()?;
    let cfg = resolve_profile(args)?;
    let capture = prepare_capture(&cfg);
    let encoder = if cfg.encoder == "h264" {
        pipeline::windows::probe_h264(&capture, &cfg, args.framed)?
    } else {
        let encoder = windows_encoder(&cfg)?;
        let _ = make_pipeline(&capture, &cfg, &encoder, args.framed)?;
        encoder.factory
    };
    println!(
        "WBEAM_EVENT:{{\"event\":\"windows_capabilities\",\"capture_backend\":\"windows\",\"encoder\":\"{encoder}\"}}"
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let err = match run().await {
        #[cfg(target_os = "linux")]
        Ok(None) => return ExitCode::SUCCESS,
        #[cfg(windows)]
        Ok(_) => return ExitCode::SUCCESS,
        // Everything is put back, as at any end, and KWin removes the display as
        // our connection closes. The app connects to the new start.
        #[cfg(target_os = "linux")]
        Ok(Some(view)) => {
            let failed = start_again(|command| _ = command.env(NEW_VIEW, view).env_remove(SECOND_TRY));
            anyhow::Error::new(failed).context("cannot change the size of the display")
        }
        Err(err) => err,
    };
    eprintln!("{}", describe_exit(&err));
    ExitCode::FAILURE
}

/// The new view to start again with, if KDE's display has to change its size.
async fn run() -> Result<Option<String>> {
    let args = Args::parse();
    #[cfg(windows)]
    if args.probe_windows {
        probe_windows(&args)?;
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    if args.probe_kde {
        println!("kde={}", if capture::kde_available() { "yes" } else { "no" });
        return Ok(None);
    }
    // Fail before capture consent/setup if the socket is unavailable.
    let listener = transport::listen(args.port)
        .with_context(|| format!("bind video listener at 127.0.0.1:{}", args.port))?;
    let listen_address = listener.local_addr()?;
    // A service that dies takes its streamer along: the signal with which it
    // stops one itself, so sound and display are put back the same way.
    #[cfg(target_os = "linux")]
    let service = read_service(std::io::BufReader::new(std::io::stdin()), || {
        // SAFETY: a signal to this very process.
        unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
    });
    #[cfg(windows)]
    let service_gone = Arc::new(AtomicBool::new(false));
    #[cfg(windows)]
    let service = {
        let gone = Arc::clone(&service_gone);
        read_service(std::io::BufReader::new(std::io::stdin()), move || gone.store(true, Ordering::Release))
    };
    #[cfg(windows)]
    let startup = pipeline::windows::Startup::new();
    #[cfg(windows)]
    startup.measure("auto", "gst-init", || Ok(gst::init()?))?;
    #[cfg(target_os = "linux")]
    gst::init()?;

    #[cfg(target_os = "linux")]
    let (cfg, asked, view, capture, mut cast, flows, built) = {
        let mut cfg = resolve_profile(&args)?;
        // The size of the start, also after a restart for another size.
        let asked = (cfg.width, cfg.height);
        let view = std::env::var(NEW_VIEW).ok().and_then(|value| parse_view(&value));
        if let Some(((width, height), _)) = view {
            (cfg.width, cfg.height) = (width, height);
            println!("[wbeam] picture size now {width}x{height}");
        }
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
        let mut capture = prepare_capture(&cfg, args.monitor.as_deref(), args.device_name.as_deref()).await?;
        capture.announce_startup();
        let cast = follow_cast(listen_address.port(), &cfg, &mut capture);
        let flows = Arc::new(AtomicBool::new(false));
        if cast.is_some() {
            expect_a_picture(Arc::clone(&flows));
        }

        let built = make_pipeline(&capture, &cfg, &encoder, args.framed)?;
        (cfg, asked, view, capture, cast, flows, built)
    };
    #[cfg(windows)]
    let (cfg, capture, built, startup_sample) = {
        let cfg = resolve_profile(&args)?;
        let capture = prepare_capture(&cfg);
        capture.announce_startup();
        let (built, sample) = if cfg.encoder == "h264" {
            let (built, sample) = pipeline::windows::start_h264(&startup, &capture, &cfg, args.framed)?;
            (built, Some(sample))
        } else {
            let encoder = windows_encoder(&cfg)?;
            (make_pipeline(&capture, &cfg, &encoder, args.framed)?, None)
        };
        (cfg, capture, built, sample)
    };
    let (pipeline, appsink, fps_counter, control) = built;
    control.listen(service);

    let bus = pipeline.bus().context("pipeline bus")?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let codec_bits = if cfg.encoder == "h265" { HELLO_CODEC_HEVC } else { 0x00 };
    #[cfg(target_os = "linux")]
    let (viewed, touch, sound, codec_flags) = {
        let viewed = Viewed::default();
        let touch = start_touch(listen_address, &cfg, &capture, cast.as_mut(), &viewed).await;
        // Without the right to control there is still a reader for the app's size.
        let allowed = input::session::read(listen_address.port()).is_some_and(|session| session.touch);
        let touch_bit = if touch.is_some() && allowed { HELLO_TOUCH } else { 0 };
        // Without a key any program could listen in, so sound needs one.
        sound::repair();
        let shared = input::session::read(listen_address.port()).filter(|session| session.key.is_some());
        let sound = shared.as_ref().and_then(|session| {
            let name = args.device_name.as_deref();
            let key = session.key.as_deref().filter(|_| session.audio);
            sound::start(cfg.display_id, name, key, control.link())
        });
        let sound_bit = if sound.is_some() { HELLO_AUDIO } else { 0 };
        let shares_clipboard = shared.as_ref().is_some_and(|session| session.clipboard)
            && clipboard::start(&control.link());
        let clipboard_bit = if shares_clipboard { HELLO_CLIPBOARD } else { 0 };
        let codec_flags =
            codec_bits | hello_mode_bits(cfg.stream_mode) | touch_bit | sound_bit | clipboard_bit;
        (viewed, touch, sound, codec_flags)
    };
    #[cfg(windows)]
    let touch = start_touch(listen_address, &cfg, &capture);
    #[cfg(windows)]
    let codec_flags = codec_bits | hello_mode_bits(cfg.stream_mode);

    // The daemon and the client treat this as "video flows", so it waits for
    // the first frame that went through capture and encoder.
    let announcement = capture.streaming_announcement(listen_address);
    #[cfg(windows)]
    let already_playing = startup_sample.is_some();
    #[cfg(target_os = "linux")]
    let already_playing = false;
    #[cfg(target_os = "linux")]
    let first_frame = Arc::clone(&flows);
    if already_playing {
        println!("{announcement}");
    } else {
        on_first_encoded_frame(&appsink, move || {
            #[cfg(target_os = "linux")]
            first_frame.store(true, Ordering::Release);
            println!("{announcement}");
        });
    }

    let sender_handle = spawn_sender(
        appsink,
        listener,
        cfg.clone(),
        stop_flag.clone(),
        fps_counter,
        codec_flags,
        touch,
        control.link(),
        |port| input::session::read(port).and_then(|session| session.key),
        #[cfg(windows)]
        startup_sample,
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

    if !already_playing {
        if let Err(err) = pipeline.set_state(gst::State::Playing) {
            // The element that refused explains why on the bus.
            let reason = bus.pop_filtered(&[gst::MessageType::Error]).and_then(|msg| {
                match msg.view() {
                    gst::MessageView::Error(error) => Some(describe_pipeline_error(error)),
                    _ => None,
                }
            });
            stop_flag.store(true, Ordering::Release);
            let _ = sender_handle.join();
            let _ = pipeline.set_state(gst::State::Null);
            anyhow::bail!(reason.unwrap_or_else(|| err.to_string()));
        }
    }
    // The daemon stops us with a signal, and the default sound output has to
    // come back. It waits only a moment before it kills.
    #[cfg(target_os = "linux")]
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let main_loop = main_loop.clone();
        glib::unix_signal_add_local(signal, move || {
            main_loop.quit();
            glib::ControlFlow::Continue
        });
    }

    // GNOME's own session needs watching: the size of the app, and whether the
    // user ended the sharing.
    let again = Rc::new(RefCell::new(None::<String>));
    #[cfg(target_os = "linux")]
    let timer = cast.as_ref().map(|cast| {
        let flows = Arc::clone(&flows);
        let mut resize = Resize::new(&cfg, &pipeline, control.sizes(), viewed, cast, flows);
        resize.allowed = asked;
        resize.share = view.map(|(_, share)| share);
        let ended = Arc::clone(&cast.ended);
        let (main_loop, failure) = (main_loop.clone(), Rc::clone(&failure));
        let again = Rc::clone(&again);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if let Some(view) = resize.follow_view() {
                *again.borrow_mut() = Some(view);
                main_loop.quit();
            }
            if ended.load(Ordering::Acquire) {
                *failure.borrow_mut() =
                    Some("The desktop stopped sharing the screen. Start again to continue.".into());
                main_loop.quit();
            }
            glib::ControlFlow::Continue
        })
    });
    #[cfg(windows)]
    let timer = {
        let main_loop = main_loop.clone();
        Some(glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            if service_gone.load(Ordering::Acquire) {
                main_loop.quit();
            }
            glib::ControlFlow::Continue
        }))
    };
    #[cfg(target_os = "linux")]
    let pipewire_gone =
        matches!(capture, PreparedCapture::Wayland(_)).then(|| watch_pipewire(&main_loop));
    main_loop.run();
    #[cfg(target_os = "linux")]
    if pipewire_gone.is_some_and(|gone| gone.load(Ordering::Acquire)) {
        *failure.borrow_mut() = Some(
            "PipeWire was restarted and the picture ended with it. Start again if it does not \
             come back by itself."
                .into(),
        );
    }
    if let Some(timer) = timer {
        timer.remove();
    }

    // Sway keeps a display until told, and the daemon kills us after a moment.
    #[cfg(target_os = "linux")]
    if matches!(capture, PreparedCapture::Wlroots(_)) {
        drop(capture);
    }
    #[cfg(target_os = "linux")]
    drop(sound);
    stop_flag.store(true, Ordering::Release);
    let _ = sender_handle.join();
    pipeline.set_state(gst::State::Null)?;

    if let Some(reason) = failure.take() {
        anyhow::bail!(reason);
    }
    let again = again.take();
    if again.is_none() {
        println!("[wbeam] streamer exit");
    }
    Ok(again)
}

/// "WIDTHxHEIGHT SHARE", as `Resize` leaves it for the next start.
#[cfg(target_os = "linux")]
fn parse_view(value: &str) -> Option<((u32, u32), f64)> {
    let (size, share) = value.split_once(' ')?;
    let (width, height) = size.split_once('x')?;
    Some(((width.parse().ok()?, height.parse().ok()?), share.parse().ok()?))
}

/// A desktop's session can be made and still give no picture, and GStreamer then
/// waits for ever. Only a fresh process gets out of that.
#[cfg(target_os = "linux")]
fn expect_a_picture(flows: Arc<AtomicBool>) {
    thread::spawn(move || {
        thread::sleep(FIRST_FRAME_WITHIN);
        if flows.load(Ordering::Acquire) {
            return;
        }
        let failure = if std::env::var_os(SECOND_TRY).is_none() {
            eprintln!("[wbeam] the desktop delivers no picture yet; asking for it once more");
            let again = start_again(|command| _ = command.env(SECOND_TRY, "1"));
            anyhow::Error::new(again).context("start the stream again")
        } else {
            anyhow::anyhow!(
                "The desktop delivers no picture. Check that PipeWire and WirePlumber run, \
                 then start again."
            )
        };
        eprintln!("{}", describe_exit(&failure));
        std::process::exit(1);
    });
}

/// Starts this program again in its place. Returns only when that fails.
#[cfg(target_os = "linux")]
fn start_again(change: impl FnOnce(&mut Command)) -> std::io::Error {
    let mut command = match std::env::current_exe() {
        Ok(program) => Command::new(program),
        Err(err) => return err,
    };
    command.args(std::env::args_os().skip(1));
    change(&mut command);
    command.exec()
}

/// Changes the size of the desktop's new display, and of the picture, to what the
/// app can show, after a turn or a change of its window.
#[cfg(target_os = "linux")]
struct Resize {
    /// The largest that the start asked for.
    allowed: (u32, u32),
    now: (u32, u32),
    /// Of the app's view, such as when the user chose a smaller picture.
    share: Option<f64>,
    source: Option<gst::Element>,
    /// KDE's display keeps its size, so another one needs a new start.
    restart: bool,
    encoder: mpsc::Sender<(u32, u32)>,
    viewed: Viewed,
    fps: u32,
    flows: Arc<AtomicBool>,
    /// When to lift the limit of the frame rate again.
    lift: Option<Instant>,
    lifted: bool,
}

#[cfg(target_os = "linux")]
impl Resize {
    fn new(
        cfg: &ResolvedConfig, pipeline: &gst::Pipeline, encoder: mpsc::Sender<(u32, u32)>,
        viewed: Viewed, cast: &Cast, flows: Arc<AtomicBool>,
    ) -> Self {
        let now = (cfg.width, cfg.height);
        // A mirrored screen keeps its size.
        let source = pipeline.by_name(NEW_DISPLAY_SIZE).filter(|_| !cast.mirror);
        Self {
            allowed: now,
            now,
            share: None,
            source,
            restart: cast.kde,
            encoder,
            viewed,
            fps: cfg.fps,
            flows,
            lift: None,
            // KDE's frames are thinned here instead.
            lifted: cast.kde,
        }
    }

    /// GNOME gives a new display the refresh rate of the first limit, and then
    /// drops every frame that comes a moment early. The higher limit that
    /// follows keeps the refresh rate and lets all frames through.
    fn lift_rate_limit(&mut self) {
        if self.lifted || !self.flows.load(Ordering::Acquire) {
            return;
        }
        let at = *self.lift.get_or_insert_with(|| Instant::now() + NEW_MODE_SETTLES);
        if Instant::now() >= at {
            self.ask(self.now, self.fps * 2);
            self.lifted = true;
        }
    }

    fn ask(&self, (width, height): (u32, u32), rate: u32) {
        let Some(source) = &self.source else {
            return;
        };
        let mut caps = source.property::<gst::Caps>("caps");
        if let Some(wanted) = caps.make_mut().structure_mut(0) {
            wanted.set("width", width as i32);
            wanted.set("height", height as i32);
            wanted.set("max-framerate", gst::Fraction::new(rate as i32, 1));
        }
        source.set_property("caps", caps);
    }

    /// Returns the view to start again with, where the size needs a new start.
    fn follow_view(&mut self) -> Option<String> {
        self.source.as_ref()?;
        self.lift_rate_limit();
        let settled = self
            .viewed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take_if(|(_, at)| at.elapsed() >= VIEW_SETTLES);
        let (view, _) = settled?;
        let long = |(width, height): (u32, u32)| f64::from(width.max(height).max(1));
        let share = *self.share.get_or_insert_with(|| (long(self.allowed) / long(view)).min(1.0));
        let size = picture_size(self.allowed, share, view, self.now)?;
        if self.restart {
            return Some(format!("{}x{} {share}", size.0, size.1));
        }
        // The new size gets the display's own refresh rate, then the higher limit.
        self.ask(size, self.fps);
        (self.lift, self.lifted) = (None, false);
        let _ = self.encoder.send(size);
        self.now = size;
        None
    }
}

/// None while the picture `now` fits the view well enough.
#[cfg(target_os = "linux")]
fn picture_size(
    allowed: (u32, u32), share: f64, view: (u32, u32), now: (u32, u32),
) -> Option<(u32, u32)> {
    let wanted = (f64::from(view.0) * share, f64::from(view.1) * share);
    let longest = f64::from(allowed.0.max(allowed.1));
    let down = (longest / wanted.0.max(wanted.1)).min(1.0);
    // The encoders need even sides.
    let even = |side: f64| (side * down).round() as u32 & !1;
    let size = (even(wanted.0), even(wanted.1));
    let close = |new: u32, old: u32| new.abs_diff(old) * 100 < old * 3;
    let too_small = size.0.min(size.1) < 200;
    (!too_small && !(close(size.0, now.0) && close(size.1, now.1))).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_picture_turns_with_the_device_and_keeps_the_chosen_scale() {
        let full = (2000, 1200);
        let size = |view| picture_size(full, 1.0, view, full);
        assert_eq!(size((1200, 2000)), Some((1200, 2000)), "turned");
        assert_eq!(size((2000, 1104)), Some((2000, 1104)), "system bars came");
        assert_eq!(size((2000, 1180)), None, "hardly differs");
        assert_eq!(size((2560, 1601)), Some((2000, 1250)), "never larger than asked for");
        assert_eq!(size((100, 1200)), None, "no room for a display");
        // Three quarters were chosen.
        let chosen = picture_size((1500, 900), 0.75, (1200, 2000), (1500, 900));
        assert_eq!(chosen, Some((900, 1500)));
    }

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
