//! WBTP framing and TCP sender.
//!
//! The sender thread blocks on `TcpListener::accept`, drains the `AppSink`,
//! frames each buffer, and writes it over TCP.

use std::io::{self, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(windows)]
use std::os::windows::io::{AsRawSocket, RawSocket};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gstreamer as gst;
use gstreamer_app as gst_app;
use rand::Rng;

use crate::cli::ResolvedConfig;
use crate::cli::StreamMode;
use crate::input::TouchInput;
use crate::packetize::{build_header, build_hello, send_all_vectored};
use crate::pipeline::request_keyframe;

use super::{HELLO_CODEC_PNG, HELLO_TOUCH};

/// How long a frame that is partly on the wire may take to finish. Dropping
/// the rest is no option: the client would read the next frame's header as
/// picture data. Disconnecting at once would turn every hiccup into a reconnect.
const PARTIAL_FRAME_GRACE: Duration = Duration::from_secs(1);
/// A client that accepts no data for this long is hung. Disconnect it, so that
/// it does not keep the only slot.
const STALLED_CLIENT_LIMIT: Duration = Duration::from_secs(3);

#[derive(Clone)]
struct CachedKeyframe {
    pts_us: u64,
    buffer: Arc<gst::Buffer>,
}

struct EncodedFrame {
    pts_us: u64,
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
    drops: Arc<AtomicU64>,
    /// A frame was dropped since the client session last looked.
    lost: Arc<AtomicBool>,
    /// Below zero for a moment when the writer takes a frame out before the
    /// other thread has counted it in.
    depth: Arc<AtomicI64>,
    peak: Arc<AtomicU64>,
}

impl QueueStats {
    fn new() -> Self {
        Self {
            drops: Arc::new(AtomicU64::new(0)),
            lost: Arc::new(AtomicBool::new(false)),
            depth: Arc::new(AtomicI64::new(0)),
            peak: Arc::new(AtomicU64::new(0)),
        }
    }

    fn record_enqueue(&self) {
        let depth = self.depth.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(depth.max(0) as u64, Ordering::Relaxed);
    }

    fn record_drop(&self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
        self.lost.store(true, Ordering::Relaxed);
    }

    fn take_lost(&self) -> bool {
        self.lost.swap(false, Ordering::Relaxed)
    }

    fn record_dequeue(&self) {
        self.depth.fetch_sub(1, Ordering::Relaxed);
    }

    fn snapshot_and_reset(&self) -> (u64, u64, u64) {
        let depth = self.depth.load(Ordering::Relaxed).max(0) as u64;
        let peak = self.peak.swap(depth, Ordering::Relaxed);
        let drops = self.drops.swap(0, Ordering::Relaxed);
        (depth, peak, drops)
    }
}

#[derive(Clone, Copy)]
struct SenderRuntime {
    stream_mode: StreamMode,
    codec_flags: u8,
    fps: u32,
    is_png_stream: bool,
    frame_budget_ms: u64,
    pull_timeout_ms: u64,
    disconnect_on_timeout: bool,
    width: u32,
    height: u32,
    /// Where lines for the daemon go.
    announce: fn(&str),
}

impl SenderRuntime {
    fn new(fps: u32, cfg: &ResolvedConfig, stream_mode: StreamMode, codec_flags: u8) -> Self {
        let fps = fps.max(1);
        let is_png_stream = (codec_flags & HELLO_CODEC_PNG) != 0;
        let frame_budget_ms = ((1_000u64 + (fps as u64 - 1)) / fps as u64).max(1);
        let pull_timeout_ms = if cfg.pull_timeout_ms > 0 {
            cfg.pull_timeout_ms as u64
        } else {
            match stream_mode {
                StreamMode::Ultra => {
                    if is_png_stream {
                        frame_budget_ms.clamp(10, 80)
                    } else {
                        frame_budget_ms.clamp(2, 20)
                    }
                }
                StreamMode::Stable => frame_budget_ms.clamp(10, 50),
                StreamMode::Quality => frame_budget_ms.clamp(20, 120),
            }
        };

        Self {
            stream_mode,
            codec_flags,
            fps,
            is_png_stream,
            frame_budget_ms,
            pull_timeout_ms,
            disconnect_on_timeout: cfg.disconnect_on_timeout,
            width: cfg.width,
            height: cfg.height,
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
            StreamMode::Ultra => Some(if self.is_png_stream {
                self.frame_budget_ms.clamp(80, 500)
            } else {
                (self.frame_budget_ms.saturating_mul(2)).clamp(20, 80)
            }),
            StreamMode::Stable => Some((self.frame_budget_ms.saturating_mul(4)).clamp(40, 200)),
            StreamMode::Quality => {
                if self.is_png_stream {
                    Some((self.frame_budget_ms.saturating_mul(4)).clamp(80, 500))
                } else {
                    None
                }
            }
        }
    }
}

