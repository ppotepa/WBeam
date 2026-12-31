//! WBTP framing and TCP sender.
//!
//! The sender thread blocks on `TcpListener::accept`, drains the `AppSink`,
//! frames each buffer, and writes it over TCP.

use std::io::{self, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(windows)]
use std::os::windows::io::AsRawSocket;
#[cfg(windows)]
use super::windows::{read_ready, write_ready};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gstreamer as gst;
use gstreamer_app as gst_app;

use crate::cli::ResolvedConfig;
use crate::cli::StreamMode;
use crate::input::TouchInput;
use crate::packetize::{build_aux_header, build_header, build_hello, send_all_vectored};
use crate::pipeline::request_keyframe;

use super::aux_queue::AuxQueue;
use super::handshake::{Client, Door, Listener, HELLO_AUTH};
use super::latency::lock;
use super::link::Link;

/// How long a frame that is partly on the wire may stand still. Dropping the
/// rest is no option: the client would read the next frame's header as picture
/// data. Disconnecting at once would turn every hiccup into a reconnect, and a
/// frame that still moves, however slowly, is no stall.
const PARTIAL_FRAME_GRACE: Duration = Duration::from_secs(1);
const TAKEN_OVER: &str = "the device connected again";
/// A client that accepts no data for this long is hung. Disconnect it, so that
/// it does not keep the only slot.
const STALLED_CLIENT_LIMIT: Duration = Duration::from_secs(3);

#[derive(Clone)]
struct CachedKeyframe {
    size: (u32, u32),
    pts_us: u64,
    buffer: Arc<gst::Buffer>,
}

struct EncodedFrame {
    pts_us: u64,
    /// Unknown for a frame that was not seen going in.
    captured: Option<Instant>,
    size: (u32, u32),
    is_key: bool,
    buffer: Arc<gst::Buffer>,
}

fn sender_queue_capacity(mode: StreamMode) -> usize {
    match mode {
        StreamMode::Ultra => 4,
        StreamMode::Stable => 8,
        StreamMode::Quality => 16,
    }
}

/// A frame that got lost leaves marks on every later one, so the encoder has to
/// start afresh. On a still screen the next keyframe could be half a minute away.
struct KeyframeRepair {
    needed: bool,
    asked_at: Instant,
}

/// A keyframe is large; asking more often would choke a slow connection.
const KEYFRAME_REPAIR_INTERVAL: Duration = Duration::from_secs(1);

impl KeyframeRepair {
    /// The session has just asked for its first keyframe.
    fn new(now: Instant) -> Self {
        Self {
            needed: false,
            asked_at: now,
        }
    }

    /// Returns true when a keyframe has to be requested now.
    fn update(&mut self, frame_lost: bool, now: Instant) -> bool {
        self.needed |= frame_lost;
        if !self.needed || now.duration_since(self.asked_at) < KEYFRAME_REPAIR_INTERVAL {
            return false;
        }
        self.needed = false;
        self.asked_at = now;
        true
    }
}

#[derive(Clone)]
struct QueueStats {
    /// Below zero for a moment when the writer takes a frame out before the
    /// other thread has counted it in.
    depth: Arc<AtomicI64>,
    peak: Arc<AtomicU64>,
}

impl QueueStats {
    fn new() -> Self {
        Self {
            depth: Arc::new(AtomicI64::new(0)),
            peak: Arc::new(AtomicU64::new(0)),
        }
    }

    fn record_enqueue(&self) {
        let depth = self.depth.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(depth.max(0) as u64, Ordering::Relaxed);
    }

    fn record_dequeue(&self) {
        self.depth.fetch_sub(1, Ordering::Relaxed);
    }

    fn snapshot_and_reset(&self) -> (u64, u64) {
        let depth = self.depth.load(Ordering::Relaxed).max(0) as u64;
        let peak = self.peak.swap(depth, Ordering::Relaxed);
        (depth, peak)
    }
}

#[derive(Clone, Copy)]
struct SenderRuntime {
    stream_mode: StreamMode,
    codec_flags: u8,
    fps: u32,
    frame_budget_ms: u64,
    pull_timeout_ms: u64,
    disconnect_on_timeout: bool,
    /// Where lines for the daemon go.
    announce: fn(&str),
}

impl SenderRuntime {
    fn new(fps: u32, cfg: &ResolvedConfig, stream_mode: StreamMode, codec_flags: u8) -> Self {
        let fps = fps.max(1);
        let frame_budget_ms = ((1_000u64 + (fps as u64 - 1)) / fps as u64).max(1);
        let pull_timeout_ms = if cfg.pull_timeout_ms > 0 {
            cfg.pull_timeout_ms as u64
        } else {
            match stream_mode {
                StreamMode::Ultra => frame_budget_ms.clamp(2, 20),
                StreamMode::Stable => frame_budget_ms.clamp(10, 50),
                StreamMode::Quality => frame_budget_ms.clamp(20, 120),
            }
        };

        Self {
            stream_mode,
            codec_flags,
            fps,
            frame_budget_ms,
            pull_timeout_ms,
            disconnect_on_timeout: cfg.disconnect_on_timeout,
            announce: |line| println!("{line}"),
        }
    }

    fn pull_timeout(&self) -> Option<gst::ClockTime> {
        Some(gst::ClockTime::from_mseconds(self.pull_timeout_ms))
    }

    fn write_timeout_ms(&self, configured_ms: u32) -> Option<u64> {
        if configured_ms > 0 {
            return Some(configured_ms as u64);
        }
        match self.stream_mode {
            StreamMode::Ultra => Some((self.frame_budget_ms.saturating_mul(2)).clamp(20, 80)),
            StreamMode::Stable => Some((self.frame_budget_ms.saturating_mul(4)).clamp(40, 200)),
            StreamMode::Quality => None,
        }
    }
}

struct SessionStats {
    frames: u64,
    dropped: u64,
    send_timeouts: u64,
    soft_timeout_key: u64,
    soft_timeout_delta: u64,
    started_at: Instant,
    /// Since when the client accepts no data at all.
    stalled_since: Option<Instant>,
}

impl SessionStats {
    fn new() -> Self {
        Self {
            frames: 0,
            dropped: 0,
            send_timeouts: 0,
            soft_timeout_key: 0,
            soft_timeout_delta: 0,
            started_at: Instant::now(),
            stalled_since: None,
        }
    }

    fn maybe_emit(&mut self, fps_counter: &Arc<AtomicU64>, left_out: &AtomicU64, queue_stats: &QueueStats, seq: u32) {
        let elapsed = self.started_at.elapsed().as_secs_f64();
        if elapsed < 1.0 {
            return;
        }

        let sent_fps = self.frames as f64 / elapsed;
        let pipe_fps = fps_counter.swap(0, Ordering::Relaxed);
        // Few frames with some left out are a slow connection, not a still screen.
        let left_out = left_out.swap(0, Ordering::Relaxed);
        let (qdepth, qpeak) = queue_stats.snapshot_and_reset();
        // The daemon reads all of these. No frame is retried once and then
        // given up, or dropped from the queue, so those stay zero.
        println!(
            "[wbeam-framed] pipeline_fps={pipe_fps} sender_fps={sent_fps:.1} timeout_misses={} send_timeouts={} timeout_key={} timeout_delta={} key_retry_ok=0 key_retry_fail=0 queue_depth={qdepth} queue_peak={qpeak} queue_drops=0 seq={seq}",
            self.dropped,
            self.send_timeouts,
            self.soft_timeout_key,
            self.soft_timeout_delta
        );
        println!(
            "WBEAM_EVENT:{{\"event\":\"transport_stats\",\"pipeline_fps\":{pipe_fps},\"sender_fps\":{sent_fps:.1},\"timeout_misses\":{},\"send_timeouts\":{},\"timeout_key\":{},\"timeout_delta\":{},\"key_retry_ok\":0,\"key_retry_fail\":0,\"queue_depth\":{qdepth},\"queue_peak\":{qpeak},\"queue_drops\":0,\"left_out\":{left_out},\"seq\":{seq}}}",
            self.dropped,
            self.send_timeouts,
            self.soft_timeout_key,
            self.soft_timeout_delta
        );
        self.frames = 0;
        self.dropped = 0;
        self.send_timeouts = 0;
        self.soft_timeout_key = 0;
        self.soft_timeout_delta = 0;
        self.started_at = Instant::now();
    }
}

