//! Sway: a new display through its own commands, its picture through
//! wlr-screencopy, and input through a virtual pointer and keyboard
//! (`input::wlroots`). No driver, no permission and no question. Hyprland takes
//! other commands and is left to the screen-sharing portal.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer::prelude::*;
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use super::mutter::Remote;
use crate::gnome::{Placement, SharedPlacement};

/// The compositor answers at once, or not at all.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// A still screen sends nothing: the last picture goes again, so that a device
/// that just connected gets one.
const REPEAT_AFTER: Duration = Duration::from_millis(100);
/// This many failed copies in a row, and the display is gone.
const GIVE_UP_AFTER: u32 = 30;

/// A new display with its picture and input. It goes when this is dropped.
pub(crate) struct Screen {
    pub remote: Remote,
    /// The display went away while we showed it.
    pub ended: Arc<AtomicBool>,
    pub placement: SharedPlacement,
    size: (u32, u32),
    fps: u32,
    /// Taken by the thread that copies the pictures.
    grabber: Mutex<Option<Grabber>>,
    _display: Display,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Screen").field("size", &self.size).finish_non_exhaustive()
    }
}

/// The command socket of the Sway that runs here.
fn sway_socket() -> Option<PathBuf> {
    std::env::var_os("SWAYSOCK").filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn remove_display(socket: &Path, name: &str) -> Result<()> {
    sway(socket, &format!("output {name} unplug"))
}

/// One request over Sway's IPC socket, and its answer.
fn ask(socket: &Path, kind: u32, payload: &str) -> Result<String> {
    let mut stream = UnixStream::connect(socket).context("cannot reach Sway")?;
    stream.set_read_timeout(Some(ANSWER_WITHIN))?;
    let mut message = b"i3-ipc".to_vec();
    message.extend((payload.len() as u32).to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(payload.bytes());
    stream.write_all(&message)?;
    let mut header = [0u8; 14];
    stream.read_exact(&mut header).context("Sway does not answer")?;
    let length = u32::from_ne_bytes(header[6..10].try_into().unwrap_or_default());
    // The list of displays names every mode of every screen.
    let mut reply = vec![0; length.min(1 << 22) as usize];
    stream.read_exact(&mut reply)?;
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

fn sway(socket: &Path, command: &str) -> Result<()> {
    // 0: run a command.
    let reply = ask(socket, 0, command)?;
    if !accepted(&reply) {
        bail!("Sway refused \"{command}\": {reply}");
    }
    Ok(())
}

/// The names of the displays, also of those that no program can show yet.
fn displays(socket: &Path) -> Result<Vec<String>> {
    // 3: the list of outputs.
    let reply = ask(socket, 3, "")?;
    let outputs: Vec<serde_json::Value> =
        serde_json::from_str(&reply).context("Sway's list of displays cannot be read")?;
    Ok(outputs.iter().filter_map(|output| Some(output["name"].as_str()?.to_string())).collect())
}

/// Sway answers with `[{"success": true}]`, one for each command.
fn accepted(reply: &str) -> bool {
    let reply: String = reply.chars().filter(|c| !c.is_whitespace()).collect();
    reply.contains("\"success\":true") && !reply.contains("\"success\":false")
}

/// A display that we added, remembered in a file so that the next start can
/// remove it after a crash.
struct Display {
    socket: PathBuf,
    name: String,
    memory: Option<PathBuf>,
}

impl Drop for Display {
    fn drop(&mut self) {
        if let Err(err) = remove_display(&self.socket, &self.name) {
            eprintln!("[wbeam] cannot remove the display {}: {err:#}", self.name);
        } else if let Some(memory) = &self.memory {
            let _ = std::fs::remove_file(memory);
        }
    }
}

fn memory_file(display_id: u32) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(dir.join(format!("wbeam-wlroots-output-{display_id}")))
}

/// The display of a streamer that did not remove it: only one that was added to
/// this very Sway, as names start afresh with it.
fn leftover<'a>(memory: &'a str, instance: &str, there: &[String]) -> Option<&'a str> {
    let (added_to, name) = memory.trim().split_once('\n')?;
    (added_to == instance && there.iter().any(|other| other == name)).then_some(name)
}

#[derive(Default)]
struct State {
    outputs: Vec<Output>,
    frame: Frame,
}

struct Output {
    proxy: WlOutput,
    global: u32,
    name: String,
}

/// What the compositor said about the picture that is being copied.
#[derive(Default)]
struct Frame {
    /// Its pixels, width, height and bytes in a row.
    offered: Option<(wl_shm::Format, u32, u32, u32)>,
    all_offered: bool,
    upside_down: bool,
    ready: bool,
    failed: bool,
}