struct SessionStats {
    frames: u64,
    dropped: u64,
    send_timeouts: u64,
    soft_timeout_key: u64,
    soft_timeout_delta: u64,
    key_retry_ok: u64,
    key_retry_fail: u64,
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
            key_retry_ok: 0,
            key_retry_fail: 0,
            started_at: Instant::now(),
            stalled_since: None,
        }
    }

    fn maybe_emit(&mut self, fps_counter: &Arc<AtomicU64>, queue_stats: &QueueStats, seq: u32) {
        let elapsed = self.started_at.elapsed().as_secs_f64();
        if elapsed < 1.0 {
            return;
        }

        let sent_fps = self.frames as f64 / elapsed;
        let pipe_fps = fps_counter.swap(0, Ordering::Relaxed);
        let (qdepth, qpeak, qdrop) = queue_stats.snapshot_and_reset();
        println!(
            "[wbeam-framed] pipeline_fps={pipe_fps} sender_fps={sent_fps:.1} timeout_misses={} send_timeouts={} timeout_key={} timeout_delta={} key_retry_ok={} key_retry_fail={} queue_depth={qdepth} queue_peak={qpeak} queue_drops={qdrop} seq={seq}",
            self.dropped,
            self.send_timeouts,
            self.soft_timeout_key,
            self.soft_timeout_delta,
            self.key_retry_ok,
            self.key_retry_fail
        );
        println!(
            "WBEAM_EVENT:{{\"event\":\"transport_stats\",\"pipeline_fps\":{pipe_fps},\"sender_fps\":{sent_fps:.1},\"timeout_misses\":{},\"send_timeouts\":{},\"timeout_key\":{},\"timeout_delta\":{},\"key_retry_ok\":{},\"key_retry_fail\":{},\"queue_depth\":{qdepth},\"queue_peak\":{qpeak},\"queue_drops\":{qdrop},\"seq\":{seq}}}",
            self.dropped,
            self.send_timeouts,
            self.soft_timeout_key,
            self.soft_timeout_delta,
            self.key_retry_ok,
            self.key_retry_fail
        );
        self.frames = 0;
        self.dropped = 0;
        self.send_timeouts = 0;
        self.soft_timeout_key = 0;
        self.soft_timeout_delta = 0;
        self.key_retry_ok = 0;
        self.key_retry_fail = 0;
        self.started_at = Instant::now();
    }
}