enum ConnectionOutcome {
    Retry,
    Connected(TcpStream, SocketAddr),
    Failed(io::Error),
}

/// Such as too many open files. The process lives on, so it has to keep
/// listening: otherwise no device could connect before the next start.
const ACCEPT_RETRY_PAUSE: Duration = Duration::from_millis(100);
const ACCEPT_LOG_INTERVAL: Duration = Duration::from_secs(1);

/// Whether a failure that repeats is due for the log again.
#[derive(Default)]
struct LogThrottle {
    last: Option<Instant>,
}

impl LogThrottle {
    fn is_due(&mut self, now: Instant) -> bool {
        let due = self
            .last
            .is_none_or(|last| now.duration_since(last) >= ACCEPT_LOG_INTERVAL);
        if due {
            self.last = Some(now);
        }
        due
    }
}

enum FrameSendOutcome {
    Sent,
    Continue,
    /// Why the client is dropped.
    Disconnect(String),
}

enum WriteOutcome {
    Complete,
    /// Timed out before the first byte; the frame can be dropped or retried.
    NothingSent,
    /// The connection is unusable, or a frame was cut off in the middle.
    Failed(io::Error),
}

fn write_frame(conn: &mut TcpStream, header: &[u8], payload: &[u8]) -> WriteOutcome {
    let mut sent = 0usize;
    let (mut moved_at, mut moved) = (Instant::now(), 0);
    loop {
        let err = match send_all_vectored(conn, header, payload, &mut sent) {
            Ok(()) => return WriteOutcome::Complete,
            Err(err) => err,
        };
        if sent > moved {
            (moved_at, moved) = (Instant::now(), sent);
        }
        // WinSock may accept bytes before a blocking write times out without
        // returning their count. A nonblocking write and a separate wait let
        // us resume at exactly the first byte the peer has not been sent.
        #[cfg(windows)]
        if err.kind() == ErrorKind::TimedOut {
            return WriteOutcome::Failed(err);
        }
        #[cfg(windows)]
        if err.kind() == ErrorKind::WouldBlock {
            match write_ready(conn) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => return WriteOutcome::Failed(error),
            }
        }
        match err.kind() {
            ErrorKind::Interrupted => {}
            ErrorKind::WouldBlock | ErrorKind::TimedOut if sent == 0 => {
                return WriteOutcome::NothingSent;
            }
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                if moved_at.elapsed() >= PARTIAL_FRAME_GRACE {
                    return WriteOutcome::Failed(io::Error::new(
                        ErrorKind::TimedOut,
                        format!(
                            "client accepted only {sent} of {} bytes of a frame",
                            header.len() + payload.len()
                        ),
                    ));
                }
            }
            _ => return WriteOutcome::Failed(err),
        }
    }
}

/// True once the client closed its end. A static screen writes too little to
/// notice that, and the next client waits until this one is gone.
#[cfg(unix)]
fn client_closed(conn: &TcpStream) -> bool {
    let mut byte = 0u8;
    let received = unsafe {
        libc::recv(
            conn.as_raw_fd(),
            &mut byte as *mut u8 as *mut libc::c_void,
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    match received {
        0 => true,
        n if n > 0 => false,
        _ => !matches!(
            io::Error::last_os_error().kind(),
            ErrorKind::WouldBlock | ErrorKind::Interrupted
        ),
    }
}

#[cfg(windows)]
fn client_closed(conn: &TcpStream) -> bool {
    use windows_sys::Win32::Networking::WinSock::{POLLERR, POLLHUP, POLLNVAL, POLLRDNORM};

    let ready = match read_ready(conn.as_raw_socket(), 0) {
        Ok(ready) => ready,
        Err(err) => return err.kind() != ErrorKind::Interrupted,
    };
    if ready & (POLLERR | POLLHUP | POLLNVAL) != 0 {
        return true;
    }
    // The socket is nonblocking, so a concurrent reader can safely
    // consume these bytes before our peek.
    if ready & POLLRDNORM == 0 {
        return false;
    }
    match conn.peek(&mut [0u8; 1]) {
        Ok(bytes) => bytes == 0,
        Err(err) => !matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock),
    }
}

fn producer_frame(
    sample: gst::Sample,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    link: &Link,
    announce: fn(&str),
) -> Option<EncodedFrame> {
    let buf = sample.buffer()?;
    let new_size = sample.caps().and_then(|caps| {
        let caps = caps.structure(0)?;
        let width = caps.get::<i32>("width").ok()?;
        Some((width as u32, caps.get::<i32>("height").ok()? as u32))
    });
    if new_size.is_some_and(|size| link.resize(size)) {
        *lock(last_keyframe) = None;
        let (width, height) = link.size();
        announce(&format!(
            "WBEAM_EVENT:{{\"event\":\"size\",\"width\":{width},\"height\":{height}}}"
        ));
    }
    let size = link.size();
    // Encoders may shift the timestamps, but not the time in the pipeline.
    let running_time = sample
        .segment()
        .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
        .and_then(|segment| segment.to_running_time(buf.pts()));
    let captured = running_time.and_then(|time| link.captures.of(time.nseconds()));
    let pts_us = buf.pts().map(|t| t.useconds()).unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0)
    });
    let is_key = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
    let buffer = Arc::new(buf.to_owned());
    if is_key {
        if let Ok(mut guard) = last_keyframe.lock() {
            *guard = Some(CachedKeyframe {
                size,
                pts_us,
                buffer: Arc::clone(&buffer),
            });
        }
    }
    Some(EncodedFrame {
        pts_us,
        captured,
        size,
        is_key,
        buffer,
    })
}

/// Waits while the writer is busy, and never drops: later frames build on this
/// one. Meanwhile the queue in front of the encoder keeps the newest picture.
fn enqueue_frame(
    tx: &mpsc::SyncSender<EncodedFrame>,
    frame: EncodedFrame,
    stop: &Arc<AtomicBool>,
    queue_stats: &QueueStats,
) -> bool {
    match tx.try_send(frame) {
        Ok(()) => {
            queue_stats.record_enqueue();
            true
        }
        Err(TrySendError::Full(back)) => {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            if tx.send(back).is_err() {
                return false;
            }
            queue_stats.record_enqueue();
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn spawn_producer(
    appsink: gst_app::AppSink,
    runtime: SenderRuntime,
    stop: Arc<AtomicBool>,
    tx: mpsc::SyncSender<EncodedFrame>,
    last_keyframe: Arc<Mutex<Option<CachedKeyframe>>>,
    queue_stats: QueueStats,
    link: Arc<Link>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            let Some(sample) = appsink.try_pull_sample(runtime.pull_timeout()) else {
                continue;
            };
            let Some(frame) = producer_frame(sample, &last_keyframe, &link, runtime.announce) else {
                continue;
            };
            #[cfg(test)]
            if queue_stats.depth.load(Ordering::Acquire) >= sender_queue_capacity(runtime.stream_mode) as i64 {
                link.queue_full.store(true, Ordering::Release);
            }
            let queued = enqueue_frame(&tx, frame, &stop, &queue_stats);
            if !queued {
                break;
            }
        }
    })
}

