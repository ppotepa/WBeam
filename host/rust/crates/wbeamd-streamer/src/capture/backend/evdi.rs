/// EVDI direct-capture backend.
///
/// Bypasses the Wayland compositor / PipeWire stack entirely by attaching to
/// the kernel's EVDI (Extensible Virtual Display Interface) DRM device.  The
/// compositor renders into the EVDI framebuffer as if it were a real physical
/// monitor; we receive frame-update callbacks at the kernel level — no portal,
/// no IPC, no 60 Hz compositor cap.
///
/// Prerequisites (one-time setup):
///   sudo modprobe evdi initial_device_count=4
/// or run:
///   scripts/set-capture-mode.sh evdi
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{ptr, thread};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::cli::ResolvedConfig;

use super::evdi_ffi as ffi;

// ─── Constants ─────────────────────────────────────────────────────────────

/// EVDI outputs XRGB8888 (4 bytes per pixel, X=padding).
const BYTES_PER_PIXEL: usize = 4;

/// Maximum dirty rectangles EVDI reports per frame.
const MAX_RECTS: usize = 16;
/// If the screen stayed static for this long, mark the first returning frame
/// as DISCONT so downstream can request an IDR on wake-up.
const WAKE_DISCONT_THRESHOLD_MS: u128 = 120;
/// Repeat the last frame this often while the screen is static. The Android
/// client reconnects after 5 s without a frame, and a client that went away is
/// only noticed by writing to it.
const IDLE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
/// Right after a change the last frame is repeated faster: the first one may
/// have been squeezed into the bitrate limit, and the repeats sharpen it.
const SETTLE_TIME: Duration = Duration::from_millis(500);
const SETTLE_INTERVAL: Duration = Duration::from_millis(50);
/// The driver keeps the dirty rectangles of the previous run. If the display is
/// now smaller, they lie outside the new picture: the driver refuses the first
/// grab and forgets all damage with it, including what the compositor just drew.
/// A static screen is never drawn again. Once the driver stayed quiet for this
/// long after a refusal, only a new connection makes the compositor draw.
const REFUSED_GRAB_QUIET: Duration = Duration::from_millis(250);
/// Reconnect after this long without a first frame, whatever the cause.
const FIRST_FRAME_LIMIT: Duration = Duration::from_secs(3);
/// Reconnects per run. A display that is still blank then has another problem.
const MAX_FIRST_FRAME_RECONNECTS: u32 = 2;
/// The compositor has to notice that the display is gone, or it keeps its
/// output as it is and draws nothing.
const UNPLUG_PAUSE: Duration = Duration::from_millis(500);
/// The desktop may set the mode more than once when a display appears.
const MODE_SETTLE_TIME: Duration = Duration::from_millis(1500);
/// A desktop that did not switch the display on by now ignores it.
const MODE_LIMIT: Duration = Duration::from_secs(4);

// ─── Dynamic EDID generation ────────────────────────────────────────────────

/// The timing descriptor counts the pixel clock in 16 bits of 10 kHz.
const MAX_PIXEL_CLOCK_HZ: u64 = 0xFFFF * 10_000;

struct Timing {
    h_blank: u32,
    v_blank: u32,
    h_sync_offset: u32,
    /// Lower than asked for when no pixel clock is high enough.
    fps: u32,
}

fn timing(width: u32, height: u32, fps: u32) -> Timing {
    let fastest = |h_blank: u32, v_blank: u32| {
        (MAX_PIXEL_CLOCK_HZ / u64::from((width + h_blank) * (height + v_blank))) as u32
    };
    // Typical blanking for a flat-panel display. GNOME remembers display
    // layouts by EDID, so every mode that fits this way keeps it.
    let typical = Timing {
        h_blank: if width > 1920 { 280 } else { 160 },
        v_blank: if height > 1080 { 60 } else { 45 },
        h_sync_offset: 48,
        fps,
    };
    if fps <= fastest(typical.h_blank, typical.v_blank) {
        return typical;
    }
    // A virtual display has no beam to fly back, so little blanking is enough.
    let (h_blank, v_blank) = (80, 23);
    Timing {
        h_blank,
        v_blank,
        h_sync_offset: 8,
        fps: fps.min(fastest(h_blank, v_blank)),
    }
}