impl State {
    fn add_output(&mut self, registry: &WlRegistry, global: u32, version: u32, qh: &QueueHandle<Self>) {
        // Version 4 brings the name.
        let proxy: WlOutput = registry.bind(global, version.min(4), qh, global);
        self.outputs.push(Output { proxy, global, name: String::new() });
    }
}

struct Grabber {
    queue: EventQueue<State>,
    state: State,
    shm: WlShm,
    manager: ZwlrScreencopyManagerV1,
    output: WlOutput,
}

/// Adds a display of `size` for the device with number `display_id`, which
/// enlarges by `scale`.
pub(crate) fn start(display_id: u32, size: (u32, u32), fps: u32, scale: Option<f64>) -> Result<Screen> {
    let socket = sway_socket().context("A new display this way needs Sway.")?;
    // Its path tells one start of Sway from the next.
    let instance = socket.display().to_string();
    let connection = Connection::connect_to_env().context("cannot reach the desktop")?;
    let (globals, mut queue): (GlobalList, EventQueue<State>) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
    let manager: ZwlrScreencopyManagerV1 = globals
        .bind(&qh, 2..=3, ())
        .context("the desktop does not let programs copy the screen")?;
    let mut state = State::default();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            state.add_output(globals.registry(), global.name, global.version, &qh);
        }
    }
    queue.roundtrip(&mut state)?;

    let memory = memory_file(display_id);
    let remembered = memory.as_ref().and_then(|file| std::fs::read_to_string(file).ok());
    let there = displays(&socket)?;
    if let Some(name) = remembered.as_deref().and_then(|text| leftover(text, &instance, &there)) {
        println!("[wbeam] removing the display {name} of an earlier run");
        remove_display(&socket, name)?;
    }

    // Sway does not say which display it added, so one streamer at a time asks.
    let lock = crate::capture::lock_new_displays();
    let before = displays(&socket)?;
    sway(&socket, "create_output")?;
    let name = displays(&socket)?
        .into_iter()
        .find(|name| !before.contains(name))
        .context("the desktop did not add a display")?;
    drop(lock);
    if let Some(file) = &memory {
        if let Err(err) = std::fs::write(file, format!("{instance}\n{name}\n")) {
            eprintln!("[wbeam] a crash would leave the display {name} behind: {err}");
        }
    }
    // From here on the display is removed again, also when the rest fails.
    let display = Display { socket, name, memory };
    let (name, (width, height), scale) = (&display.name, size, scale.unwrap_or(1.0));
    sway(&display.socket, &format!("output {name} mode --custom {width}x{height}@{fps}Hz scale {scale}"))?;
    let deadline = Instant::now() + ANSWER_WITHIN;
    let output = loop {
        // Once for the new output, once more for its name.
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;
        if let Some(output) = state.outputs.iter().find(|output| output.name == display.name) {
            break output.proxy.clone();
        }
        if Instant::now() >= deadline {
            bail!("the desktop does not show the new display");
        }
        thread::sleep(Duration::from_millis(50));
    };

    let (remote, calls) = Remote::channel();
    crate::input::wlroots::start(&display.name, size, scale, calls).context("cannot add input")?;
    let placement = SharedPlacement::default();
    *placement.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Placement {
        corner: Some((65_400, 65_400)),
        from: (0.0, 0.0),
        to: (1.0, 1.0),
        pixels: size,
        size: (f64::from(size.0), f64::from(size.1)),
        turn: 0,
    });
    println!("[wbeam] the desktop added the display {}", display.name);
    let grabber = Grabber { queue, state, shm, manager, output };
    Ok(Screen {
        remote,
        ended: Arc::default(),
        placement,
        size,
        fps,
        grabber: Mutex::new(Some(grabber)),
        _display: display,
    })
}

/// The source of the pipeline, fed by a thread of its own. `name` is what the
/// rest of the streamer knows the source of a display by that can change size.
pub(crate) fn build_source(screen: &Screen, name: &str) -> Result<gst::Element> {
    let source = gst::ElementFactory::make("appsrc")
        .name(name)
        .build()
        .context("appsrc missing — install gstreamer1-plugins-base")?;
    let appsrc = source
        .clone()
        .dynamic_cast::<gst_app::AppSrc>()
        .map_err(|_| anyhow::anyhow!("appsrc cast failed"))?;
    appsrc.set_is_live(true);
    appsrc.set_format(gst::Format::Time);
    appsrc.set_do_timestamp(true);
    appsrc.set_block(false);
    // About one frame, so that nothing piles up.
    appsrc.set_max_bytes(u64::from(screen.size.0) * u64::from(screen.size.1) * 4);
    let caps = caps("BGRx", screen.size, screen.fps);
    appsrc.set_caps(Some(&caps));

    let grabber = screen
        .grabber
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .context("the display has a source already")?;
    let (ended, fps) = (Arc::clone(&screen.ended), screen.fps);
    thread::Builder::new()
        .name("wbeam-wlroots".into())
        .spawn(move || {
            if let Err(err) = copy_pictures(grabber, &appsrc, fps) {
                eprintln!("[wbeam] the screen can no longer be copied: {err:#}");
                ended.store(true, Ordering::Release);
            }
        })
        .context("cannot start a thread for the screen copy")?;
    Ok(source)
}