enum ConnectionOutcome {
    Retry,
    Connected(TcpStream),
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

enum KeyframeRetryOutcome {
    Recovered,
    Dropped,
    Failed(io::Error),
}

enum WriteOutcome {
    Complete,
    /// Timed out before the first byte; the frame can be dropped or retried.
    NothingSent,
    /// The connection is unusable, or a frame was cut off in the middle.
    Failed(io::Error),
}

fn write_frame(conn: &mut TcpStream, header: &[u8], payload: &[u8]) -> WriteOutcome {
    let started_at = Instant::now();
    let mut sent = 0usize;
    loop {
        let err = match send_all_vectored(conn, header, payload, &mut sent) {
            Ok(()) => return WriteOutcome::Complete,
            Err(err) => err,
        };
        match err.kind() {
            ErrorKind::Interrupted => {}
            ErrorKind::WouldBlock | ErrorKind::TimedOut if sent == 0 => {
                return WriteOutcome::NothingSent;
            }
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                if started_at.elapsed() >= PARTIAL_FRAME_GRACE {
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
fn client_closed(conn: &TcpStream, _has_input_reader: bool) -> bool {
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
fn client_closed(conn: &TcpStream, has_input_reader: bool) -> bool {
    use windows_sys::Win32::Networking::WinSock::{POLLERR, POLLHUP, POLLNVAL, POLLRDNORM};

    let ready = match poll_socket(conn.as_raw_socket(), 0) {
        Ok(ready) => ready,
        Err(err) => return err.kind() != ErrorKind::Interrupted,
    };
    if ready & (POLLERR | POLLHUP | POLLNVAL) != 0 {
        return true;
    }
    // An input reader may consume the pending bytes before a blocking peek.
    // WSAPoll's terminal flags are safe to check while that reader is active.
    if has_input_reader || ready & POLLRDNORM == 0 {
        return false;
    }
    match conn.peek(&mut [0u8; 1]) {
        Ok(bytes) => bytes == 0,
        Err(err) => !matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock),
    }
}

enum QueueMode {
    DropWhenFull { awaiting_keyframe: bool },
    BlockWhenFull,
}

impl SenderRuntime {
    fn queue_mode(self) -> QueueMode {
        match self.stream_mode {
            StreamMode::Ultra => QueueMode::DropWhenFull {
                awaiting_keyframe: false,
            },
            StreamMode::Stable | StreamMode::Quality => QueueMode::BlockWhenFull,
        }
    }
}

fn producer_frame(
    sample: gst::Sample,
    codec_flags: u8,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
) -> Option<EncodedFrame> {
    let buf = sample.buffer()?;
    let pts_us = buf.pts().map(|t| t.useconds()).unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0)
    });
    let is_key =
        (codec_flags & HELLO_CODEC_PNG) != 0 || !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
    let buffer = Arc::new(buf.to_owned());
    if is_key {
        if let Ok(mut guard) = last_keyframe.lock() {
            *guard = Some(CachedKeyframe {
                pts_us,
                buffer: Arc::clone(&buffer),
            });
        }
    }
    Some(EncodedFrame {
        pts_us,
        is_key,
        buffer,
    })
}

fn enqueue_drop_frame(
    tx: &mpsc::SyncSender<EncodedFrame>,
    frame: EncodedFrame,
    queue_stats: &QueueStats,
    awaiting_keyframe: &mut bool,
) -> bool {
    // Keep this gate on the producer. Older pictures already in the queue
    // are still valid, and a repair keyframe can itself hit a full queue.
    if *awaiting_keyframe && !frame.is_key {
        queue_stats.record_drop();
        return true;
    }
    match tx.try_send(frame) {
        Ok(()) => {
            *awaiting_keyframe = false;
            queue_stats.record_enqueue();
            true
        }
        Err(TrySendError::Full(_)) => {
            *awaiting_keyframe = cfg!(windows);
            queue_stats.record_drop();
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn enqueue_blocking_frame(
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

fn enqueue_frame(
    tx: &mpsc::SyncSender<EncodedFrame>,
    frame: EncodedFrame,
    queue_mode: &mut QueueMode,
    stop: &Arc<AtomicBool>,
    queue_stats: &QueueStats,
) -> bool {
    match queue_mode {
        QueueMode::DropWhenFull { awaiting_keyframe } => {
            enqueue_drop_frame(tx, frame, queue_stats, awaiting_keyframe)
        }
        QueueMode::BlockWhenFull => enqueue_blocking_frame(tx, frame, stop, queue_stats),
    }
}

fn spawn_producer(
    appsink: gst_app::AppSink,
    runtime: SenderRuntime,
    stop: Arc<AtomicBool>,
    tx: mpsc::SyncSender<EncodedFrame>,
    last_keyframe: Arc<Mutex<Option<CachedKeyframe>>>,
    queue_stats: QueueStats,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut queue_mode = runtime.queue_mode();
        while !stop.load(Ordering::Acquire) {
            let Some(sample) = appsink.try_pull_sample(runtime.pull_timeout()) else {
                continue;
            };
            let Some(frame) = producer_frame(sample, runtime.codec_flags, &last_keyframe) else {
                continue;
            };
            let queued = enqueue_frame(&tx, frame, &mut queue_mode, &stop, &queue_stats);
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
fn poll_socket(socket: RawSocket, timeout_ms: i32) -> io::Result<i16> {
    use windows_sys::Win32::Networking::WinSock::{
        WSAGetLastError, WSAPoll, POLLRDNORM, WSAPOLLFD,
    };

    let mut descriptor = WSAPOLLFD {
        fd: socket as usize,
        events: POLLRDNORM,
        revents: 0,
    };
    // The TCP listener or stream keeps the Winsock socket alive for the call.
    let result = unsafe { WSAPoll(&mut descriptor, 1, timeout_ms) };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    Ok(descriptor.revents)
}

#[cfg(windows)]
fn wait_for_connection(
    listener: &TcpListener,
    stop: &Arc<AtomicBool>,
    timeout: Duration,
) -> io::Result<bool> {
    let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    while !stop.load(Ordering::Acquire) {
        match poll_socket(listener.as_raw_socket(), timeout_ms) {
            Ok(events) => return Ok(events != 0),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

fn accept_client(
    listener: &TcpListener,
    runtime: SenderRuntime,
    configured_write_timeout_ms: u32,
    stop: &Arc<AtomicBool>,
) -> ConnectionOutcome {
    match wait_for_connection(listener, stop, Duration::from_millis(100)) {
        Ok(true) => {}
        Ok(false) => return ConnectionOutcome::Retry,
        Err(err) => return ConnectionOutcome::Failed(err),
    }
    match listener.accept() {
        Ok((stream, addr)) => {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_nonblocking(false);
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let fd = stream.as_raw_fd();
                let sndbuf: libc::c_int = 4 * 1024 * 1024;
                unsafe {
                    libc::setsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_SNDBUF,
                        &sndbuf as *const _ as *const libc::c_void,
                        std::mem::size_of_val(&sndbuf) as libc::socklen_t,
                    );
                }
            }
            let _ = stream.set_write_timeout(
                runtime
                    .write_timeout_ms(configured_write_timeout_ms)
                    .map(Duration::from_millis),
            );
            (runtime.announce)(&format!(
                "WBEAM_EVENT:{{\"event\":\"client_connected\",\"addr\":\"{addr}\"}}"
            ));
            println!("[wbeam-framed] client connected: {addr}");
            ConnectionOutcome::Connected(stream)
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
) -> io::Result<()> {
    // Copied out of the lock: a slow client must not block the producer.
    let cached = last_keyframe.lock().ok().and_then(|guard| guard.clone());
    let Some(kf) = cached else {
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

fn on_keyframe_timeout(
    conn: &mut TcpStream,
    runtime: SenderRuntime,
    header: &[u8],
    payload: &[u8],
    seq: u32,
    stats: &mut SessionStats,
) -> KeyframeRetryOutcome {
    stats.soft_timeout_key += 1;
    for _ in 0..2 {
        match write_frame(conn, header, payload) {
            WriteOutcome::Complete => {
                stats.key_retry_ok += 1;
                return KeyframeRetryOutcome::Recovered;
            }
            WriteOutcome::NothingSent => {}
            WriteOutcome::Failed(err) => {
                stats.key_retry_fail += 1;
                return KeyframeRetryOutcome::Failed(err);
            }
        }
    }

    stats.key_retry_fail += 1;
    println!(
        "[wbeam-framed] soft-timeout on keyframe seq={} size={} mode={:?}",
        seq,
        payload.len(),
        runtime.stream_mode
    );
    KeyframeRetryOutcome::Dropped
}

fn timeout_send_outcome(
    conn: &mut TcpStream,
    runtime: SenderRuntime,
    frame: &EncodedFrame,
    header: &[u8],
    payload: &[u8],
    seq: &mut u32,
    stats: &mut SessionStats,
) -> FrameSendOutcome {
    stats.send_timeouts += 1;
    let stalled_since = *stats.stalled_since.get_or_insert_with(Instant::now);
    if frame.is_key {
        match on_keyframe_timeout(conn, runtime, header, payload, *seq, stats) {
            KeyframeRetryOutcome::Recovered => return complete_frame_send(seq, stats),
            KeyframeRetryOutcome::Dropped => {}
            KeyframeRetryOutcome::Failed(err) => return hard_disconnect(err),
        }
    } else {
        stats.soft_timeout_delta += 1;
    }

    if stalled_since.elapsed() >= STALLED_CLIENT_LIMIT {
        return hard_disconnect(io::Error::new(
            ErrorKind::TimedOut,
            format!("client accepted no data for {} s", STALLED_CLIENT_LIMIT.as_secs()),
        ));
    }
    if runtime.disconnect_on_timeout {
        return FrameSendOutcome::Disconnect("it did not take a frame in time".into());
    }
    stats.dropped += 1;
    FrameSendOutcome::Continue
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
) -> FrameSendOutcome {
    let Ok(map) = frame.buffer.map_readable() else {
        stats.dropped += 1;
        return FrameSendOutcome::Continue;
    };
    let payload = map.as_slice();
    let header = build_header(*seq, frame.pts_us, payload.len(), frame.is_key);
    match write_frame(conn, &header, payload) {
        WriteOutcome::Complete => complete_frame_send(seq, stats),
        WriteOutcome::NothingSent => {
            timeout_send_outcome(conn, runtime, &frame, &header, payload, seq, stats)
        }
        WriteOutcome::Failed(err) => hard_disconnect(err),
    }
}

/// Serves one client until it is gone or the stream ends, and tells the daemon
/// about it. The daemon counts the time without a client, so this is the one
/// place every way out goes through.
fn run_client_session(
    conn: TcpStream,
    session_id: u64,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    has_input_reader: bool,
) {
    let reason = stream_to_client(
        conn,
        session_id,
        runtime,
        request_keyframe,
        rx,
        last_keyframe,
        stop,
        fps_counter,
        queue_stats,
        has_input_reader,
    );
    println!("[wbeam-framed] client disconnected: {reason}");
    (runtime.announce)(&format!(
        "WBEAM_EVENT:{{\"event\":\"client_disconnected\",\"reason\":\"{reason}\"}}"
    ));
}

/// Returns why it stopped.
fn stream_to_client(
    mut conn: TcpStream,
    session_id: u64,
    runtime: SenderRuntime,
    request_keyframe: &dyn Fn() -> bool,
    rx: &mpsc::Receiver<EncodedFrame>,
    last_keyframe: &Arc<Mutex<Option<CachedKeyframe>>>,
    stop: &Arc<AtomicBool>,
    fps_counter: &Arc<AtomicU64>,
    queue_stats: &QueueStats,
    has_input_reader: bool,
) -> String {
    let touch_flag = if has_input_reader { HELLO_TOUCH } else { 0 };
    let hello = build_hello(
        session_id,
        runtime.codec_flags | touch_flag,
        runtime.width,
        runtime.height,
        runtime.fps,
    );
    if let Err(e) = conn.write_all(&hello) {
        return format!("HELLO handshake failed: {e}");
    }
    println!("[wbeam-framed] session_id=0x{session_id:016x}");

    drain_ultra_reconnect_queue(runtime, rx, queue_stats);

    // The cached keyframe shows a picture at once. The frames that follow
    // depend on frames this client never got, so have the next one start afresh.
    let mut seq = 0u32;
    if let Err(err) = send_cached_keyframe(&mut conn, last_keyframe, &mut seq) {
        return err.to_string();
    }
    // Drops from before this client do not concern it.
    queue_stats.take_lost();
    request_keyframe();
    let mut repair = KeyframeRepair::new(Instant::now());
    // The cached picture may precede the live stream by many frames. A
    // Windows encoder can still emit deltas before servicing ForceKeyUnit.
    // Never hand the new decoder a delta with a missing reference.
    #[cfg(windows)]
    let mut awaiting_keyframe = true;
    let mut stats = SessionStats::new();

    while !stop.load(Ordering::Acquire) {
        let Some(frame_result) = recv_frame(rx, queue_stats, runtime.pull_timeout_ms) else {
            return "no more frames".into();
        };
        let Some(frame) = frame_result else {
            if client_closed(&conn, has_input_reader) {
                return "closed by the client".into();
            }
            if repair.update(queue_stats.take_lost(), Instant::now()) {
                request_keyframe();
            }
            stats.maybe_emit(fps_counter, queue_stats, seq);
            continue;
        };
        #[cfg(windows)]
        if awaiting_keyframe && !frame.is_key {
            if client_closed(&conn, has_input_reader) {
                return "closed by the client".into();
            }
            if repair.update(true, Instant::now()) {
                request_keyframe();
            }
            continue;
        }
        let lost = match send_frame(&mut conn, runtime, frame, &mut seq, &mut stats) {
            FrameSendOutcome::Sent => false,
            FrameSendOutcome::Continue => true,
            FrameSendOutcome::Disconnect(reason) => return reason,
        };
        #[cfg(windows)]
        {
            awaiting_keyframe = lost;
        }
        if repair.update(queue_stats.take_lost() || lost, Instant::now()) {
            request_keyframe();
        }
        stats.maybe_emit(fps_counter, queue_stats, seq);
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
) {
    let mut accept_log = LogThrottle::default();
    while !stop.load(Ordering::Acquire) {
        let conn = match accept_client(listener, runtime, configured_write_timeout_ms, stop) {
            ConnectionOutcome::Connected(conn) => conn,
            ConnectionOutcome::Retry => continue,
            ConnectionOutcome::Failed(err) => {
                if accept_log.is_due(Instant::now()) {
                    eprintln!("[wbeam-framed] cannot take a client, trying again: {err}");
                }
                thread::sleep(ACCEPT_RETRY_PAUSE);
                continue;
            }
        };
        // Also keeps touches of one connection from being valid on another.
        let session_id: u64 = rand::thread_rng().gen();
        let input_reader = touch.and_then(|touch| touch.serve(&conn, session_id));
        run_client_session(
            conn,
            session_id,
            runtime,
            request_keyframe,
            rx,
            last_keyframe,
            stop,
            fps_counter,
            queue_stats,
            input_reader.is_some(),
        );
    }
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
    fps: u32,
    cfg: ResolvedConfig,
    stream_mode: StreamMode,
    stop: Arc<AtomicBool>,
    fps_counter: Arc<AtomicU64>,
    codec_flags: u8,
    touch: Option<TouchInput>,
    startup_sample: Option<gst::Sample>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let queue_capacity = sender_queue_capacity(stream_mode);
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(queue_capacity);
        let last_keyframe = Arc::new(Mutex::new(None::<CachedKeyframe>));
        let queue_stats = QueueStats::new();
        let runtime = SenderRuntime::new(fps, &cfg, stream_mode, codec_flags);
        if let Some(sample) = startup_sample {
            // Seed the cache before accepting clients of an already-playing pipeline.
            let _ = producer_frame(sample, codec_flags, &last_keyframe);
        }

        if let Ok(address) = listener.local_addr() {
            println!("[wbeam-framed] listening on {address}");
        }
        let encoder_side = appsink.clone();
        let producer_handle = spawn_producer(
            appsink,
            runtime,
            stop.clone(),
            tx,
            last_keyframe.clone(),
            queue_stats.clone(),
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
        );

        stop.store(true, Ordering::Release);
        let _ = producer_handle.join();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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

        let stats = QueueStats::new();
        assert!(!stats.take_lost());
        stats.record_drop();
        assert!(stats.take_lost());
        assert!(!stats.take_lost());
    }

    #[test]
    fn a_frame_may_leave_the_queue_before_it_is_counted_in() {
        let stats = QueueStats::new();
        stats.record_dequeue();
        assert_eq!(stats.snapshot_and_reset(), (0, 0, 0));
        stats.record_enqueue();
        assert_eq!(stats.snapshot_and_reset(), (0, 0, 0));
        stats.record_enqueue();
        assert_eq!(stats.snapshot_and_reset(), (1, 1, 0));
    }

    fn frame(is_key: bool, fill: u8, len: usize) -> EncodedFrame {
        EncodedFrame {
            pts_us: 0,
            is_key,
            buffer: Arc::new(gst::Buffer::from_slice(vec![fill; len])),
        }
    }

    /// A connected pair whose sending side blocks after about 100 KB.
    #[cfg(unix)]
    fn narrow_connection() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (host, _) = listener.accept().unwrap();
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
        (host, client)
    }

    fn test_runtime() -> SenderRuntime {
        SenderRuntime {
            stream_mode: StreamMode::Ultra,
            codec_flags: 0,
            fps: 60,
            is_png_stream: false,
            frame_budget_ms: 17,
            pull_timeout_ms: 20,
            disconnect_on_timeout: false,
            width: 1280,
            height: 800,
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
    #[cfg(unix)]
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

    #[cfg(unix)]
    fn serve(
        host: TcpStream,
        runtime: SenderRuntime,
        rx: &mpsc::Receiver<EncodedFrame>,
        stop: bool,
        request_keyframe: &dyn Fn() -> bool,
    ) {
        run_client_session(
            host,
            1,
            runtime,
            request_keyframe,
            rx,
            &Arc::new(Mutex::new(None)),
            &Arc::new(AtomicBool::new(stop)),
            &Arc::new(AtomicU64::new(0)),
            &QueueStats::new(),
            false,
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_client_gone_before_the_hello_is_announced_and_withdrawn() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        reset(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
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
            );
            announced()
        });
        thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Release);
        assert_eq!(
            sender.join().unwrap(),
            ["client_connected", "client_disconnected"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_client_dropped_after_a_timeout_is_announced_as_gone() {
        init_gst();
        let (host, _client) = narrow_connection();
        let filler = host.try_clone().unwrap();
        // Asked for right after the hello: from then on nothing fits any more.
        let fill = move || {
            let mut took_some = true;
            while took_some {
                took_some = false;
                for size in [4096, 64, 1] {
                    while (&filler).write(&vec![0u8; size]).is_ok() {
                        took_some = true;
                    }
                }
                // What is on its way to the client frees room when it arrives.
                thread::sleep(Duration::from_millis(100));
            }
            true
        };
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
        tx.send(frame(false, 1, 1_000)).unwrap();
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

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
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

    #[cfg(unix)]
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
                frame(fill == 1, fill, 600_000),
                &mut seq,
                &mut stats,
            );
            assert!(matches!(outcome, FrameSendOutcome::Sent));
        }
        for (index, (seq, _, payload)) in reader.join().unwrap().into_iter().enumerate() {
            assert_eq!(seq as usize, index);
            assert!(payload.iter().all(|byte| *byte as usize == index + 1));
        }
    }

    #[cfg(unix)]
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
                frame(is_key, 1, 600_000),
                &mut seq,
                &mut stats,
            );
            assert!(matches!(outcome, FrameSendOutcome::Disconnect(_)));
            assert!(started_at.elapsed() < PARTIAL_FRAME_GRACE * 5);
            assert_eq!(seq, 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_client_that_accepts_nothing_is_disconnected_after_a_while() {
        init_gst();
        let (mut host, _client) = narrow_connection();
        // Fill both socket buffers between frames. Linux 7 still takes a small
        // write after it refused a larger one.
        for size in [4096, 64, 1] {
            while host.write(&vec![0u8; size]).is_ok() {}
        }
        let (mut seq, mut stats) = (0, SessionStats::new());
        let mut send = |stats: &mut SessionStats| {
            send_frame(
                &mut host,
                test_runtime(),
                frame(false, 1, 1_000),
                &mut seq,
                stats,
            )
        };
        assert!(matches!(send(&mut stats), FrameSendOutcome::Continue));
        stats.stalled_since = Some(Instant::now() - STALLED_CLIENT_LIMIT);
        assert!(matches!(send(&mut stats), FrameSendOutcome::Disconnect(_)));
    }

    #[cfg(windows)]
    #[test]
    fn reconnect_skips_orphan_deltas_until_the_encoder_refreshes() {
        use std::io::Read;
        init_gst();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (host, _) = listener.accept().unwrap();
        let (tx, rx) = mpsc::sync_channel(3);
        let queue = QueueStats::new();
        for (key, fill) in [(false, 2), (true, 3), (false, 4)] {
            tx.send(frame(key, fill, 10)).unwrap();
            queue.record_enqueue();
        }
        drop(tx);
        let cached = CachedKeyframe { pts_us: 0, buffer: frame(true, 1, 10).buffer };
        let runtime = SenderRuntime { stream_mode: StreamMode::Stable, ..test_runtime() };
        run_client_session(
            host, 1, runtime, &|| true, &rx, &Arc::new(Mutex::new(Some(cached))),
            &Arc::new(AtomicBool::new(false)), &Arc::new(AtomicU64::new(0)), &queue, false,
        );
        client.read_exact(&mut [0u8; 24]).unwrap();
        for (seq, key, fill) in [(0, true, 1), (1, true, 3), (2, false, 4)] {
            assert_eq!(read_frame(&mut client), (seq, key, vec![fill; 10]));
        }
    }

    #[test]
    fn on_a_static_screen_a_new_client_gets_a_picture_and_a_closed_one_leaves() {
        init_gst();
        use std::io::Read;
        // Kept open and silent: no frame follows, as on a static screen.
        let (_tx, rx) = mpsc::sync_channel::<EncodedFrame>(4);
        let cached = frame(true, 7, 5_000);
        let last_keyframe = Arc::new(Mutex::new(Some(CachedKeyframe {
            pts_us: 0,
            buffer: cached.buffer,
        })));
        let stop = Arc::new(AtomicBool::new(false));
        let keyframe_requests = Arc::new(AtomicU64::new(0));
        let listener = crate::transport::bind::bind_listener("127.0.0.1:0".parse().unwrap())
            .unwrap();

        for client_number in 1..=2 {
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let ConnectionOutcome::Connected(host) = accept_client(&listener, test_runtime(), 40, &stop) else {
                panic!("could not accept local test client");
            };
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
                host, 1,
                test_runtime(),
                &request,
                &rx,
                &last_keyframe,
                &stop,
                &Arc::new(AtomicU64::new(0)),
                &QueueStats::new(),
                false,
            );
            assert!(started_at.elapsed() < Duration::from_secs(2));
            let (seq, is_key, payload) = reader.join().unwrap();
            assert_eq!((seq, is_key, payload.len()), (0, true, 5_000));
            assert_eq!(keyframe_requests.load(Ordering::Relaxed), client_number);
        }
    }

    #[cfg(unix)]
    #[test]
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

    #[cfg(windows)]
    #[test]
    fn overflow_skips_deltas_until_a_repair_keyframe_reaches_the_queue() {
        init_gst();
        let (tx, rx) = mpsc::sync_channel(1);
        let stats = QueueStats::new();
        let stop = Arc::new(AtomicBool::new(false));
        let mut mode = test_runtime().queue_mode();
        let mut enqueue = |key| {
            assert!(enqueue_frame(&tx, frame(key, 1, 8), &mut mode, &stop, &stats));
        };
        enqueue(false);
        enqueue(false); // Lost reference.
        enqueue(true); // Repair also lost.
        assert!(!rx.try_recv().unwrap().is_key);
        enqueue(false);
        assert!(rx.try_recv().is_err());
        assert_eq!(stats.snapshot_and_reset().2, 3);
        enqueue(true);
        assert!(rx.try_recv().unwrap().is_key);
        enqueue(false);
        assert!(!rx.try_recv().unwrap().is_key);
    }

    #[test]
    fn enqueue_drop_mode_counts_drop_without_blocking() {
        init_gst();
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(1);
        let queue_stats = QueueStats::new();
        let stop = Arc::new(AtomicBool::new(false));
        let frame = EncodedFrame {
            pts_us: 1,
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![1u8, 2, 3])),
        };
        let another = EncodedFrame {
            pts_us: 2,
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![4u8, 5, 6])),
        };

        assert!(enqueue_frame(
            &tx,
            frame,
            &mut test_runtime().queue_mode(),
            &stop,
            &queue_stats
        ));
        assert!(enqueue_frame(
            &tx,
            another,
            &mut test_runtime().queue_mode(),
            &stop,
            &queue_stats
        ));

        assert!(rx.try_recv().is_ok());
        let (_, _, drops) = queue_stats.snapshot_and_reset();
        assert_eq!(drops, 1);
    }

    #[test]
    fn enqueue_blocking_mode_stops_when_requested() {
        init_gst();
        let (tx, _rx) = mpsc::sync_channel::<EncodedFrame>(1);
        let queue_stats = QueueStats::new();
        let stop = Arc::new(AtomicBool::new(false));
        let first = EncodedFrame {
            pts_us: 1,
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![1u8])),
        };
        let second = EncodedFrame {
            pts_us: 2,
            is_key: false,
            buffer: Arc::new(gst::Buffer::from_slice(vec![2u8])),
        };

        assert!(enqueue_frame(
            &tx,
            first,
            &mut QueueMode::BlockWhenFull,
            &stop,
            &queue_stats
        ));
        stop.store(true, Ordering::Release);
        assert!(!enqueue_frame(
            &tx,
            second,
            &mut QueueMode::BlockWhenFull,
            &stop,
            &queue_stats
        ));
    }
}