/// Build a minimal 128-byte EDID block advertising `width`×`height` @ `fps` Hz.
/// The EDID is a base block only (no extensions) with a single Detailed Timing
/// Descriptor.  This is enough for EVDI to expose the desired mode to the
/// compositor.
fn generate_edid(width: i32, height: i32, fps: i32, serial: u32, dpi: u32) -> [u8; 128] {
    let mut edid = [0u8; 128];
    // 12 bits in the timing descriptor.
    let millimetres = |pixels: i32| (pixels as u32 * 254 / (dpi * 10)).clamp(1, 4095);

    // Fixed header
    edid[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);

    // Manufacturer ID "WAM" (W=0x17, A=0x01, M=0x0D → 0x5C 0x2D)
    edid[8] = 0x5C;
    edid[9] = 0x2D;
    // Product code
    edid[10] = 0x01;
    edid[11] = 0x00;
    // Serial
    edid[12..16].copy_from_slice(&serial.to_le_bytes());
    // Week / Year of manufacture (week 1, 2025)
    edid[16] = 0x01;
    edid[17] = 35; // 2025 - 1990
    // EDID version 1.3
    edid[18] = 0x01;
    edid[19] = 0x03;
    // Digital input, 8 bits per color
    edid[20] = 0x80;
    // Screen size cm
    edid[21] = (millimetres(width) / 10).clamp(1, 255) as u8;
    edid[22] = (millimetres(height) / 10).clamp(1, 255) as u8;
    // Gamma 2.2
    edid[23] = 120; // (gamma * 100) - 100
    // Feature support: RGB color, preferred timing in DTD1
    edid[24] = 0x0A;

    // Chromaticity (sRGB defaults, compact)
    edid[25..35].copy_from_slice(&[
        0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54,
    ]);

    // Established timings — none
    edid[35] = 0x00;
    edid[36] = 0x00;
    edid[37] = 0x00;

    // Standard timings — unused (0x0101 = not used)
    for i in (38..54).step_by(2) {
        edid[i] = 0x01;
        edid[i + 1] = 0x01;
    }

    // ── Detailed Timing Descriptor (18 bytes at offset 54) ──────────────
    let w = width as u32;
    let h = height as u32;
    let Timing {
        h_blank,
        v_blank,
        h_sync_offset,
        fps: f,
    } = timing(w, h, fps as u32);

    let h_total = w + h_blank;
    let v_total = h + v_blank;
    let pixel_clock_khz = h_total * v_total * f / 1000;
    let pixel_clock_10k = pixel_clock_khz / 10;

    // Sync pulse / porch (reasonable defaults)
    let h_sync_width: u32 = 32;
    let v_sync_offset: u32 = 3;
    let v_sync_width: u32 = 5;

    let dtd = &mut edid[54..72];
    dtd[0] = (pixel_clock_10k & 0xFF) as u8;
    dtd[1] = ((pixel_clock_10k >> 8) & 0xFF) as u8;
    dtd[2] = (w & 0xFF) as u8;
    dtd[3] = (h_blank & 0xFF) as u8;
    dtd[4] = (((w >> 8) & 0x0F) << 4 | ((h_blank >> 8) & 0x0F)) as u8;
    dtd[5] = (h & 0xFF) as u8;
    dtd[6] = (v_blank & 0xFF) as u8;
    dtd[7] = (((h >> 8) & 0x0F) << 4 | ((v_blank >> 8) & 0x0F)) as u8;
    dtd[8] = (h_sync_offset & 0xFF) as u8;
    dtd[9] = (h_sync_width & 0xFF) as u8;
    dtd[10] = ((v_sync_offset & 0x0F) << 4 | (v_sync_width & 0x0F)) as u8;
    dtd[11] = (((h_sync_offset >> 8) & 0x03) << 6
        | ((h_sync_width >> 8) & 0x03) << 4
        | ((v_sync_offset >> 4) & 0x03) << 2
        | ((v_sync_width >> 4) & 0x03)) as u8;
    // Physical image size mm
    let h_mm = millimetres(width);
    let v_mm = millimetres(height);
    dtd[12] = (h_mm & 0xFF) as u8;
    dtd[13] = (v_mm & 0xFF) as u8;
    dtd[14] = (((h_mm >> 8) & 0x0F) << 4 | ((v_mm >> 8) & 0x0F)) as u8;
    dtd[15] = 0; // border pixels H
    dtd[16] = 0; // border pixels V
    dtd[17] = 0x18; // non-interlaced, digital separate sync

    // ── Descriptor 2: Monitor name "WayBeam" ────────────────────────────
    let name_desc = &mut edid[72..90];
    name_desc[0] = 0x00;
    name_desc[1] = 0x00;
    name_desc[2] = 0x00;
    name_desc[3] = 0xFC; // tag: monitor name
    name_desc[4] = 0x00;
    let name_bytes = b"WayBeam\n";
    name_desc[5..5 + name_bytes.len()].copy_from_slice(name_bytes);
    for b in &mut name_desc[5 + name_bytes.len()..18] {
        *b = 0x20; // pad with spaces
    }

    // ── Descriptor 3: Monitor range limits ──────────────────────────────
    let range_desc = &mut edid[90..108];
    range_desc[0] = 0x00;
    range_desc[1] = 0x00;
    range_desc[2] = 0x00;
    range_desc[3] = 0xFD; // tag: range limits
    range_desc[4] = 0x00;
    let byte = |value: u32| u8::try_from(value).unwrap_or(u8::MAX);
    range_desc[5] = 50;  // min V Hz
    range_desc[6] = fps.clamp(60, 120) as u8; // max V Hz
    range_desc[7] = 30;  // min H kHz
    range_desc[8] = byte(pixel_clock_khz / h_total + 5).max(70); // max H kHz
    range_desc[9] = byte(pixel_clock_10k / 1000 + 1).max(15); // max pixel clock / 10 MHz
    range_desc[10] = 0x00; // GTF
    for b in &mut range_desc[11..18] {
        *b = 0x0A;
    }

    // ── Descriptor 4: Dummy ─────────────────────────────────────────────
    let dummy = &mut edid[108..126];
    dummy[0] = 0x00;
    dummy[1] = 0x00;
    dummy[2] = 0x00;
    dummy[3] = 0x10; // tag: dummy
    dummy[4] = 0x00;
    for b in &mut dummy[5..18] {
        *b = 0x00;
    }

    // Extension count
    edid[126] = 0;

    // Checksum: make all 128 bytes sum to 0 mod 256
    let sum: u32 = edid[0..127].iter().map(|&b| b as u32).sum();
    edid[127] = (256 - (sum % 256)) as u8;

    edid
}

// ─── The connected virtual display ──────────────────────────────────────────

struct VirtualDisplay {
    handle: *mut c_void,
    edid: [u8; 128],
    width: i32,
    height: i32,
    fps: u32,
}

// The handle moves to the capture thread, which is then its only user.
unsafe impl Send for VirtualDisplay {}

impl VirtualDisplay {
    /// Plug the display in. Cursor events stay off: the compositor draws the
    /// cursor into the picture.
    fn connect(&self) {
        unsafe {
            ffi::evdi_connect2(
                self.handle,
                self.edid.as_ptr(),
                self.edid.len() as u32,
                (self.width * self.height) as u32,
                (self.width * self.height * self.fps as i32) as u32,
            );
            ffi::evdi_enable_cursor_events(self.handle, false);
        }
    }

    /// Gives the desktop time to set a mode. False if it left the display off,
    /// see `desktop_can_take` for one reason.
    fn is_taken_by_the_desktop(&self, device_idx: i32) -> bool {
        let fd = unsafe { ffi::evdi_get_event_ready(self.handle) };
        let mut ctx = ffi::EvdiEventContext {
            dpms_handler: None,
            mode_changed_handler: Some(on_mode_changed),
            update_ready_handler: None,
            crtc_state_handler: None,
            cursor_set_handler: None,
            cursor_move_handler: None,
            ddcci_data_handler: None,
            user_data: ptr::null_mut(),
        };
        let connected_at = Instant::now();
        loop {
            let mut pollfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut pollfd, 1, 100) } > 0 {
                unsafe { ffi::evdi_handle_events(self.handle, &mut ctx) };
            }
            let waited = connected_at.elapsed();
            let taken = has_connector(device_idx, "enabled", "enabled");
            if (taken && waited >= MODE_SETTLE_TIME) || waited >= MODE_LIMIT {
                return taken;
            }
        }
    }

    fn close(self) {
        unsafe {
            ffi::evdi_disconnect(self.handle);
            ffi::evdi_close(self.handle);
        }
    }

    fn reconnect(&self) {
        unsafe { ffi::evdi_disconnect(self.handle) };
        thread::sleep(UNPLUG_PAUSE);
        self.connect();
    }
}

// ─── C callbacks ────────────────────────────────────────────────────────────

/// The update request for our only buffer. The driver writes a kernel warning
/// for every request it gets while the previous one is still open.
#[derive(Debug, Default, PartialEq, Eq)]
struct UpdateRequest {
    pending: bool,
    ready: bool,
}