fn caps(format: &str, (width, height): (u32, u32), fps: u32) -> gst::Caps {
    gst::Caps::builder("video/x-raw")
        .field("format", format)
        .field("width", width as i32)
        .field("height", height as i32)
        .field("framerate", gst::Fraction::new(fps as i32, 1))
        .build()
}

/// Memory that the compositor copies the picture into.
struct Shared {
    buffer: WlBuffer,
    file: File,
    shape: (wl_shm::Format, u32, u32, u32),
}

impl Shared {
    fn new(shm: &WlShm, shape: (wl_shm::Format, u32, u32, u32), qh: &QueueHandle<State>) -> Result<Self> {
        let (format, width, height, stride) = shape;
        let length = stride as usize * height as usize;
        // Safety: the name is a constant string.
        let fd = unsafe { libc::memfd_create(c"wbeam-screen".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("cannot get memory for the picture");
        }
        // Safety: a fresh descriptor that nothing else owns.
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(length as u64)?;
        let pool: WlShmPool = shm.create_pool(file.as_fd(), length as i32, qh, ());
        let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, qh, ());
        pool.destroy();
        Ok(Self { buffer, file, shape })
    }

    /// The picture as rows without gaps, the top one first.
    fn read(&self, upside_down: bool) -> Result<gst::Buffer> {
        let (_, width, height, stride) = self.shape;
        let (row, stride, height) = (width as usize * 4, stride as usize, height as usize);
        let length = stride * height;
        // Safety: the file is `length` bytes, and the compositor is done with it
        // until the next copy is asked for.
        let mapped = unsafe {
            libc::mmap(std::ptr::null_mut(), length, libc::PROT_READ, libc::MAP_SHARED, self.file.as_raw_fd(), 0)
        };
        if mapped == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()).context("cannot read the picture");
        }
        // Safety: as above, for as long as the mapping.
        let pixels = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), length) };
        let mut buffer = gst::Buffer::with_size(row * height)?;
        {
            let buffer = buffer.get_mut().context("a new buffer is shared")?;
            let mut map = buffer.map_writable()?;
            for (number, into) in map.as_mut_slice().chunks_exact_mut(row).enumerate() {
                let from = if upside_down { height - 1 - number } else { number };
                into.copy_from_slice(&pixels[from * stride..][..row]);
            }
        }
        // Safety: the mapping from above, which nothing refers to any more.
        unsafe { libc::munmap(mapped, length) };
        Ok(buffer)
    }
}

/// What GStreamer calls the pixels that the compositor offers.
fn pixel_format(format: wl_shm::Format) -> Option<&'static str> {
    match format {
        wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => Some("BGRx"),
        wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => Some("RGBx"),
        _ => None,
    }
}