#[cfg(unix)]
fn wait_for_connection(
    listener: &TcpListener,
    stop: &Arc<AtomicBool>,
    timeout: Duration,
) -> io::Result<bool> {
    let fd = listener.as_raw_fd();
    let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    while !stop.load(Ordering::Acquire) {
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let result = unsafe { libc::poll(&mut pollfd as *mut libc::pollfd, 1, timeout_ms) };
        if result > 0 {
            return Ok(true);
        }
        if result == 0 {
            return Ok(false);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
    Ok(false)
}

#[cfg(windows)]
fn wait_for_connection(
    listener: &TcpListener,
    stop: &Arc<AtomicBool>,
    timeout: Duration,
) -> io::Result<bool> {
    let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    while !stop.load(Ordering::Acquire) {
        match read_ready(listener.as_raw_socket(), timeout_ms) {
            Ok(events) => return Ok(events != 0),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

/// What waits in the socket is delay: at 10 Mbit/s four megabytes were seconds
/// behind the screen. Large enough that a free link loses nothing at 60 Mbit/s
/// with large keyframes.
#[cfg(unix)]
const SEND_BUFFER: libc::c_int = 512 * 1024;

#[cfg(unix)]
fn limit_send_buffer(stream: &TcpStream) {
    let bytes = SEND_BUFFER;
    unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            &bytes as *const libc::c_int as *const libc::c_void,
            std::mem::size_of_val(&bytes) as libc::socklen_t,
        );
    }
}

#[cfg(windows)]
fn socket_buffer(stream: &TcpStream, option: i32, bytes: i32) -> i32 {
    use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET};
    // The stream and buffer length stay alive for this WinSock call.
    unsafe {
        setsockopt(
            stream.as_raw_socket() as usize,
            SOL_SOCKET,
            option,
            (&bytes as *const i32).cast(),
            std::mem::size_of_val(&bytes) as i32,
        )
    }
}

#[cfg(windows)]
fn limit_send_buffer(stream: &TcpStream) {
    use windows_sys::Win32::Networking::WinSock::SO_SNDBUF;
    let _ = socket_buffer(stream, SO_SNDBUF, 512 * 1024);
}

fn accept_client(
    listener: &TcpListener,
    runtime: SenderRuntime,
    configured_write_timeout_ms: u32,
    stop: &Arc<AtomicBool>,
    wait: Duration,
) -> ConnectionOutcome {
    match wait_for_connection(listener, stop, wait) {
        Ok(true) => {}
        Ok(false) => return ConnectionOutcome::Retry,
        Err(err) => return ConnectionOutcome::Failed(err),
    }
    match listener.accept() {
        Ok((stream, addr)) => {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_nonblocking(false);
            limit_send_buffer(&stream);
            let _ = stream.set_write_timeout(
                runtime
                    .write_timeout_ms(configured_write_timeout_ms)
                    .map(Duration::from_millis),
            );
            ConnectionOutcome::Connected(stream, addr)
        }
        Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => ConnectionOutcome::Retry,
        Err(err) => ConnectionOutcome::Failed(err),
    }
}

fn drain_ultra_reconnect_queue(
    runtime: SenderRuntime,
    rx: &mpsc::Receiver<EncodedFrame>,
    queue_stats: &QueueStats,
) {
    if !matches!(runtime.stream_mode, StreamMode::Ultra) {
        return;
    }

    let mut drained = 0u64;
    while rx.try_recv().is_ok() {
        queue_stats.record_dequeue();
        drained += 1;
    }
    if drained > 0 {
        println!("[wbeam-framed] ultra reconnect: dropped stale queued frames={drained}");
    }
}

fn send_cached_keyframe(
    conn: &mut TcpStream,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    seq: &mut u32,
    size: (u32, u32),
) -> io::Result<()> {
    // Copied out of the lock: a slow client must not block the producer.
    let cached = last_keyframe.lock().ok().and_then(|guard| guard.clone());
    let Some(kf) = cached.filter(|kf| kf.size == size) else {
        return Ok(());
    };
    let Ok(map) = kf.buffer.map_readable() else {
        return Ok(());
    };
    let payload = map.as_slice();
    let kf_header = build_header(*seq, kf.pts_us, payload.len(), true);
    match write_frame(conn, &kf_header, payload) {
        WriteOutcome::Complete => *seq = seq.wrapping_add(1),
        WriteOutcome::NothingSent => {}
        WriteOutcome::Failed(err) => return Err(err),
    }
    Ok(())
}

fn recv_frame(
    rx: &mpsc::Receiver<EncodedFrame>,
    queue_stats: &QueueStats,
    timeout_ms: u64,
) -> Option<Option<EncodedFrame>> {
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(frame) => {
            queue_stats.record_dequeue();
            Some(Some(frame))
        }
        Err(RecvTimeoutError::Timeout) => Some(None),
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

fn complete_frame_send(seq: &mut u32, stats: &mut SessionStats) -> FrameSendOutcome {
    *seq = seq.wrapping_add(1);
    stats.frames += 1;
    stats.stalled_since = None;
    FrameSendOutcome::Sent
}

fn hard_disconnect(err: io::Error) -> FrameSendOutcome {
    FrameSendOutcome::Disconnect(err.to_string())
}

fn send_frame(
    conn: &mut TcpStream,
    runtime: SenderRuntime,
    frame: EncodedFrame,
    seq: &mut u32,
    stats: &mut SessionStats,
    taken_over: &mut dyn FnMut() -> bool,
) -> FrameSendOutcome {
    let Ok(map) = frame.buffer.map_readable() else {
        stats.dropped += 1;
        return FrameSendOutcome::Continue;
    };
    let payload = map.as_slice();
    let header = build_header(*seq, frame.pts_us, payload.len(), frame.is_key);
    // A frame that does not go out is tried again, never dropped: later ones
    // build on it, and it may be the last for a long while.
    loop {
        match write_frame(conn, &header, payload) {
            WriteOutcome::Complete => return complete_frame_send(seq, stats),
            WriteOutcome::Failed(err) => return hard_disconnect(err),
            WriteOutcome::NothingSent => {}
        }
        stats.send_timeouts += 1;
        if frame.is_key {
            stats.soft_timeout_key += 1;
        } else {
            stats.soft_timeout_delta += 1;
        }
        let stalled_since = *stats.stalled_since.get_or_insert_with(Instant::now);
        if stalled_since.elapsed() >= STALLED_CLIENT_LIMIT {
            return hard_disconnect(io::Error::new(
                ErrorKind::TimedOut,
                format!("client accepted no data for {} s", STALLED_CLIENT_LIMIT.as_secs()),
            ));
        }
        if runtime.disconnect_on_timeout {
            return FrameSendOutcome::Disconnect("it did not take a frame in time".into());
        }
        if taken_over() {
            return FrameSendOutcome::Disconnect(TAKEN_OVER.into());
        }
    }
}

/// Send the next frame that is no picture. Why the client is dropped, if it is.
fn send_aux(conn: &mut TcpStream, aux: &AuxQueue) -> Option<String> {
    let payload = aux.pop()?;
    match write_frame(conn, &build_aux_header(payload.len()), &payload) {
        // Late sound and an old clipboard are of no use, so one that the
        // client did not take is simply lost.
        WriteOutcome::Complete | WriteOutcome::NothingSent => None,
        WriteOutcome::Failed(err) => Some(err.to_string()),
    }
}

/// Serves one client until it is gone or the stream ends, and tells the daemon
/// about it. The daemon counts the time without a client, so this is the one
/// place every way out goes through.
fn run_client_session(
    client: Client,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    link: &Link,
    taken_over: &mut dyn FnMut() -> bool,
) {
    let reason = stream_to_client(
        client,
        runtime,
        request_keyframe,
        rx,
        last_keyframe,
        stop,
        fps_counter,
        queue_stats,
        link,
        taken_over,
    );
    println!("[wbeam-framed] client disconnected: {reason}");
    (runtime.announce)(&format!(
        "WBEAM_EVENT:{{\"event\":\"client_disconnected\",\"reason\":\"{reason}\"}}"
    ));
}

impl SenderRuntime {
    fn hello(&self, session_id: u64, flags: u8, size: (u32, u32)) -> [u8; 24] {
        build_hello(session_id, self.codec_flags | flags, size.0, size.1, self.fps)
    }
}

/// Returns why it stopped.
fn stream_to_client(
    client: Client,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    link: &Link,
    taken_over: &mut dyn FnMut() -> bool,
) -> String {
    let Client {
        mut conn,
        session_id,
        greeted,
        size,
        latency,
        ..
    } = client;
    if !greeted {
        if let Err(e) = conn.write_all(&runtime.hello(session_id, 0, size)) {
            return format!("HELLO handshake failed: {e}");
        }
    }
    println!("[wbeam-framed] session_id=0x{session_id:016x}");

    #[cfg(windows)]
    if let Err(error) = conn.set_nonblocking(true) {
        return format!("cannot prepare the video socket: {error}");
    }
    drain_ultra_reconnect_queue(runtime, rx, queue_stats);
    // Sound and text of before this client are stale.
    link.aux.clear();

    // The cached keyframe shows a picture at once. The frames that follow
    // depend on frames this client never got, so have the next one start afresh
    // and send nothing before it: full pictures can be seconds apart.
    let mut seq = 0u32;
    if let Err(err) = send_cached_keyframe(&mut conn, last_keyframe, &mut seq, size) {
        return err.to_string();
    }
    request_keyframe();
    let mut repair = KeyframeRepair::new(Instant::now());
    let mut stats = SessionStats::new();
    let mut awaits_keyframe = true;

    while !stop.load(Ordering::Acquire) {
        if taken_over() {
            return TAKEN_OVER.into();
        }
        // The client learns the size from HELLO, so it has to come again.
        if link.size() != size {
            return "the picture has a new size".into();
        }
        if let Some(line) = lock(&latency).report(Instant::now()) {
            (runtime.announce)(&line);
        }
        // Something else waiting must not wait for the next picture.
        let wait_ms = if link.aux.is_empty() { runtime.pull_timeout_ms } else { 0 };
        let Some(frame_result) = recv_frame(rx, queue_stats, wait_ms) else {
            return "no more frames".into();
        };
        let Some(frame) = frame_result else {
            if client_closed(&conn) {
                return "closed by the client".into();
            }
            if repair.update(false, Instant::now()) {
                request_keyframe();
            }
            stats.maybe_emit(fps_counter, &link.left_out, queue_stats, seq);
            if let Some(reason) = send_aux(&mut conn, &link.aux) {
                return reason;
            }
            continue;
        };
        // Left in the queue from before a new size.
        if frame.size != size {
            continue;
        }
        awaits_keyframe &= !frame.is_key;
        if awaits_keyframe {
            // Ask again if the request got lost.
            if repair.update(true, Instant::now()) {
                request_keyframe();
            }
            continue;
        }
        let (number, captured, handed) = (seq, frame.captured, Instant::now());
        let lost = match send_frame(&mut conn, runtime, frame, &mut seq, &mut stats, taken_over) {
            FrameSendOutcome::Sent => {
                if let Some(captured) = captured {
                    lock(&latency).sent(number, captured, handed);
                }
                false
            }
            FrameSendOutcome::Continue => true,
            FrameSendOutcome::Disconnect(reason) => return reason,
        };
        // One at most, so that pictures are not held back by more than that.
        if let Some(reason) = send_aux(&mut conn, &link.aux) {
            return reason;
        }
        if repair.update(lost, Instant::now()) {
            request_keyframe();
        }
        stats.maybe_emit(fps_counter, &link.left_out, queue_stats, seq);
    }
    "the stream stopped".into()
}

fn run_accept_loop(
    listener: &TcpListener,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    configured_write_timeout_ms: u32,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    touch: Option<&TouchInput>,
    // Read for each client: the panel makes a new key for each start.
    key: &dyn Fn() -> Option<String>,
    link: &Link,
) {
    let mut accept_log = LogThrottle::default();
    let mut door = Door::new();
    let mut warned = false;
    while !stop.load(Ordering::Acquire) {
        // Nobody is watching: the encoder goes on, so that the next client gets
        // what is on the screen now.
        while rx.try_recv().is_ok() {
            queue_stats.record_dequeue();
        }
        // Short, so that a client that just proved its key does not wait.
        let wait = Duration::from_millis(20);
        match accept_client(listener, runtime, configured_write_timeout_ms, stop, wait) {
            ConnectionOutcome::Connected(conn, address) => match key() {
                Some(key) => admit(&mut door, conn, address, &key, runtime, link, touch),
                // Without one, any program that reaches this port could watch.
                None => {
                    if !std::mem::replace(&mut warned, true) {
                        println!("[wbeam-framed] the panel gave no key, so nobody gets the picture: start the screen again from the panel");
                    }
                }
            },
            ConnectionOutcome::Retry => {}
            ConnectionOutcome::Failed(err) => {
                if accept_log.is_due(Instant::now()) {
                    eprintln!("[wbeam-framed] cannot take a client, trying again: {err}");
                }
                thread::sleep(ACCEPT_RETRY_PAUSE);
            }
        }
        let mut proven = door.next();
        while let Some(client) = proven.take() {
            // A device that lost its network connects again long before its old
            // connection is known to be dead, and takes its place.
            let mut taken_over = || {
                if proven.is_none() {
                    let now = Duration::ZERO;
                    if let ConnectionOutcome::Connected(conn, address) =
                        accept_client(listener, runtime, configured_write_timeout_ms, stop, now)
                    {
                        if let Some(key) = key() {
                            admit(&mut door, conn, address, &key, runtime, link, touch);
                        }
                    }
                    proven = door.next();
                }
                proven.is_some()
            };
            serve_client(client, runtime, request_keyframe, rx, last_keyframe, stop, fps_counter, queue_stats, touch, link, &mut taken_over);
        }
    }
}

/// Greet a new connection and let it prove the key beside the stream.
fn admit(
    door: &mut Door,
    conn: TcpStream,
    address: SocketAddr,
    key: &str,
    runtime: SenderRuntime,
    link: &Link,
    _touch: Option<&TouchInput>,
) {
    let size = link.size();
    let flags = HELLO_AUTH;
    // A replacement connection must prove the same key and still have a
    // current grant before Android can offer touch input.
    #[cfg(windows)]
    let flags = if _touch.is_some_and(|touch| touch.allowed(key)) {
        flags | super::HELLO_TOUCH
    } else {
        flags
    };
    door.admit(conn, address, key, size, |session_id| {
        runtime.hello(session_id, flags, size).to_vec()
    })
}

/// Announce the client and stream to it until it is gone.
fn serve_client(
    mut client: Client,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    touch: Option<&TouchInput>,
    link: &Link,
    taken_over: &mut dyn FnMut() -> bool,
) {
    let address = client.address;
    (runtime.announce)(&format!(
        "WBEAM_EVENT:{{\"event\":\"client_connected\",\"addr\":\"{address}\"}}"
    ));
    println!("[wbeam-framed] client connected: {address}");
    // Reads what the client sends until the session is over.
    if let (Some(decoder), Some(paste)) = (client.decoder.as_mut(), link.paster()) {
        decoder.on_clipboard(move |text| drop(paste.send(text)));
    }
    #[cfg(target_os = "linux")]
    let _reader = client.decoder.take().map(|decoder| match touch {
        Some(touch) => (touch.serve(&client.conn, decoder), None),
        None => (None, Listener::new(&client.conn, decoder)),
    });
    #[cfg(windows)]
    let _reader = touch.and_then(|touch| touch.serve(&client.conn, &mut client.decoder));
    #[cfg(windows)]
    let _feedback = client.decoder.take().and_then(|decoder| Listener::new(&client.conn, decoder));
    link.set_connected(true);
    run_client_session(
        client,
        runtime,
        request_keyframe,
        rx,
        last_keyframe,
        stop,
        fps_counter,
        queue_stats,
        link,
        taken_over,
    );
    link.set_connected(false);
}

// ── Sender thread ─────────────────────────────────────────────────────────────

/// Spawn the sender thread that:
/// 1. Listens on `port` for a single Android client.
/// 2. Sends HELLO on connection.
/// 3. Pulls frames from `appsink`, wraps them in WBTP headers, and sends them.
/// 4. Falls back to repeating the last keyframe when no new sample arrives.
/// 5. Exits when `stop` is set to `true`.
pub fn spawn_sender(
    appsink: gst_app::AppSink,
    listener: TcpListener,
    cfg: ResolvedConfig,
    stop: Arc<AtomicBool>,
    fps_counter: Arc<AtomicU64>,
    codec_flags: u8,
    touch: Option<TouchInput>,
    link: Arc<Link>,
    session_key: fn(u16) -> Option<String>,
    #[cfg(windows)] startup_sample: Option<gst::Sample>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let queue_capacity = sender_queue_capacity(cfg.stream_mode);
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(queue_capacity);
        let last_keyframe = Arc::new(Mutex::new(None::<CachedKeyframe>));
        let queue_stats = QueueStats::new();
        let runtime = SenderRuntime::new(cfg.fps, &cfg, cfg.stream_mode, codec_flags);

        #[cfg(windows)]
        if let Some(sample) = startup_sample {
            // The Windows encoder trial already consumed the first keyframe.
            let _ = producer_frame(sample, &last_keyframe, &link, runtime.announce);
        }
        let mut port = 0;
        if let Ok(address) = listener.local_addr() {
            println!("[wbeam-framed] listening on {address}");
            port = address.port();
        }
        let encoder_side = appsink.clone();
        let producer_handle = spawn_producer(
            appsink,
            runtime,
            stop.clone(),
            tx,
            last_keyframe.clone(),
            queue_stats.clone(),
            Arc::clone(&link),
        );

        // Acquire pairs with the Release store on the shutdown writer; cheaper
        // than SeqCst (avoids full fences on ARM/weak-order architectures).
        run_accept_loop(
            &listener,
            runtime,
            &|| request_keyframe(&encoder_side),
            cfg.write_timeout_ms,
            &rx,
            &last_keyframe,
            &stop,
            &fps_counter,
            &queue_stats,
            touch.as_ref(),
            &|| session_key(port),
            &link,
        );

        stop.store(true, Ordering::Release);
        // The producer may wait for room in the queue, which nobody makes now.
        drop(rx);
        let _ = producer_handle.join();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::wire::{tests::Signer, Decoder};
    use std::sync::Once;

    static GST_INIT: Once = Once::new();

    fn init_gst() {
        GST_INIT.call_once(|| {
            gst::init().expect("gst init");
        });
    }

    #[test]
    fn a_lost_frame_asks_for_one_keyframe_and_not_too_often() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut repair = KeyframeRepair::new(start);
        assert!(!repair.update(false, at(5_000)));
        assert!(repair.update(true, at(5_010)));
        assert!(!repair.update(false, at(9_000)));

        // A loss soon after a request is remembered until the next one is due.
        assert!(repair.update(true, at(9_100)));
        assert!(!repair.update(true, at(9_200)));
        assert!(!repair.update(false, at(10_000)));
        assert!(repair.update(false, at(10_100)));
    }

    #[test]
    fn a_frame_may_leave_the_queue_before_it_is_counted_in() {
        let stats = QueueStats::new();
        stats.record_dequeue();
        assert_eq!(stats.snapshot_and_reset(), (0, 0));
        stats.record_enqueue();
        assert_eq!(stats.snapshot_and_reset(), (0, 0));
        stats.record_enqueue();
        assert_eq!(stats.snapshot_and_reset(), (1, 1));
    }

    fn frame(is_key: bool, fill: u8, len: usize) -> EncodedFrame {
        EncodedFrame {
            pts_us: 0,
            captured: None,
            size: (0, 0),
            is_key,
            buffer: Arc::new(gst::Buffer::from_slice(vec![fill; len])),
        }
    }

    // WinSock loopback can buffer several MiB despite the small socket
    // options below. Each frame must exceed that window to test a stall.
    #[cfg(windows)]
    const PRESSURE_FRAME: usize = 8 * 1024 * 1024;
    #[cfg(unix)]
    const PRESSURE_FRAME: usize = 600_000;

    /// A connected pair whose sending side blocks within PRESSURE_FRAME.
    fn narrow_connection() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (host, _) = listener.accept().unwrap();
        #[cfg(windows)]
        {
            use windows_sys::Win32::Networking::WinSock::{SO_RCVBUF, SO_SNDBUF};
            assert_eq!(socket_buffer(&host, SO_SNDBUF, 32 * 1024), 0);
            assert_eq!(socket_buffer(&client, SO_RCVBUF, 32 * 1024), 0);
        }
        #[cfg(unix)]
        for (socket, option) in [(&host, libc::SO_SNDBUF), (&client, libc::SO_RCVBUF)] {
            let bytes: libc::c_int = 32 * 1024;
            let rc = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    &bytes as *const _ as *const libc::c_void,
                    std::mem::size_of_val(&bytes) as libc::socklen_t,
                )
            };
            assert_eq!(rc, 0);
        }
        host.set_write_timeout(Some(Duration::from_millis(40)))
            .unwrap();
        #[cfg(windows)]
        host.set_nonblocking(true).unwrap();
        (host, client)
    }

    /// Write until a client that does not read can take not one byte more.
    fn fill_up(mut host: &TcpStream) {
        let mut took_some = true;
        while took_some {
            took_some = false;
            // Linux 7 still takes a small write after it refused a larger one.
            for size in [4096, 64, 1] {
                while host.write(&vec![0u8; size]).is_ok() {
                    took_some = true;
                }
            }
            // What is on its way to the client frees room when it arrives.
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn test_runtime() -> SenderRuntime {
        SenderRuntime {
            stream_mode: StreamMode::Ultra,
            codec_flags: 0,
            fps: 60,
            frame_budget_ms: 17,
            pull_timeout_ms: 20,
            disconnect_on_timeout: false,
            announce: note,
        }
    }

    thread_local! {
        static ANNOUNCED: std::cell::RefCell<Vec<String>> = Default::default();
    }

    fn note(line: &str) {
        ANNOUNCED.with_borrow_mut(|lines| lines.push(line.to_string()));
    }

    /// The names of the events announced on this thread.
    fn announced() -> Vec<String> {
        ANNOUNCED.take()
            .iter()
            .map(|line| line.split('"').nth(3).unwrap().to_string())
            .collect()
    }

    /// Closes the socket with a reset, so that the next write to it fails.
    #[cfg(unix)]
    fn reset(client: TcpStream) {
        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        let rc = unsafe {
            libc::setsockopt(
                client.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                &linger as *const _ as *const libc::c_void,
                std::mem::size_of_val(&linger) as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0);
        drop(client);
        thread::sleep(Duration::from_millis(50));
    }

    fn serve(
        host: TcpStream,
        runtime: SenderRuntime,
        rx: &mpsc::Receiver<EncodedFrame>,
        stop: bool,
        request_keyframe: &dyn Fn() -> bool,
    ) {
        run_client_session(
            Client::new(host, "127.0.0.1:1".parse().unwrap(), 1, (0, 0)),
            runtime,
            request_keyframe,
            rx,
            &Arc::new(Mutex::new(None)),
            &Arc::new(AtomicBool::new(stop)),
            &Arc::new(AtomicU64::new(0)),
            &QueueStats::new(),
            &Link::default(),
            &mut || false,
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_client_gone_before_the_hello_is_announced_and_withdrawn() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (host, address) = listener.accept().unwrap();
        reset(client);
        serve_client(
            Client::new(host, address, 1, (0, 0)),
            test_runtime(),
            &|| true,
            &mpsc::sync_channel::<EncodedFrame>(1).1,
            &Arc::new(Mutex::new(None)),
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(AtomicU64::new(0)),
            &QueueStats::new(),
            None,
            &Link::default(),
            &mut || false,
        );
        assert_eq!(announced(), ["client_connected", "client_disconnected"]);
    }

    #[test]
    fn without_a_key_nobody_gets_anything() {
        use std::io::Read;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let sender = thread::spawn(move || {
            let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
            run_accept_loop(
                &listener,
                test_runtime(),
                &|| true,
                1_000,
                &rx,
                &Arc::new(Mutex::new(None)),
                &stopped,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                None,
                &|| None,
                &Link::default(),
            );
            announced()
        });
        for _ in 0..2 {
            let mut client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            assert_eq!(client.read(&mut [0u8; 64]).unwrap(), 0, "something for nobody's key");
        }
        stop.store(true, Ordering::Release);
        assert!(sender.join().unwrap().is_empty());
    }

    #[test]
    fn a_client_dropped_after_a_timeout_is_announced_as_gone() {
        init_gst();
        let (host, _client) = narrow_connection();
        let filler = host.try_clone().unwrap();
        // Asked for right after the hello: from then on nothing fits any more.
        let fill = move || {
            fill_up(&filler);
            true
        };
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
        tx.send(frame(true, 1, 1_000)).unwrap();
        // So that a frame that was sent after all ends the session too.
        drop(tx);
        // Not Ultra, which throws away what was queued before the client came.
        let runtime = SenderRuntime {
            stream_mode: StreamMode::Stable,
            disconnect_on_timeout: true,
            ..test_runtime()
        };
        serve(host, runtime, &rx, false, &fill);
        let lines = ANNOUNCED.take();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("client_disconnected"), "{lines:?}");
        assert!(lines[0].contains("did not take a frame in time"), "{lines:?}");
    }

    #[test]
    fn a_session_that_ends_with_the_stream_is_announced_as_over() {
        for stop in [false, true] {
            let (host, _client) = narrow_connection();
            let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
            // No more frames will come.
            drop(tx);
            serve(host, test_runtime(), &rx, stop, &|| true);
            assert_eq!(announced(), ["client_disconnected"], "stop={stop}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_failing_poll_is_logged_no_more_than_once_a_second() {
        const CHILD: &str = "WBEAM_TEST_POLL_FAILS";
        if std::env::var_os(CHILD).is_some() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            // With no descriptor allowed at all, poll() refuses to watch one.
            // The limit is for the whole process, hence a process of its own.
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            unsafe {
                assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
                limit.rlim_cur = 0;
                assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
            }
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let sender = thread::spawn(move || {
                let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
                run_accept_loop(
                    &listener,
                    test_runtime(),
                    &|| true,
                    1_000,
                    &rx,
                    &Arc::new(Mutex::new(None)),
                    &stopped,
                    &Arc::new(AtomicU64::new(0)),
                    &QueueStats::new(),
                    None,
                    &|| None,
                    &Link::default(),
                );
            });
            thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Release);
            sender.join().unwrap();
            return;
        }
        // The path of this test without the name of the crate.
        let (_, module) = module_path!().split_once("::").unwrap();
        let name = format!("{module}::a_failing_poll_is_logged_no_more_than_once_a_second");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let errors = String::from_utf8_lossy(&child.stderr)
            .lines()
            .filter(|line| line.contains("os error 22"))
            .count();
        assert_eq!(errors, 1);
    }

    /// Sequence number, keyframe flag and payload of the next frame.
    fn read_frame(client: &mut TcpStream) -> (u32, bool, Vec<u8>) {
        use std::io::Read;
        let mut header = [0u8; 22];
        client.read_exact(&mut header).unwrap();
        assert_eq!(&header[0..4], b"WBTP", "lost the frame boundary");
        let seq = u32::from_be_bytes(header[6..10].try_into().unwrap());
        let len = u32::from_be_bytes(header[18..22].try_into().unwrap());
        let mut payload = vec![0u8; len as usize];
        client.read_exact(&mut payload).unwrap();
        (seq, header[5] & 0x02 != 0, payload)
    }

    #[test]
    fn large_keyframes_at_sixty_megabit_lose_no_frame_on_a_faster_link() {
        use std::io::Read;
        init_gst();
        let megabit = 200.0;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (host, _) = listener.accept().unwrap();
        limit_send_buffer(&host);
        host.set_write_timeout(Some(Duration::from_millis(34))).unwrap();
        // Reads as a device on a link of this speed takes it.
        let reader = thread::spawn(move || {
            let mut greeting = [0u8; 24];
            client.read_exact(&mut greeting).unwrap();
            assert_eq!(&greeting[0..4], b"WBS1");
            let mut header = [0u8; 22];
            let (mut began, mut bytes, mut frames) = (None, 0, 0);
            while client.read_exact(&mut header).is_ok() {
                assert_eq!(&header[0..4], b"WBTP", "lost the frame boundary");
                let mut payload = vec![0; u32::from_be_bytes(header[18..22].try_into().unwrap()) as usize];
                client.read_exact(&mut payload).unwrap();
                let began = *began.get_or_insert_with(Instant::now);
                (bytes, frames) = (bytes + payload.len(), frames + 1);
                let due = Duration::from_secs_f64(bytes as f64 * 8.0 / (megabit * 1e6));
                thread::sleep(due.saturating_sub(began.elapsed()));
            }
            (frames, began.map(|began| began.elapsed()))
        });
        let (tx, rx) = mpsc::sync_channel(sender_queue_capacity(StreamMode::Ultra));
        let stats = QueueStats::new();
        let queued = stats.clone();
        let running = Arc::new(AtomicBool::new(false));
        // Sixty pictures a second, one in sixty a keyframe of a megabyte: 60 Mbit/s.
        let producer = thread::spawn(move || {
            // After the client session has started.
            let began = Instant::now() + Duration::from_millis(100);
            for number in 0..240u32 {
                thread::sleep((began + Duration::from_secs(1) * number / 60).saturating_duration_since(Instant::now()));
                let key = number % 60 == 0;
                let size = if key { 1_000_000 } else { 110_000 };
                enqueue_frame(&tx, frame(key, 1, size), &running, &queued);
            }
        });
        run_client_session(
            Client::new(host, "127.0.0.1:1".parse().unwrap(), 1, (0, 0)),
            test_runtime(),
            &|| true,
            &rx,
            &Arc::new(Mutex::new(None)),
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(AtomicU64::new(0)),
            &stats,
            &Link::default(),
            &mut || false,
        );
        // A producer that fills a queue nobody reads would wait for ever.
        drop(rx);
        producer.join().unwrap();
        let (frames, took) = reader.join().unwrap();
        assert_eq!(frames, 240);
        // Four seconds of pictures, not held back by the send buffer.
        assert!(took.unwrap() < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn a_slow_client_that_keeps_reading_is_not_disconnected() {
        use std::io::Read;
        init_gst();
        let (mut host, mut client) = narrow_connection();
        // The frame is on its way for longer than a stall may last.
        let reader = thread::spawn(move || {
            let mut left = 22 + PRESSURE_FRAME;
            let mut piece = vec![0u8; PRESSURE_FRAME / 40];
            while left > 0 {
                let take = left.min(piece.len());
                client.read_exact(&mut piece[..take]).unwrap();
                left -= take;
                thread::sleep(Duration::from_millis(50));
            }
        });
        let (mut seq, mut stats) = (0, SessionStats::new());
        let started_at = Instant::now();
        let frame = frame(true, 1, PRESSURE_FRAME);
        let outcome = send_frame(&mut host, test_runtime(), frame, &mut seq, &mut stats, &mut || false);
        assert!(matches!(outcome, FrameSendOutcome::Sent));
        assert!(started_at.elapsed() > PARTIAL_FRAME_GRACE);
        reader.join().unwrap();
    }

    #[test]
    fn a_short_stall_in_a_frame_does_not_corrupt_the_stream() {
        init_gst();
        let (mut host, mut client) = narrow_connection();
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            (0..3).map(|_| read_frame(&mut client)).collect::<Vec<_>>()
        });
        let (mut seq, mut stats) = (0, SessionStats::new());
        for fill in 1..=3u8 {
            let outcome = send_frame(
                &mut host,
                test_runtime(),
                frame(fill == 1, fill, PRESSURE_FRAME),
                &mut seq,
                &mut stats,
                &mut || false,
            );
            assert!(matches!(outcome, FrameSendOutcome::Sent));
        }
        for (index, (seq, _, payload)) in reader.join().unwrap().into_iter().enumerate() {
            assert_eq!(seq as usize, index);
            assert!(payload.iter().all(|byte| *byte as usize == index + 1));
        }
    }

    #[test]
    fn a_client_stuck_in_the_middle_of_a_frame_is_disconnected() {
        init_gst();
        for is_key in [false, true] {
            let (mut host, _client) = narrow_connection();
            let (mut seq, mut stats) = (0, SessionStats::new());
            let started_at = Instant::now();
            let outcome = send_frame(
                &mut host,
                test_runtime(),
                frame(is_key, 1, PRESSURE_FRAME),
                &mut seq,
                &mut stats,
                &mut || false,
            );
            assert!(matches!(outcome, FrameSendOutcome::Disconnect(_)));
            assert!(started_at.elapsed() < PARTIAL_FRAME_GRACE * 5);
            assert_eq!(seq, 0);
        }
    }

    #[test]
    fn a_client_that_accepts_nothing_is_disconnected_after_a_while() {
        init_gst();
        let (mut host, _client) = narrow_connection();
        // Fill both socket buffers between frames.
        fill_up(&host);
        let (mut seq, mut stats) = (0, SessionStats::new());
        let mut send = |stats: &mut SessionStats| {
            send_frame(
                &mut host,
                test_runtime(),
                frame(false, 1, 1_000),
                &mut seq,
                stats,
                &mut || false,
            )
        };
        // As if it had taken nothing for all but the last moment of the limit.
        stats.stalled_since =
            Some(Instant::now() - STALLED_CLIENT_LIMIT + Duration::from_millis(300));
        let started_at = Instant::now();
        assert!(matches!(send(&mut stats), FrameSendOutcome::Disconnect(_)));
        assert!(started_at.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn on_a_static_screen_a_new_client_gets_a_picture_and_a_closed_one_leaves() {
        init_gst();
        use std::io::Read;
        // Kept open and silent: no frame follows, as on a static screen.
        let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let cached = frame(true, 7, 5_000);
        let last_keyframe = Arc::new(Mutex::new(Some(CachedKeyframe {
            size: (0, 0),
            pts_us: 0,
            buffer: cached.buffer,
        })));
        let stop = Arc::new(AtomicBool::new(false));
        let keyframe_requests = Arc::new(AtomicU64::new(0));

        for client_number in 1..=2 {
            let (host, mut client) = narrow_connection();
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let reader = thread::spawn(move || {
                let mut hello = [0u8; 24];
                client.read_exact(&mut hello).unwrap();
                assert_eq!(&hello[0..4], b"WBS1");
                read_frame(&mut client)
                // The client is dropped, and with it the connection.
            });

            let requests = keyframe_requests.clone();
            let request = move || {
                requests.fetch_add(1, Ordering::Relaxed);
                true
            };
            let started_at = Instant::now();
            run_client_session(
                Client::new(host, "127.0.0.1:1".parse().unwrap(), 1, (0, 0)),
                test_runtime(),
                &request,
                &rx,
                &last_keyframe,
                &stop,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                &Link::default(),
                &mut || false,
            );
            assert!(started_at.elapsed() < Duration::from_secs(2));
            let (seq, is_key, payload) = reader.join().unwrap();
            assert_eq!((seq, is_key, payload.len()), (0, true, 5_000));
            assert_eq!(keyframe_requests.load(Ordering::Relaxed), client_number);
        }
    }

    const KEY: &str = "00112233445566778899aabbccddeeff";

    fn keyed() -> Option<String> {
        Some(KEY.to_string())
    }

    /// Proves the key and takes the proof of the computer. The HELLO.
    fn join(client: &mut TcpStream) -> [u8; 24] {
        use std::io::Read;
        let mut hello = [0u8; 24];
        client.read_exact(&mut hello).unwrap();
        let session_id = u64::from_be_bytes(hello[8..16].try_into().unwrap());
        client.write_all(&Signer::new(KEY, session_id).seal(&[0, 0, 1, 3])).unwrap();
        computer_proof(client);
        hello
    }

    fn computer_proof(client: &mut TcpStream) -> Vec<u8> {
        use std::io::Read;
        let mut frame = [0u8; 22 + 17];
        client.read_exact(&mut frame).unwrap();
        assert_eq!((frame[5], &frame[18..23]), (0x08, &[0, 0, 0, 17, 0][..]), "not the proof");
        frame[23..].to_vec()
    }

    /// HELLO, then the proof if a `key` is given. Returns the flags of HELLO.
    fn greet(client: &mut TcpStream, key: Option<&str>) -> u8 {
        use std::io::Read;
        let mut hello = [0u8; 24];
        client.read_exact(&mut hello).unwrap();
        assert_eq!(&hello[..5], b"WBS1\x03");
        if let Some(key) = key {
            let session_id = u64::from_be_bytes(hello[8..16].try_into().unwrap());
            client.write_all(&Signer::new(key, session_id).seal(&[0, 0, 1, 3])).unwrap();
        }
        hello[5]
    }

    #[test]
    fn a_client_without_the_key_gets_no_picture_and_keeps_nobody_out() {
        use std::io::Read;
        init_gst();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let connect = move || {
            let client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            client
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let link = Arc::new(Link::default());
        let served = Arc::clone(&link);
        let sender = thread::spawn(move || {
            let last_keyframe = Arc::new(Mutex::new(Some(CachedKeyframe {
                size: (0, 0),
                pts_us: 0,
                buffer: frame(true, 7, 500).buffer,
            })));
            // As if a frame came from the encoder whenever one is asked for.
            let request = move || {
                let sent = EncodedFrame { captured: Some(Instant::now()), ..frame(true, 8, 500) };
                tx.try_send(sent).is_ok()
            };
            run_accept_loop(
                &listener,
                test_runtime(),
                &request,
                1_000,
                &rx,
                &last_keyframe,
                &stopped,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                None,
                &|| Some(KEY.to_string()),
                &served,
            );
            announced()
        });

        let connected_at = Instant::now();
        let mut silent = connect();
        assert_eq!(greet(&mut silent, None) & HELLO_AUTH, HELLO_AUTH);
        let mut wrong = connect();
        greet(&mut wrong, Some(&KEY.replace("00", "01")));
        assert_eq!(wrong.read(&mut [0u8; 64]).unwrap(), 0, "a picture for a wrong key");

        let mut client = connect();
        let mut hello = [0u8; 24];
        client.read_exact(&mut hello).unwrap();
        // Silent ones that come between its HELLO and its proof do not push it out.
        let _others: Vec<TcpStream> = (0..16)
            .map(|_| {
                let mut other = connect();
                greet(&mut other, None);
                other
            })
            .collect();
        let session_id = u64::from_be_bytes(hello[8..16].try_into().unwrap());
        client.write_all(&Signer::new(KEY, session_id).seal(&[0, 0, 1, 3])).unwrap();
        // HMAC-SHA256(key, "computer" and the session), as the app checks it.
        assert_eq!(computer_proof(&mut client), Decoder::new(KEY, session_id).computer_proof());
        let (seq, _, payload) = read_frame(&mut client);
        assert!(connected_at.elapsed() < Duration::from_secs(3), "the silent one held it up");
        assert!(link.connected());
        assert_eq!((seq, payload[0]), (0, 7));
        link.aux.clipboard("text");
        // A picture and the text, in either order; the text is not counted.
        let mut aux = None;
        let mut next = 1;
        while aux.is_none() || next < 2 {
            let mut header = [0u8; 22];
            client.read_exact(&mut header).unwrap();
            let mut payload = vec![0u8; u32::from_be_bytes(header[18..22].try_into().unwrap()) as usize];
            client.read_exact(&mut payload).unwrap();
            if header[5] == 0x08 {
                assert_eq!(header[6..10], [0; 4]);
                aux = Some(payload);
            } else {
                assert_eq!(u32::from_be_bytes(header[6..10].try_into().unwrap()), next);
                next += 1;
            }
        }
        assert_eq!(aux.unwrap(), b"\x01text");

        // The silent one is closed in the end.
        assert_eq!(silent.read(&mut [0u8; 64]).unwrap(), 0);
        assert!(connected_at.elapsed() >= Duration::from_secs(4));
        stop.store(true, Ordering::Release);
        drop(client);
        let lines = sender.join().unwrap();
        assert_eq!(lines, ["client_connected", "client_disconnected"], "only the one with the key counts");
    }

    #[test]
    fn a_device_that_connects_again_takes_the_place_of_its_silent_connection() {
        use std::io::Read;
        init_gst();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        // A still screen: nothing is sent that would show the first one is gone.
        let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let sender = thread::spawn(move || {
            let last_keyframe = Arc::new(Mutex::new(Some(CachedKeyframe {
                size: (0, 0),
                pts_us: 0,
                buffer: frame(true, 7, 500).buffer,
            })));
            run_accept_loop(
                &listener,
                test_runtime(),
                &|| true,
                1_000,
                &rx,
                &last_keyframe,
                &stopped,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                None,
                &keyed,
                &Link::default(),
            );
        });
        let connect = || {
            let mut client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            join(&mut client);
            assert_eq!(read_frame(&mut client).2[0], 7);
            client
        };
        let mut gone = connect();
        let _back = connect();
        assert_eq!(gone.read(&mut [0u8; 64]).unwrap(), 0, "the old connection stays");
        stop.store(true, Ordering::Release);
        sender.join().unwrap();
    }

    #[test]
    fn after_a_new_size_the_client_connects_again_and_learns_it() {
        use std::io::Read;
        init_gst();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let connect = || {
            let mut client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let hello = join(&mut client);
            let side = |at: usize| u16::from_be_bytes([hello[at], hello[at + 1]]);
            (client, (side(16), side(18)))
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let link = Arc::new(Link::new(640, 400));
        let served = Arc::clone(&link);
        let last_keyframe = Arc::new(Mutex::new(None));
        let cached = Arc::clone(&last_keyframe);
        let sender = thread::spawn(move || {
            let (runtime, stats) = (test_runtime(), QueueStats::new());
            let frames = Arc::new(AtomicU64::new(0));
            run_accept_loop(
                &listener, runtime, &|| true, 1_000, &rx, &cached, &stopped, &frames, &stats,
                None, &keyed, &served,
            );
        });

        let (mut first, size) = connect();
        assert_eq!(size, (640, 400));
        // The first picture of the new size comes from the encoder.
        let caps = gst::Caps::builder("video/x-h264")
            .field("width", 800)
            .field("height", 500)
            .build();
        let picture = gst::Buffer::from_slice(vec![9u8; 100]);
        let sample = gst::Sample::builder().buffer(&picture).caps(&caps).build();
        producer_frame(sample, &last_keyframe, &link, note).unwrap();
        assert_eq!(announced(), ["size"]);
        assert_eq!(first.read(&mut [0u8; 64]).unwrap(), 0, "the old client stayed");

        let (mut second, size) = connect();
        assert_eq!(size, (800, 500));
        assert_eq!(read_frame(&mut second).2, vec![9u8; 100]);
        stop.store(true, Ordering::Release);
        drop(second);
        sender.join().unwrap();
    }

    #[test]
    fn a_new_client_gets_no_picture_that_builds_on_one_it_never_saw() {
        init_gst();
        let (host, mut client) = narrow_connection();
        let reader = thread::spawn(move || {
            use std::io::Read;
            client.read_exact(&mut [0u8; 24]).unwrap();
            [read_frame(&mut client), read_frame(&mut client)]
        });
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        // Stable keeps what is queued: two changes of an old picture, then a
        // full one and a change of it.
        for (is_key, fill) in [(false, 1), (false, 2), (true, 3), (false, 4)] {
            tx.send(frame(is_key, fill, 100)).unwrap();
        }
        drop(tx);
        let runtime = SenderRuntime { stream_mode: StreamMode::Stable, ..test_runtime() };
        serve(host, runtime, &rx, false, &|| true);
        let [first, second] = reader.join().unwrap();
        assert_eq!((first.0, first.1, first.2[0]), (0, true, 3));
        assert_eq!((second.0, second.1, second.2[0]), (1, false, 4));
    }

    #[test]
    #[cfg(unix)]
    fn a_failing_accept_does_not_end_the_sender() {
        use std::os::fd::AsRawFd;
        init_gst();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // From now on accept() fails, as it does without a free file descriptor.
        assert_eq!(unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RD) }, 0);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let sender = thread::spawn(move || {
            let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
            run_accept_loop(
                &listener,
                test_runtime(),
                &|| true,
                1_000,
                &rx,
                &Arc::new(Mutex::new(None)),
                &stopped,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                None,
                &|| None,
                &Link::default(),
            );
        });
        thread::sleep(Duration::from_millis(300));
        assert!(!sender.is_finished(), "the sender gave up");
        stop.store(true, Ordering::Release);
        sender.join().unwrap();
    }

    #[test]
    fn a_repeating_error_is_logged_once_a_second() {
        let start = Instant::now();
        let mut log = LogThrottle::default();
        let due: Vec<bool> = [0, 100, 999, 1_000, 1_500, 2_000]
            .into_iter()
            .map(|ms| log.is_due(start + Duration::from_millis(ms)))
            .collect();
        assert_eq!(due, [true, false, false, true, false, true]);
    }

    #[test]
    fn a_slow_client_gets_every_picture_up_to_the_newest() {
        use gstreamer::prelude::*;
        init_gst();
        let make = |name: &str| gst::ElementFactory::make(name).build().unwrap();
        let (src, sink) = (make("appsrc"), make("appsink"));
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&src, &sink]).unwrap();
        src.link(&sink).unwrap();
        let src = src.dynamic_cast::<gstreamer_app::AppSrc>().unwrap();
        let sink = sink.dynamic_cast::<gst_app::AppSink>().unwrap();
        sink.set_sync(false);
        sink.set_max_buffers(1);
        pipeline.set_state(gst::State::Playing).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        // The mode that used to throw frames away.
        let runtime = SenderRuntime { stream_mode: StreamMode::Ultra, ..test_runtime() };
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(sender_queue_capacity(StreamMode::Ultra));
        let last_keyframe = Arc::new(Mutex::new(None));
        let (stats, link) = (QueueStats::new(), Arc::new(Link::default()));
        let producer = spawn_producer(
            sink,
            runtime,
            stop.clone(),
            tx,
            last_keyframe.clone(),
            stats.clone(),
            link.clone(),
        );
        let stopped = stop.clone();
        let writer = thread::spawn(move || {
            let frames = Arc::new(AtomicU64::new(0));
            run_accept_loop(
                &listener, runtime, &|| true, 30, &rx, &last_keyframe, &stopped, &frames, &stats,
                None, &keyed, &link,
            );
        });

        let mut client = TcpStream::connect(address).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        join(&mut client);
        thread::sleep(Duration::from_millis(100));
        // Far more than the socket takes while the client does not read.
        for n in 0..30u8 {
            let mut picture = gst::Buffer::from_slice(vec![n; 600_000]);
            if n > 0 {
                picture.get_mut().unwrap().set_flags(gst::BufferFlags::DELTA_UNIT);
            }
            src.push_buffer(picture).unwrap();
        }
        thread::sleep(Duration::from_millis(500));
        for n in 0..30u8 {
            let (seq, _, payload) = read_frame(&mut client);
            assert_eq!((seq, payload[0]), (u32::from(n), n));
        }
        stop.store(true, Ordering::Release);
        drop(client);
        writer.join().unwrap();
        pipeline.set_state(gst::State::Null).unwrap();
        producer.join().unwrap();
    }

    #[test]
    fn enqueue_blocking_mode_stops_when_requested() {
        init_gst();
        let (tx, _rx) = mpsc::sync_channel::<EncodedFrame>(1);
        let queue_stats = QueueStats::new();
        let stop = Arc::new(AtomicBool::new(false));
        let first = EncodedFrame {
            pts_us: 1,
            captured: None,
            size: (0, 0),
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![1u8])),
        };
        let second = EncodedFrame {
            pts_us: 2,
            captured: None,
            size: (0, 0),
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![2u8])),
        };

        assert!(enqueue_frame(&tx, first, &stop, &queue_stats));
        stop.store(true, Ordering::Release);
        assert!(!enqueue_frame(&tx, second, &stop, &queue_stats));
    }

    #[test]
    fn a_stream_stops_while_pictures_wait_for_a_slow_device() {
        use clap::Parser;
        use gstreamer::prelude::*;
        use std::io::Read;

        init_gst();
        let pipeline = gst::parse::launch(
            "videotestsrc is-live=true ! video/x-raw,format=GRAY8,width=640,height=480,framerate=60/1 \
             ! appsink name=pictures max-buffers=1 drop=true sync=false",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let appsink = pipeline.by_name("pictures").and_then(|sink| sink.downcast().ok()).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let listener = crate::transport::listen(0).unwrap();
        let mut device = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let backend = if cfg!(windows) { "windows" } else { "evdi" };
        let args = crate::cli::Args::parse_from(["wbeamd-streamer", "--capture-backend", backend]);
        let mut cfg = crate::cli::resolve_profile(&args).unwrap();
        cfg.stream_mode = StreamMode::Quality;
        let stop = Arc::new(AtomicBool::new(false));
        let link = Arc::new(Link::new(640, 480));
        let sender = spawn_sender(
            appsink,
            listener,
            cfg,
            Arc::clone(&stop),
            Arc::default(),
            0,
            None,
            Arc::clone(&link),
            |_| keyed(),
            #[cfg(windows)]
            None,
        );
        // Establish a real session before throttling it. A client without a
        // proof never gets a frame and cannot exercise a full send queue.
        device.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        join(&mut device);
        assert_eq!(read_frame(&mut device).2.len(), 640 * 480);
        // Stop reading until the producer finds the send queue full. Stop at
        // that point, before a stalled connection would end the stream itself.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !link.queue_full.load(Ordering::Acquire) {
            assert!(link.connected(), "the device left before the queue filled");
            assert!(Instant::now() < deadline, "the send queue did not fill");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(link.connected(), "the slow device was disconnected before stop");
        stop.store(true, Ordering::Release);
        // The sender can finish its in-flight frame and release the producer.
        let reader = thread::spawn(move || {
            let mut chunk = vec![0; 64 * 1024];
            while device.read(&mut chunk).is_ok_and(|count| count > 0) {}
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !sender.is_finished() {
            assert!(Instant::now() < deadline, "the stream does not stop");
            thread::sleep(Duration::from_millis(20));
        }
        pipeline.set_state(gst::State::Null).unwrap();
        sender.join().unwrap();
        reader.join().unwrap();
    }
}