/// `user_data` is null or the `UpdateRequest` of the capture loop.
unsafe extern "C" fn on_update_ready(_buf_id: i32, user_data: *mut c_void) {
    // The loop grabs the pixels right after evdi_handle_events returns.
    if let Some(request) = user_data.cast::<UpdateRequest>().as_mut() {
        request.pending = false;
        request.ready = true;
    }
}

unsafe extern "C" fn on_mode_changed(_mode: ffi::EvdiMode, user_data: *mut c_void) {
    // The size is fixed at the start; only ask for updates again.
    if let Some(request) = user_data.cast::<UpdateRequest>().as_mut() {
        request.pending = false;
    }
}

// ─── Device discovery ───────────────────────────────────────────────────────

/// Lock file path used to coordinate EVDI device allocation across streamer
/// processes.  Each streamer holds an exclusive (LOCK_EX | LOCK_NB) flock on
/// its claimed device file so concurrent streamers skip already-taken indices.
fn evdi_lock_path(idx: i32) -> String {
    format!("/tmp/wbeam-evdi-{idx}.lock")
}

/// Try to acquire an exclusive, non-blocking flock.  Returns the open File on
/// success (caller must keep it alive for the duration of capture).
fn try_evdi_lock(idx: i32) -> Option<std::fs::File> {
    try_lock(Path::new(&evdi_lock_path(idx)))
}

/// The file belongs to whoever streamed first, and everybody has to be able to
/// lock it. Reading is enough for that, and fs.protected_regular forbids
/// O_CREAT on another user's file in /tmp.
fn try_lock(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::PermissionsExt;
    let open = || std::fs::File::open(path);
    let file = open().or_else(|_| {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            // Whatever the umask of its creator.
            Ok(file) => file.set_permissions(std::fs::Permissions::from_mode(0o644)).map(|()| file),
            // Another streamer was quicker.
            Err(_) => open(),
        }
    })
    .ok()?;
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(&file);
    let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Some(file)
    } else {
        None
    }
}

/// Where the kernel lists the graphics devices.
const DRM_CLASS: &str = "/sys/class/drm";

/// Verify that `idx` is genuinely an EVDI device (not a GPU or phantom index).
/// Without libevdi, which has no part in it.
fn is_confirmed_evdi(classes: &Path, idx: i32) -> bool {
    std::fs::read_link(classes.join(format!("card{idx}/device/driver")))
        .is_ok_and(|driver| driver.file_name().is_some_and(|name| name == "evdi"))
}

/// Whether a connector of /dev/dri/card{idx} has this value in sysfs. Its name
/// varies by kernel version (DVI-I-N, Virtual-N, ...).
fn has_connector(idx: i32, attribute: &str, value: &str) -> bool {
    let prefix = format!("card{idx}-");
    let Ok(connectors) = std::fs::read_dir(DRM_CLASS) else {
        return false;
    };
    connectors
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|entry| std::fs::read_to_string(entry.path().join(attribute)).ok())
        .any(|found| found.trim() == value)
}

fn has_a_display(idx: i32) -> bool {
    has_connector(idx, "status", "connected")
}

/// Whether the desktop controls the device or can take control of it.
///
/// Whoever opens a device first controls it until they close it. GNOME 49 closes
/// the displays that it doesn't use, and without a graphics card its own dialog
/// for screen sharing then opens the first one. When a display is connected
/// there, GNOME fails to take it back and ignores that device until the next
/// login. Other desktops are not known to let go of a device.
fn desktop_can_take(idx: i32) -> bool {
    is_free_to_control(idx) || gnome_shell_has_open(&format!("/dev/dri/card{idx}")).unwrap_or(true)
}

fn is_free_to_control(idx: i32) -> bool {
    const SET_MASTER: libc::c_ulong = 0x641e;
    const DROP_MASTER: libc::c_ulong = 0x641f;
    let Ok(device) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/dri/card{idx}"))
    else {
        return false;
    };
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(&device);
    unsafe { libc::ioctl(fd, SET_MASTER as _) == 0 && libc::ioctl(fd, DROP_MASTER as _) == 0 }
}

/// None without a GNOME Shell of this user.
fn gnome_shell_has_open(path: &str) -> Option<bool> {
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .map(|process| process.path())
        .filter(|process| {
            std::fs::read_to_string(process.join("comm")).is_ok_and(|name| name.trim() == "gnome-shell")
        })
        .filter_map(|process| std::fs::read_dir(process.join("fd")).ok())
        .map(|files| {
            files
                .flatten()
                .any(|file| std::fs::read_link(file.path()).is_ok_and(|target| target.as_os_str() == path))
        })
        .reduce(|a, b| a || b)
}

/// The desktop remembers a display by its connector as well, so always the same
/// device if possible.
fn preferred(devices: &[i32], can_take: impl Fn(i32) -> bool) -> Option<i32> {
    devices.iter().copied().find(|idx| can_take(*idx)).or(devices.first().copied())
}