/// Copies pictures until the pipeline takes no more. The first one is complete,
/// each later one is asked for when something changes.
fn copy_pictures(mut grabber: Grabber, appsrc: &gst_app::AppSrc, fps: u32) -> Result<()> {
    let qh = grabber.queue.handle();
    let version = grabber.manager.version();
    let mut shared: Option<Shared> = None;
    let mut last: Option<gst::Buffer> = None;
    let mut failures = 0;
    // A pipeline refuses pictures before it plays and when it closes.
    let mut taken = false;
    let mut closed = |picture| {
        let refused = appsrc.push_buffer(picture).is_err();
        let closing = refused && taken;
        taken |= !refused;
        closing
    };
    loop {
        grabber.state.frame = Frame::default();
        // 1: with the pointer in the picture.
        let frame = grabber.manager.capture_output(1, &grabber.output, &qh, ());
        let deadline = Instant::now() + ANSWER_WITHIN;
        loop {
            let said = &grabber.state.frame;
            // From version 3 the compositor says when it has named all kinds.
            if said.failed || (said.offered.is_some() && (version < 3 || said.all_offered)) {
                break;
            }
            if Instant::now() >= deadline {
                bail!("the desktop does not answer");
            }
            wait(&mut grabber.queue, &mut grabber.state, REPEAT_AFTER)?;
        }
        if let Some(shape) = grabber.state.frame.offered.filter(|_| !grabber.state.frame.failed) {
            if shared.as_ref().is_none_or(|shared| shared.shape != shape) {
                let format = pixel_format(shape.0)
                    .with_context(|| format!("the screen has pixels of the kind {:?}", shape.0))?;
                appsrc.set_caps(Some(&caps(format, (shape.1, shape.2), fps)));
                if let Some(old) = shared.take() {
                    old.buffer.destroy();
                }
                shared = Some(Shared::new(&grabber.shm, shape, &qh)?);
                last = None;
            }
            let into = shared.as_ref().context("no memory for the picture")?;
            match last {
                None => frame.copy(&into.buffer),
                Some(_) => frame.copy_with_damage(&into.buffer),
            }
            let mut repeated = Instant::now();
            while !grabber.state.frame.ready && !grabber.state.frame.failed {
                wait(&mut grabber.queue, &mut grabber.state, REPEAT_AFTER)?;
                if repeated.elapsed() >= REPEAT_AFTER {
                    repeated = Instant::now();
                    // A copy of the description only, not of the pixels.
                    if let Some(picture) = last.as_ref().filter(|_| !grabber.state.frame.ready) {
                        if closed(picture.copy()) {
                            return Ok(());
                        }
                    }
                }
            }
        }
        frame.destroy();
        if grabber.state.frame.failed || !grabber.state.frame.ready {
            failures += 1;
            if failures >= GIVE_UP_AFTER {
                bail!("the display is gone");
            }
            thread::sleep(REPEAT_AFTER);
            continue;
        }
        failures = 0;
        let picture = shared.as_ref().context("no memory for the picture")?;
        let picture = picture.read(grabber.state.frame.upside_down)?;
        last = Some(picture.clone());
        if closed(picture) {
            return Ok(());
        }
    }
}

/// Handles what the compositor sends within `limit`.
pub(crate) fn wait<S>(queue: &mut EventQueue<S>, state: &mut S, limit: Duration) -> Result<()> {
    if queue.dispatch_pending(state)? > 0 {
        return Ok(());
    }
    queue.flush()?;
    if let Some(events) = queue.prepare_read() {
        let mut fd = libc::pollfd {
            fd: events.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let limit = i32::try_from(limit.as_millis()).unwrap_or(i32::MAX);
        // Safety: one descriptor, which is borrowed for the call.
        if unsafe { libc::poll(&mut fd, 1, limit) } > 0 {
            events.read()?;
        }
    }
    queue.dispatch_pending(state)?;
    Ok(())
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &GlobalListContents,
        _: &Connection, qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.retain(|output| output.global != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self, _: &WlOutput, event: wl_output::Event, global: &u32, _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(output) = state.outputs.iter_mut().find(|output| output.global == *global) {
                output.name = name;
            }
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self, _: &ZwlrScreencopyFrameV1, event: zwlr_screencopy_frame_v1::Event, _: &(),
        _: &Connection, _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Event, Flags};
        match event {
            Event::Buffer { format: WEnum::Value(format), width, height, stride } => {
                state.frame.offered = Some((format, width, height, stride));
            }
            Event::BufferDone => state.frame.all_offered = true,
            Event::Flags { flags: WEnum::Value(flags) } => {
                state.frame.upside_down = flags.contains(Flags::YInvert);
            }
            Event::Ready { .. } => state.frame.ready = true,
            Event::Failed => state.frame.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ZwlrScreencopyManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_display_that_we_left_behind_is_removed() {
        let there = ["HEADLESS-1".to_string(), "HEADLESS-2".to_string()];
        let memory = "/run/sway-ipc.1.sock\nHEADLESS-2\n";
        assert_eq!(leftover(memory, "/run/sway-ipc.1.sock", &there), Some("HEADLESS-2"));
        // After Sway started again the name can be somebody else's.
        assert_eq!(leftover(memory, "/run/sway-ipc.9.sock", &there), None);
        assert_eq!(leftover(memory, "/run/sway-ipc.1.sock", &there[..1]), None);
        assert_eq!(leftover("", "/run/sway-ipc.1.sock", &there), None);
    }

    #[test]
    fn a_refused_sway_command_is_noticed() {
        assert!(accepted("[ { \"success\": true } ]"));
        assert!(!accepted("[{\"success\":true},{\"success\":false,\"error\":\"no\"}]"));
        assert!(!accepted("[]"));
    }
}