/// Claim a device that is EVDI, that no other WayBeam streamer has locked and
/// that shows no display of another program.
fn claim_evdi(refused: &[i32]) -> Option<(i32, std::fs::File)> {
    let deadline = Instant::now() + UNPLUG_PAUSE;
    loop {
        // Only a look: another streamer may be starting at the same time.
        let unlocked: Vec<i32> = (0..16)
            .filter(|idx| !refused.contains(idx))
            .filter(|idx| is_confirmed_evdi(Path::new(DRM_CLASS), *idx) && try_evdi_lock(*idx).is_some())
            .collect();
        let late = Instant::now() >= deadline;
        // Our own display of a moment ago is listed until the desktop looks again.
        let lingers = unlocked.first().is_some_and(|idx| has_a_display(*idx));
        if late || !lingers {
            let idle: Vec<i32> = unlocked.into_iter().filter(|idx| !has_a_display(*idx)).collect();
            let claimed = preferred(&idle, desktop_can_take)
                .and_then(|idx| Some((idx, try_evdi_lock(idx)?)));
            if claimed.is_some() || late {
                return claimed;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn find_evdi_device() -> Result<(i32, std::fs::File)> {
    if let Some(claimed) = claim_evdi(&[]) {
        eprintln!("[wbeam-evdi] claimed EVDI device at index {}", claimed.0);
        return Ok(claimed);
    }
    // Only root may add one. The result is the number of bytes written.
    if unsafe { ffi::evdi_add_device() } > 0 {
        thread::sleep(UNPLUG_PAUSE);
        if let Some(claimed) = claim_evdi(&[]) {
            eprintln!("[wbeam-evdi] added and claimed EVDI device at index {}", claimed.0);
            return Ok(claimed);
        }
    }
    Err(anyhow::anyhow!(
        "No free EVDI device found (all locked by other streamers or in use by compositor). \
         Ensure enough EVDI devices are available: \
         sudo modprobe -r evdi && sudo modprobe evdi initial_device_count=4\n\
         or add more at runtime: echo 1 | sudo tee /sys/devices/evdi/add"
    ))
}

/// Plugs the display into one device after the other until the desktop takes
/// it. If it takes none, the display goes back to the first device that opened:
/// the desktop remembers it by that connector. `claim` gives a device that is
/// not among those tried. Fails with the tried devices if none opens.
fn plug_into_a_device<L, D>(
    mut claimed: (i32, L),
    mut claim: impl FnMut(&[i32]) -> Option<(i32, L)>,
    mut open: impl FnMut(i32) -> Option<D>,
    is_taken: impl Fn(i32, &D) -> bool,
    close: impl Fn(D),
) -> Result<(i32, D, L), Vec<i32>> {
    let mut tried = Vec::new();
    let mut first_opened = None;
    loop {
        let (idx, lock) = claimed;
        tried.push(idx);
        let mut unwanted = None;
        if let Some(display) = open(idx) {
            if is_taken(idx, &display) {
                return Ok((idx, display, lock));
            }
            unwanted = Some((display, lock));
        }
        let Some(next) = claim(&tried) else {
            let kept = match (first_opened, unwanted) {
                (None, unwanted) => unwanted.map(|(display, lock)| (idx, display, lock)),
                (Some((first, lock)), unwanted) => {
                    if let Some((display, _)) = unwanted {
                        close(display);
                    }
                    open(first).map(|display| (first, display, lock))
                }
            };
            return kept.ok_or(tried);
        };
        eprintln!("[wbeam-evdi] card{idx} is not used; trying card{}", next.0);
        if let Some((display, lock)) = unwanted {
            close(display);
            // Its lock stays ours until the search is over.
            first_opened.get_or_insert((idx, lock));
        }
        claimed = next;
    }
}

// ─── EVDI event loop (runs on a dedicated thread) ───────────────────────────

struct EvdiLoopStats {
    published_frames: u64,
    pushed_frames: u64,
    wake_discont_marks: u64,
    zero_rect_polls: u64,
    event_poll_timeouts: u64,
    idle_keepalive_frames: u64,
    /// Last frame pushed, repeated or not.
    last_frame_at: Instant,
    /// Last frame that came from the compositor.
    last_update_at: Instant,
    last_wait_log_at: Instant,
    last_pts_ns: u64,
    capture_started_at: Instant,
    connected_at: Instant,
    /// Last grab the driver refused although it had announced an update.
    refused_at: Option<Instant>,
    reconnects: u32,
}

impl EvdiLoopStats {
    fn new() -> Self {
        Self {
            published_frames: 0,
            pushed_frames: 0,
            wake_discont_marks: 0,
            zero_rect_polls: 0,
            event_poll_timeouts: 0,
            idle_keepalive_frames: 0,
            last_frame_at: Instant::now(),
            last_update_at: Instant::now(),
            last_wait_log_at: Instant::now(),
            last_pts_ns: 0,
            capture_started_at: Instant::now(),
            connected_at: Instant::now(),
            refused_at: None,
            reconnects: 0,
        }
    }
}

fn register_evdi_buffer(
    handle: *mut c_void,
    pixels: &mut [u8],
    rects: &mut [ffi::EvdiRect],
    width: i32,
    height: i32,
) {
    let evdi_buf = ffi::EvdiBuffer {
        id: 0,
        buffer: pixels.as_mut_ptr() as *mut c_void,
        width,
        height,
        stride: width * BYTES_PER_PIXEL as i32,
        rects: rects.as_mut_ptr(),
        rect_count: rects.len() as i32,
    };
    unsafe { ffi::evdi_register_buffer(handle, evdi_buf) };
}

fn evdi_event_context(request: &mut UpdateRequest) -> ffi::EvdiEventContext {
    ffi::EvdiEventContext {
        dpms_handler: None,
        mode_changed_handler: Some(on_mode_changed),
        update_ready_handler: Some(on_update_ready),
        crtc_state_handler: None,
        cursor_set_handler: None,
        cursor_move_handler: None,
        ddcci_data_handler: None,
        user_data: (request as *mut UpdateRequest).cast(),
    }
}

fn wait_for_frame(
    handle: *mut c_void,
    fd: i32,
    request: &mut UpdateRequest,
    stats: &mut EvdiLoopStats,
    width: i32,
    height: i32,
    poll_timeout_ms: i32,
) -> bool {
    if !request.pending {
        if unsafe { ffi::evdi_request_update(handle, 0) } {
            return true;
        }
        request.pending = true;
    }

    let mut pollfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let polled = unsafe { libc::poll(&mut pollfd as *mut libc::pollfd, 1, poll_timeout_ms) };
    if polled <= 0 {
        stats.event_poll_timeouts = stats.event_poll_timeouts.saturating_add(1);
        maybe_log_event_wait(stats, width, height);
        return false;
    }

    stats.event_poll_timeouts = 0;
    request.ready = false;
    let mut ctx = evdi_event_context(request);
    unsafe { ffi::evdi_handle_events(handle, &mut ctx) };
    request.ready
}

fn maybe_log_event_wait(stats: &mut EvdiLoopStats, width: i32, height: i32) {
    if stats.last_wait_log_at.elapsed() < Duration::from_secs(2) {
        return;
    }
    println!(
        "[wbeam-evdi] waiting for compositor events: no POLLIN for {} ms (poll_timeouts={}, published_frames={}, configured={}x{})",
        stats.last_update_at.elapsed().as_millis(),
        stats.event_poll_timeouts,
        stats.published_frames,
        width,
        height
    );
    stats.last_wait_log_at = Instant::now();
}

fn maybe_log_zero_rect_wait(stats: &mut EvdiLoopStats, width: i32, height: i32) {
    if stats.last_wait_log_at.elapsed() < Duration::from_secs(2) {
        return;
    }
    println!(
        "[wbeam-evdi] waiting for dirty rects: no updates for {} ms (polls={}, published_frames={}, configured={}x{})",
        stats.last_update_at.elapsed().as_millis(),
        stats.zero_rect_polls,
        stats.published_frames,
        width,
        height
    );
    stats.last_wait_log_at = Instant::now();
}

fn acquire_pooled_buffer(pool: &gst::BufferPool, pixels: &[u8]) -> Option<gst::Buffer> {
    let mut buf = pool.acquire_buffer(None).ok()?;
    {
        let bm = buf.get_mut()?;
        let mut map = bm.map_writable().ok()?;
        map.as_mut_slice()[..pixels.len()].copy_from_slice(pixels);
    }
    Some(buf)
}

fn push_frame(
    appsrc: &gst_app::AppSrc,
    pixels: &[u8],
    rects: &[ffi::EvdiRect],
    num_rects: i32,
    frame_duration_ns: u64,
    stats: &mut EvdiLoopStats,
    pool: &gst::BufferPool,
) -> bool {
    let idle_before_frame_ms = stats.last_update_at.elapsed().as_millis();
    let is_update = num_rects > 0;
    // Repeated frames stay cheap delta frames; only new content wakes up.
    let wake_discont = is_update
        && stats.published_frames > 0
        && idle_before_frame_ms >= WAKE_DISCONT_THRESHOLD_MS;

    stats.last_frame_at = Instant::now();
    if is_update {
        stats.zero_rect_polls = 0;
        stats.last_update_at = stats.last_frame_at;
    }
    stats.published_frames = stats.published_frames.saturating_add(1);
    log_dirty_rect_update(stats, rects, num_rects);

    let mut buf = match acquire_pooled_buffer(pool, pixels) {
        Some(b) => b,
        None => gst::Buffer::from_slice(pixels.to_vec()),
    };
    if let Some(bm) = buf.get_mut() {
        let pts_ns = stats.capture_started_at.elapsed().as_nanos() as u64;
        let dur_ns = if stats.last_pts_ns > 0 {
            pts_ns.saturating_sub(stats.last_pts_ns).max(1_000_000)
        } else {
            frame_duration_ns
        };
        stats.last_pts_ns = pts_ns;
        if wake_discont {
            bm.set_flags(gst::BufferFlags::DISCONT);
            stats.wake_discont_marks = stats.wake_discont_marks.saturating_add(1);
            if stats.wake_discont_marks <= 3 || stats.wake_discont_marks % 60 == 0 {
                println!(
                    "[wbeam-evdi] wake-discont mark: idle={}ms marks={} frame={}",
                    idle_before_frame_ms, stats.wake_discont_marks, stats.published_frames
                );
            }
        }
        bm.set_pts(gst::ClockTime::from_nseconds(pts_ns));
        bm.set_duration(gst::ClockTime::from_nseconds(dur_ns));
    }

    stats.pushed_frames = stats.pushed_frames.saturating_add(1);
    let flow = appsrc.push_buffer(buf);
    if stats.pushed_frames <= 3 || stats.pushed_frames % 120 == 0 {
        println!(
            "[wbeam-evdi] appsrc push: pushed_frames={} published_frames={} flow={flow:?}",
            stats.pushed_frames, stats.published_frames
        );
    }
    if let Err(ref err) = flow {
        eprintln!(
            "[wbeam-evdi] ERROR: appsrc push failed at pushed_frames={}: {err:?}",
            stats.pushed_frames
        );
        return false;
    }
    true
}

fn log_dirty_rect_update(stats: &EvdiLoopStats, rects: &[ffi::EvdiRect], num_rects: i32) {
    if !(stats.published_frames == 1 || stats.published_frames % 120 == 0) {
        return;
    }
    if num_rects <= 0 || rects.is_empty() {
        println!(
            "[wbeam-evdi] frame update: rects=0 (keepalive) published_frames={}",
            stats.published_frames
        );
        return;
    }
    let first = rects[0];
    println!(
        "[wbeam-evdi] frame update: rects={} first=({},{} {}x{}) published_frames={}",
        num_rects,
        first.x1,
        first.y1,
        first.x2.saturating_sub(first.x1),
        first.y2.saturating_sub(first.y1),
        stats.published_frames
    );
}

#[derive(Debug, PartialEq, Eq)]
enum LoopStep {
    PublishUpdate,
    RepeatLastFrame,
    Wait,
}

/// `dirty_rects` is what the compositor drew, 0 also when it sent no event.
fn next_step(
    dirty_rects: i32,
    published_frames: u64,
    since_last_frame: Duration,
    since_last_update: Duration,
) -> LoopStep {
    if dirty_rects > 0 {
        return LoopStep::PublishUpdate;
    }
    // Before the first update there is nothing to repeat, and a blank frame
    // would make an output the compositor never enabled look like a stream.
    let repeat_after = if since_last_update < SETTLE_TIME {
        SETTLE_INTERVAL
    } else {
        IDLE_KEEPALIVE_INTERVAL
    };
    if published_frames > 0 && since_last_frame >= repeat_after {
        return LoopStep::RepeatLastFrame;
    }
    LoopStep::Wait
}

/// Whether to plug the display in again because its first frame is lost.
/// While the compositor has no buffer yet, the driver refuses every grab but
/// keeps announcing the update, so `since_refusal` stays near zero.
fn should_reconnect(
    published_frames: u64,
    reconnects: u32,
    since_refusal: Option<Duration>,
    since_connect: Duration,
) -> bool {
    published_frames == 0
        && reconnects < MAX_FIRST_FRAME_RECONNECTS
        && (since_refusal.is_some_and(|quiet| quiet >= REFUSED_GRAB_QUIET)
            || since_connect >= FIRST_FRAME_LIMIT)
}

fn evdi_loop(
    display: VirtualDisplay,
    frame_size: usize,
    frame_duration_ns: u64,
    appsrc: gst_app::AppSrc,
) {
    let (handle, width, height) = (display.handle, display.width, display.height);
    let mut stats = EvdiLoopStats::new();
    let mut pixels = vec![0u8; frame_size];
    let mut rects = vec![ffi::EvdiRect::default(); MAX_RECTS];
    let poll_timeout_ms = ((frame_duration_ns / 1_000_000) as i32).clamp(4, 16);

    // Pre-allocate a GStreamer buffer pool to avoid per-frame malloc/free of 8MB buffers.
    let pool = gst::BufferPool::new();
    {
        let mut config = pool.config();
        config.set_params(None, frame_size as u32, 2, 8);
        pool.set_config(config).expect("EVDI buffer pool config");
    }
    pool.set_active(true).expect("EVDI buffer pool activate");

    register_evdi_buffer(handle, &mut pixels, &mut rects, width, height);

    let fd = unsafe { ffi::evdi_get_event_ready(handle) };
    let mut request = UpdateRequest::default();

    loop {
        let mut num_rects = 0i32;
        if wait_for_frame(
            handle,
            fd,
            &mut request,
            &mut stats,
            width,
            height,
            poll_timeout_ms,
        ) {
            unsafe { ffi::evdi_grab_pixels(handle, rects.as_mut_ptr(), &mut num_rects) };
            if num_rects <= 0 {
                stats.zero_rect_polls = stats.zero_rect_polls.saturating_add(1);
                stats.refused_at = Some(Instant::now());
                maybe_log_zero_rect_wait(&mut stats, width, height);
                // The driver may offer the same update again at once.
                thread::sleep(Duration::from_millis(poll_timeout_ms as u64));
            }
        }

        if num_rects <= 0
            && should_reconnect(
                stats.published_frames,
                stats.reconnects,
                stats.refused_at.map(|at| at.elapsed()),
                stats.connected_at.elapsed(),
            )
        {
            stats.reconnects += 1;
            println!(
                "[wbeam-evdi] no first frame after {} ms (driver refused a grab: {}), reconnecting the display ({}/{MAX_FIRST_FRAME_RECONNECTS})",
                stats.connected_at.elapsed().as_millis(),
                stats.refused_at.is_some(),
                stats.reconnects
            );
            display.reconnect();
            // The driver dropped the open request with the connection.
            request = UpdateRequest::default();
            stats.connected_at = Instant::now();
            stats.refused_at = None;
            continue;
        }

        match next_step(
            num_rects,
            stats.published_frames,
            stats.last_frame_at.elapsed(),
            stats.last_update_at.elapsed(),
        ) {
            LoopStep::Wait => continue,
            LoopStep::PublishUpdate => {}
            LoopStep::RepeatLastFrame => {
                num_rects = 0;
                stats.idle_keepalive_frames = stats.idle_keepalive_frames.saturating_add(1);
                if stats.idle_keepalive_frames <= 3 || stats.idle_keepalive_frames % 30 == 0 {
                    println!(
                        "[wbeam-evdi] idle keepalive: idle={}ms keepalives={} published={}",
                        stats.last_update_at.elapsed().as_millis(),
                        stats.idle_keepalive_frames,
                        stats.published_frames
                    );
                }
            }
        }
        if !push_frame(
            &appsrc,
            &pixels,
            &rects,
            num_rects,
            frame_duration_ns,
            &mut stats,
            &pool,
        ) {
            break;
        }
    }

    let _ = pool.set_active(false);

    unsafe {
        ffi::evdi_unregister_buffer(handle, 0);
        ffi::evdi_disconnect(handle);
        ffi::evdi_close(handle);
    }
}

// ─── Public entry point ──────────────────────────────────────────────────────

/// To fail before anything else is set up.
pub fn require_library() -> Result<()> {
    ffi::load()
}

pub fn build_source(cfg: &ResolvedConfig) -> Result<gst::Element> {
    require_library()?;
    let fps = cfg.fps.max(1);
    let requested_width = cfg.width as i32;
    let requested_height = cfg.height as i32;
    // Ensure landscape orientation and even dimensions for encoder compat.
    let width = std::cmp::max(requested_width, requested_height);
    let height = std::cmp::min(requested_width, requested_height);
    let width = if width % 2 != 0 { width - 1 } else { width };
    let height = if height % 2 != 0 { height - 1 } else { height };
    eprintln!(
        "[wbeam-evdi] EDID target: {}×{} @ {} fps (requested {}×{})",
        width, height, fps, requested_width, requested_height
    );
    let frame_size = width as usize * height as usize * BYTES_PER_PIXEL;
    let frame_duration_ns = 1_000_000_000u64 / fps as u64;

    let refresh = timing(width as u32, height as u32, fps).fps;
    if refresh < fps {
        eprintln!(
            "[wbeam-evdi] {fps} Hz is too fast for a {width}×{height} display; it runs at {refresh} Hz"
        );
    }

    // ── 1. Plug the display into a device that the desktop uses ─────────────
    let edid = generate_edid(width, height, fps as i32, cfg.display_id, cfg.dpi);
    let claimed = find_evdi_device()?;
    let (_, display, evdi_lock) = plug_into_a_device(
        claimed,
        claim_evdi,
        |device_idx| {
            let handle = unsafe { ffi::evdi_open(device_idx) };
            if handle.is_null() {
                eprintln!("[wbeam-evdi] card{device_idx} does not open");
                return None;
            }
            println!("[wbeam-evdi] Opened /dev/dri/card{device_idx}");
            let display = VirtualDisplay {
                handle,
                edid,
                width,
                height,
                fps,
            };
            display.connect();
            println!("[wbeam-evdi] Connected virtual display {width}×{height} @ {fps} fps");
            Some(display)
        },
        |device_idx, display| display.is_taken_by_the_desktop(device_idx),
        VirtualDisplay::close,
    )
    .map_err(|tried| {
        anyhow::anyhow!(
            "Failed to open an EVDI device (tried {tried:?}). \
             Check permissions (video group) and that evdi module is loaded."
        )
    })?;

    // ── 4. Build appsrc (EVDI thread pushes frames directly) ────────────────
    let appsrc_el = gst::ElementFactory::make("appsrc")
        .name("evdi_src")
        .build()
        .context("appsrc missing — install gstreamer1-plugins-base")?;
    let appsrc = appsrc_el
        .clone()
        .dynamic_cast::<gst_app::AppSrc>()
        .map_err(|_| anyhow::anyhow!("evdi_src cast failed"))?;

    appsrc.set_is_live(true);
    appsrc.set_format(gst::Format::Time);
    appsrc.set_do_timestamp(false);
    appsrc.set_block(false);
    // Keep queue bounded to ~1 frame for low latency.
    appsrc.set_max_bytes(frame_size as u64);

    // EVDI delivers XRGB8888 which GStreamer calls BGRx.
    appsrc.set_caps(Some(
        &gst::Caps::builder("video/x-raw")
            .field("format", "BGRx")
            .field("width", width)
            .field("height", height)
            .field("framerate", gst::Fraction::new(fps as i32, 1))
            .build(),
    ));

    // ── 5. Spawn the frame-capture thread ───────────────────────────────────
    {
        let appsrc_for_thread = appsrc.clone();
        thread::Builder::new()
            .name("wbeam-evdi".into())
            .spawn(move || {
                // Hold the lock file open for the lifetime of the capture
                // thread so other streamers skip this EVDI device index.
                let _evdi_lock_guard = evdi_lock;
                evdi_loop(display, frame_size, frame_duration_ns, appsrc_for_thread)
            })
            .context("spawn evdi thread")?;
    }

    Ok(appsrc_el)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GNOME remembers display layouts by EDID: a mode that always fitted keeps
    /// every byte.
    #[rustfmt::skip]
    const EDID_1920X1080_60: [u8; 128] = [
        0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x5c, 0x2d, 0x01, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x01, 0x23, 0x01, 0x03, 0x80, 0x32, 0x1c, 0x78,
        0x0a, 0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54, 0x00,
        0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xd8, 0x36, 0x80, 0xa0, 0x70, 0x38,
        0x2d, 0x40, 0x30, 0x20, 0x35, 0x00, 0xfc, 0x1d, 0x11, 0x00, 0x00, 0x18,
        0x00, 0x00, 0x00, 0xfc, 0x00, 0x57, 0x61, 0x79, 0x42, 0x65, 0x61, 0x6d,
        0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xfd, 0x00, 0x32,
        0x3c, 0x1e, 0x48, 0x0f, 0x00, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a,
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x33,
    ];
    #[rustfmt::skip]
    const EDID_2304X1440_60: [u8; 128] = [
        0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x5c, 0x2d, 0x01, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x01, 0x23, 0x01, 0x03, 0x80, 0x14, 0x0c, 0x78,
        0x0a, 0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54, 0x00,
        0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xd8, 0x5a, 0x00, 0x18, 0x91, 0xa0,
        0x3c, 0x50, 0x30, 0x20, 0x35, 0x00, 0xcb, 0x7f, 0x00, 0x00, 0x00, 0x18,
        0x00, 0x00, 0x00, 0xfc, 0x00, 0x57, 0x61, 0x79, 0x42, 0x65, 0x61, 0x6d,
        0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xfd, 0x00, 0x32,
        0x3c, 0x1e, 0x5f, 0x18, 0x00, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a,
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5d,
    ];

    #[test]
    fn another_users_lock_file_still_counts() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("wbeam-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Like a file of another user: there, and not to be written.
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let held = try_lock(&path).expect("locked");
        assert!(try_lock(&path).is_none(), "taken");
        drop(held);
        std::fs::remove_file(&path).unwrap();

        // A new one can be read by everybody.
        drop(try_lock(&path).expect("created"));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn only_devices_of_the_driver_are_taken() {
        let classes = std::env::temp_dir().join(format!("wbeam-drm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&classes);
        for (card, driver) in [("card0", "evdi"), ("card1", "i915")] {
            std::fs::create_dir_all(classes.join(card).join("device")).unwrap();
            let target = format!("../../../bus/platform/drivers/{driver}");
            std::os::unix::fs::symlink(target, classes.join(card).join("device/driver")).unwrap();
        }
        let taken: Vec<i32> = (0..3).filter(|idx| is_confirmed_evdi(&classes, *idx)).collect();
        assert_eq!(taken, [0]);
        std::fs::remove_dir_all(&classes).unwrap();
    }

    #[test]
    fn a_device_that_the_desktop_cannot_take_is_avoided() {
        assert_eq!(preferred(&[0, 2, 3], |_| true), Some(0));
        assert_eq!(preferred(&[0, 2, 3], |idx| idx != 0), Some(2));
        assert_eq!(preferred(&[0, 2, 3], |_| false), Some(0));
        assert_eq!(preferred(&[], |_| true), None);
    }

    #[test]
    fn the_display_carries_the_name_that_touch_is_tied_to() {
        let edid = generate_edid(1920, 1080, 60, 0x89ab_cdef, 96);
        let vendor = u16::from_be_bytes([edid[8], edid[9]]);
        let letter = |shift: u16| char::from(b'@' + ((vendor >> shift) & 0x1f) as u8);
        let vendor: String = [letter(10), letter(5), letter(0)].iter().collect();
        let product = String::from_utf8_lossy(&edid[77..90]);
        let serial = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);
        assert_eq!(
            crate::gnome::Monitor::ours(0x89ab_cdef).name,
            [vendor, product.trim().to_string(), format!("0x{serial:08x}")]
        );
        assert_eq!(edid.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)), 0);
    }

    #[test]
    fn the_display_is_as_large_as_the_device() {
        let sizes = |width, height, dpi| {
            let edid = generate_edid(width, height, 60, 1, dpi);
            let high = u32::from(edid[54 + 14]);
            let mm = (
                u32::from(edid[54 + 12]) | (high >> 4) << 8,
                u32::from(edid[54 + 13]) | (high & 0x0f) << 8,
            );
            ((edid[21], edid[22]), mm)
        };
        assert_eq!(sizes(2304, 1440, 288), ((20, 12), (203, 127)));
        assert_eq!(sizes(1920, 1080, 96), ((50, 28), (508, 285)));
        assert_eq!(sizes(3840, 2160, 30), ((255, 182), (3251, 1828)));
    }

    #[test]
    fn a_mode_that_fits_keeps_its_edid() {
        assert_eq!(generate_edid(1920, 1080, 60, 1, 96), EDID_1920X1080_60);
        assert_eq!(generate_edid(2304, 1440, 60, 1, 288), EDID_2304X1440_60);
    }

    /// Width, height and refresh of the preferred mode, as the kernel reads it.
    fn preferred_mode(edid: &[u8; 128]) -> (u32, u32, f64) {
        let dtd: Vec<u32> = edid[54..72].iter().map(|byte| u32::from(*byte)).collect();
        let clock_hz = f64::from(dtd[0] | dtd[1] << 8) * 10_000.0;
        let width = dtd[2] | (dtd[4] >> 4) << 8;
        let h_blank = dtd[3] | (dtd[4] & 0x0f) << 8;
        let height = dtd[5] | (dtd[7] >> 4) << 8;
        let v_blank = dtd[6] | (dtd[7] & 0x0f) << 8;
        // The sync pulse has to end within the blanking.
        assert!(dtd[8] + dtd[9] < h_blank);
        assert!((dtd[10] >> 4) + (dtd[10] & 0x0f) < v_blank);
        let total = f64::from((width + h_blank) * (height + v_blank));
        (width, height, clock_hz / total)
    }

    #[test]
    fn every_size_gets_its_mode_at_a_refresh_that_fits() {
        // The last two columns: the refresh asked for and the one that fits.
        for (width, height, fps, refresh) in [
            (1920, 1080, 60, 60),
            (1920, 1080, 120, 120),
            (2304, 1440, 60, 60),
            (2304, 1440, 120, 120),
            (2560, 1600, 60, 60),
            (2560, 1600, 120, 120),
            (2960, 1848, 60, 60),
            (2960, 1848, 120, 115),
            (3000, 2120, 60, 60),
            (3000, 2120, 120, 99),
            (3840, 2160, 60, 60),
            (3840, 2160, 120, 76),
        ] {
            let edid = generate_edid(width, height, fps, 1, 200);
            let (decoded_width, decoded_height, decoded_refresh) = preferred_mode(&edid);
            let mode = format!("{width}x{height}@{fps}: {decoded_refresh:.2} Hz");
            let decoded = (decoded_width as i32, decoded_height as i32);
            assert_eq!(decoded, (width, height), "{mode}");
            assert!((decoded_refresh - f64::from(refresh)).abs() < 1.0, "{mode}");
            // The driver refuses a mode faster than the one asked for.
            assert!(decoded_refresh <= f64::from(fps), "{mode}");
            let checksum = edid.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
            assert_eq!(checksum, 0, "{mode}");
        }
    }

    #[test]
    fn range_limits_that_do_not_fit_a_byte_stay_at_its_end() {
        // 2183 lines at 76 Hz are 165 kHz; 1125 lines at 240 Hz are 270 kHz.
        assert_eq!(generate_edid(3840, 2160, 120, 1, 200)[98], 170);
        assert_eq!(generate_edid(1920, 1080, 240, 1, 96)[98], 255);
    }

    /// Which devices open and which the desktop takes, and what happened.
    fn plug_into(
        opens: &[i32],
        takes: &[i32],
        devices: &[i32],
    ) -> (Result<i32, Vec<i32>>, Vec<String>) {
        let log = std::cell::RefCell::new(Vec::new());
        let claim = |tried: &[i32]| {
            let next = devices.iter().copied().find(|idx| !tried.contains(idx))?;
            Some((next, next))
        };
        let result = plug_into_a_device(
            claim(&[]).unwrap(),
            claim,
            |idx| {
                let opened = opens.contains(&idx).then_some(idx);
                if opened.is_some() {
                    log.borrow_mut().push(format!("open {idx}"));
                }
                opened
            },
            |idx, _| takes.contains(&idx),
            |idx| log.borrow_mut().push(format!("close {idx}")),
        );
        let result = result.map(|(idx, display, lock)| {
            assert_eq!((display, lock), (idx, idx));
            idx
        });
        (result, log.into_inner())
    }

    #[test]
    fn the_first_device_that_the_desktop_takes_gets_the_display() {
        let (result, log) = plug_into(&[0, 1, 2], &[1, 2], &[0, 1, 2]);
        assert_eq!(result, Ok(1));
        assert_eq!(log, ["open 0", "close 0", "open 1"]);
    }

    #[test]
    fn a_device_that_does_not_open_is_skipped() {
        let (result, log) = plug_into(&[1], &[1], &[0, 1]);
        assert_eq!(result, Ok(1));
        assert_eq!(log, ["open 1"]);
    }

    #[test]
    fn only_devices_that_all_fail_to_open_are_an_error() {
        assert_eq!(plug_into(&[], &[], &[0, 1]).0, Err(vec![0, 1]));
    }

    #[test]
    fn a_desktop_that_takes_none_keeps_the_first_that_opened() {
        let (result, log) = plug_into(&[1, 2], &[], &[0, 1, 2, 3]);
        assert_eq!(result, Ok(1));
        assert_eq!(log, ["open 1", "close 1", "open 2", "close 2", "open 1"]);
    }

    #[test]
    fn the_only_device_keeps_its_display_when_the_desktop_leaves_it_off() {
        let (result, log) = plug_into(&[0], &[], &[0]);
        assert_eq!(result, Ok(0));
        assert_eq!(log, ["open 0"]);
    }

    #[test]
    fn a_static_screen_repeats_its_last_frame() {
        let step = |rects, published, idle_ms| {
            next_step(rects, published, MS(idle_ms), Duration::from_secs(9))
        };
        assert_eq!(step(0, 5, 999), LoopStep::Wait);
        assert_eq!(step(0, 5, 1_000), LoopStep::RepeatLastFrame);
        assert_eq!(step(2, 5, 1_000), LoopStep::PublishUpdate);
        assert_eq!(step(1, 0, 0), LoopStep::PublishUpdate);
    }

    #[test]
    fn nothing_is_repeated_before_the_compositor_drew_something() {
        assert_eq!(next_step(0, 0, MS(60_000), MS(60_000)), LoopStep::Wait);
        assert_eq!(next_step(0, 0, MS(60), MS(60)), LoopStep::Wait);
    }

    #[test]
    fn a_fresh_change_is_repeated_faster_until_it_settles() {
        assert_eq!(next_step(0, 5, MS(49), MS(49)), LoopStep::Wait);
        assert_eq!(next_step(0, 5, MS(50), MS(50)), LoopStep::RepeatLastFrame);
        assert_eq!(next_step(0, 5, MS(50), MS(499)), LoopStep::RepeatLastFrame);
        assert_eq!(next_step(0, 5, MS(50), MS(500)), LoopStep::Wait);
        // More than one frame time, so that it never adds frames to a video.
        assert!(SETTLE_INTERVAL > Duration::from_secs(1) / 24);
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_lost_first_frame_reconnects_the_display() {
        assert!(should_reconnect(0, 0, Some(MS(250)), MS(300)));
        // Without a refusal only the general limit counts.
        assert!(!should_reconnect(0, 0, None, MS(2_999)));
        assert!(should_reconnect(0, 0, None, MS(3_000)));
    }

    #[test]
    fn a_compositor_without_a_buffer_yet_is_given_time() {
        // The driver still announces the update, so the refusals go on.
        assert!(!should_reconnect(0, 0, Some(MS(16)), MS(2_000)));
    }

    #[test]
    fn a_display_that_delivered_a_frame_is_never_reconnected() {
        assert!(!should_reconnect(1, 0, Some(MS(60_000)), MS(60_000)));
    }

    #[test]
    fn reconnects_are_limited() {
        let last = MAX_FIRST_FRAME_RECONNECTS;
        assert!(should_reconnect(0, last - 1, None, MS(60_000)));
        assert!(!should_reconnect(0, last, Some(MS(60_000)), MS(60_000)));
    }

    #[test]
    fn an_update_request_stays_open_until_the_driver_answers() {
        let mut request = UpdateRequest {
            pending: true,
            ready: false,
        };
        let ctx = evdi_event_context(&mut request);
        let mode = ffi::EvdiMode {
            width: 1280,
            height: 800,
            refresh_rate: 60,
            bits_per_pixel: 32,
            pixel_format: 0,
        };
        unsafe { on_mode_changed(mode, ctx.user_data) };
        assert_eq!((request.pending, request.ready), (false, false));

        request.pending = true;
        let ctx = evdi_event_context(&mut request);
        unsafe { on_update_ready(0, ctx.user_data) };
        assert_eq!((request.pending, request.ready), (false, true));

        // The wait for the first mode runs without a request.
        unsafe { on_update_ready(0, ptr::null_mut()) };
    }

    #[test]
    fn keepalive_stays_well_below_the_client_limit() {
        const CLIENT_NO_PRESENT_LIMIT: Duration = Duration::from_secs(5);
        assert!(IDLE_KEEPALIVE_INTERVAL * 2 < CLIENT_NO_PRESENT_LIMIT);
    }
}
