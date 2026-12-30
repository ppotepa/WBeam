//! What stands in for `adb reverse` over a cable without USB debugging: the app
//! opens connections to this computer's ports through one pair of byte streams.
//! This is the computer's end; docs/DEVELOPMENT.md describes both.
//!
//! A frame is channel u16, kind u8, length u32 (big endian) and the data.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinSet;

pub(crate) const OPEN: u8 = 1;
pub(crate) const DATA: u8 = 2;
pub(crate) const CREDIT: u8 = 3;
pub(crate) const CLOSE: u8 = 4;
pub(crate) const CONTROL: u8 = 5;

const HEADER: usize = 7;
/// Largest data and control frames.
const MAX_FRAME: usize = 64 * 1024;
/// What each side may send on a new channel before it gets more credit.
const WINDOW: usize = 256 * 1024;
/// An app that grants more than this is broken.
const MAX_CREDIT: usize = 16 * 1024 * 1024;
const MAX_CHANNELS: usize = 32;
/// Skipped at most while looking for the app's hello.
const MAX_STALE: usize = 4 * 1024 * 1024;
/// How long bytes wait for a program on this computer that does not take them.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Room for a channel's data on its way to the cable. More would only make the
/// picture late.
const RECEIVE_BUFFER: u32 = 128 * 1024;

pub(crate) fn frame(channel: u16, kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.extend_from_slice(&channel.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn broken(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the app sent {what}"))
}

/// What the owner of a tunnel says and hears.
pub struct Ends {
    /// Control messages for the app.
    pub say: mpsc::Receiver<Value>,
    /// Control messages from the app, the first one being its hello.
    pub heard: mpsc::Sender<Value>,
    /// The ports of this computer that the app may open.
    pub ports: watch::Receiver<Vec<u16>>,
}

/// Data frames keep their order, so that a CLOSE never passes the data before
/// it. `dead` drops what is still queued of a channel that the app gave up.
type Queued = (Arc<AtomicBool>, Vec<u8>);

struct Channel {
    number: u64,
    to_socket: mpsc::UnboundedSender<Vec<u8>>,
    /// What we may still send to the app.
    credit: Arc<Semaphore>,
    /// What the app may still send to us.
    allowed: Arc<AtomicUsize>,
    dead: Arc<AtomicBool>,
}

/// Serve the app until the streams end (`Ok`) or it sends nonsense (`Err`).
pub async fn serve<R, W>(reader: R, writer: W, mut ends: Ends) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // Channel tasks and the writer end with this function.
    let mut tasks = JoinSet::new();
    let (urgent, urgent_queue) = mpsc::channel::<Vec<u8>>(256);
    // Two frames: what waits here is late.
    let (data, data_queue) = mpsc::channel::<Queued>(2);
    let mut writing = tokio::spawn(write_frames(writer, urgent_queue, data_queue));
    let _stop_writing = AbortOnDrop(writing.abort_handle());
    let full = |_| broken("more than it lets us answer");

    // The app may still be talking to a service that ran before this one.
    urgent.try_send(frame(0, CONTROL, br#"{"hello":1}"#)).map_err(full)?;

    let mut input = Input { reader, buffer: Vec::new() };
    let Some(hello) = input.hello().await? else { return Ok(()) };
    if ends.heard.send(hello).await.is_err() {
        return Ok(());
    }

    let mut channels: HashMap<u16, Channel> = HashMap::new();
    let (ended, mut gone) = mpsc::unbounded_channel::<(u16, u64)>();
    let mut opened = 0u64;
    loop {
        let (channel, kind, payload) = tokio::select! {
            next = input.frame() => match next? {
                Some(next) => next,
                None => return Ok(()),
            },
            message = ends.say.recv() => {
                let Some(message) = message else { return Ok(()) };
                urgent.try_send(frame(0, CONTROL, message.to_string().as_bytes())).map_err(full)?;
                continue;
            }
            Some((channel, number)) = gone.recv() => {
                if channels.get(&channel).is_some_and(|found| found.number == number) {
                    channels.remove(&channel);
                }
                continue;
            }
            written = &mut writing => {
                return written.unwrap_or_else(|err| Err(io::Error::other(err)));
            }
        };
        while tasks.try_join_next().is_some() {}
        match kind {
            CONTROL if channel == 0 => {
                let message: Value = serde_json::from_slice(&payload)
                    .map_err(|_| broken("a control message that is not JSON"))?;
                if !message.is_object() {
                    return Err(broken("a control message that is not an object"));
                }
                if ends.heard.send(message).await.is_err() {
                    return Ok(());
                }
            }
            OPEN if channel != 0 && payload.len() == 2 => {
                let port = u16::from_be_bytes([payload[0], payload[1]]);
                if let Some(old) = channels.remove(&channel) {
                    old.dead.store(true, Ordering::Release);
                }
                if !ends.ports.borrow().contains(&port) || channels.len() >= MAX_CHANNELS {
                    urgent.try_send(frame(channel, CLOSE, &[])).map_err(full)?;
                    continue;
                }
                opened += 1;
                let (to_socket, from_app) = mpsc::unbounded_channel();
                let found = Channel {
                    number: opened,
                    to_socket,
                    credit: Arc::new(Semaphore::new(WINDOW)),
                    allowed: Arc::new(AtomicUsize::new(WINDOW)),
                    dead: Arc::default(),
                };
                let link = Link {
                    channel,
                    credit: found.credit.clone(),
                    allowed: found.allowed.clone(),
                    dead: found.dead.clone(),
                    urgent: urgent.clone(),
                    data: data.clone(),
                };
                let ended = ended.clone();
                let number = opened;
                tasks.spawn(async move {
                    link.run(port, from_app).await;
                    let _ = ended.send((channel, number));
                });
                channels.insert(channel, found);
            }
            DATA => {
                let Some(found) = channels.get(&channel) else { continue };
                if payload.len() > found.allowed.load(Ordering::Acquire) {
                    // It ignores the credit: this connection ends, the others go on.
                    found.dead.store(true, Ordering::Release);
                    channels.remove(&channel);
                    urgent.try_send(frame(channel, CLOSE, &[])).map_err(full)?;
                    continue;
                }
                found.allowed.fetch_sub(payload.len(), Ordering::AcqRel);
                let _ = found.to_socket.send(payload);
            }
            CREDIT if payload.len() == 4 => {
                let Some(found) = channels.get(&channel) else { continue };
                let more = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
                if found.credit.available_permits().saturating_add(more) > MAX_CREDIT {
                    return Err(broken("far too much credit"));
                }
                found.credit.add_permits(more);
            }
            // What it sent before still reaches the program; nothing more reaches it.
            CLOSE if payload.is_empty() => {
                if let Some(old) = channels.remove(&channel) {
                    old.dead.store(true, Ordering::Release);
                }
            }
            _ => return Err(broken("a frame that does not exist")),
        }
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn write_frames<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut urgent: mpsc::Receiver<Vec<u8>>,
    mut data: mpsc::Receiver<Queued>,
) -> io::Result<()> {
    loop {
        let next = tokio::select! {
            biased;
            Some(next) = urgent.recv() => next,
            Some((dead, next)) = data.recv() => {
                if dead.load(Ordering::Acquire) {
                    continue;
                }
                next
            }
            else => return Ok(()),
        };
        // One frame, one write and one flush: the cable makes a transfer of it.
        writer.write_all(&next).await?;
        writer.flush().await?;
    }
}

/// One connection that the app opened.
struct Link {
    channel: u16,
    credit: Arc<Semaphore>,
    allowed: Arc<AtomicUsize>,
    dead: Arc<AtomicBool>,
    urgent: mpsc::Sender<Vec<u8>>,
    data: mpsc::Sender<Queued>,
}

impl Link {
    async fn run(self, port: u16, from_app: mpsc::UnboundedReceiver<Vec<u8>>) {
        let close = frame(self.channel, CLOSE, &[]);
        let Ok(socket) = connect(port).await else {
            let _ = self.data.send((self.dead.clone(), close)).await;
            return;
        };
        let (from_program, to_program) = socket.into_split();
        let ended = tokio::select! {
            // The app closed it (`Ok`), or the program takes nothing any more.
            written = self.to_program(to_program, from_app) => written.is_err(),
            () = self.to_app(from_program) => true,
        };
        if ended {
            let _ = self.data.send((self.dead.clone(), close)).await;
        }
    }

    /// The app's data goes to the program, and each part that went gives the
    /// app as much credit again.
    async fn to_program(
        &self,
        mut socket: tokio::net::tcp::OwnedWriteHalf,
        mut from_app: mpsc::UnboundedReceiver<Vec<u8>>,
    ) -> io::Result<()> {
        while let Some(data) = from_app.recv().await {
            tokio::time::timeout(WRITE_TIMEOUT, socket.write_all(&data)).await??;
            self.allowed.fetch_add(data.len(), Ordering::AcqRel);
            let credit = frame(self.channel, CREDIT, &(data.len() as u32).to_be_bytes());
            if self.urgent.send(credit).await.is_err() {
                break;
            }
        }
        socket.shutdown().await
    }

    /// Reads from the program only as much as the app has room for.
    async fn to_app(&self, mut socket: tokio::net::tcp::OwnedReadHalf) {
        let mut buffer = vec![0; MAX_FRAME];
        loop {
            let Ok(first) = self.credit.acquire().await else { return };
            drop(first);
            // Only this task takes permits, so as many stay until then.
            let room = self.credit.available_permits().min(MAX_FRAME);
            let read = match socket.read(&mut buffer[..room]).await {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            let Ok(used) = self.credit.acquire_many(read as u32).await else { return };
            used.forget();
            let data = frame(self.channel, DATA, &buffer[..read]);
            if self.data.send((self.dead.clone(), data)).await.is_err() {
                return;
            }
        }
    }
}

async fn connect(port: u16) -> io::Result<TcpStream> {
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(RECEIVE_BUFFER)?;
    let stream = socket.connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// The app's frames, however the bytes arrive.
struct Input<R> {
    reader: R,
    buffer: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Input<R> {
    /// `false` at the end of the stream. Safe to cancel.
    async fn more(&mut self) -> io::Result<bool> {
        self.buffer.reserve(16 * 1024);
        Ok(self.reader.read_buf(&mut self.buffer).await? > 0)
    }

    /// The next frame, or `None` at the end. Safe to cancel.
    async fn frame(&mut self) -> io::Result<Option<(u16, u8, Vec<u8>)>> {
        loop {
            if self.buffer.len() >= HEADER {
                let channel = u16::from_be_bytes([self.buffer[0], self.buffer[1]]);
                let kind = self.buffer[2];
                let length = length_at(&self.buffer);
                if !(OPEN..=CONTROL).contains(&kind) || length > MAX_FRAME {
                    return Err(broken("a frame that does not exist"));
                }
                if self.buffer.len() >= HEADER + length {
                    let data = self.buffer[HEADER..HEADER + length].to_vec();
                    self.buffer.drain(..HEADER + length);
                    return Ok(Some((channel, kind, data)));
                }
            }
            if !self.more().await? {
                return Ok(None);
            }
        }
    }

    /// Skips what an app that was already talking sent, up to its hello.
    async fn hello(&mut self) -> io::Result<Option<Value>> {
        let mut skipped = 0;
        loop {
            let (start, found) = find_hello(&self.buffer);
            skipped += start;
            if let Some((end, hello)) = found {
                self.buffer.drain(..end);
                return Ok(Some(hello));
            }
            self.buffer.drain(..start);
            if skipped > MAX_STALE {
                return Err(broken("no hello"));
            }
            if !self.more().await? {
                return Ok(None);
            }
        }
    }
}

fn length_at(frame: &[u8]) -> usize {
    u32::from_be_bytes([frame[3], frame[4], frame[5], frame[6]]) as usize
}

/// The hello in `buffer`, with where it ends. Without one, the number is how
/// much of the start can't be part of one any more.
fn find_hello(buffer: &[u8]) -> (usize, Option<(usize, Value)>) {
    let mut unfinished = None;
    for start in 0..buffer.len() {
        let rest = &buffer[start..];
        let fixed = [0, 0, CONTROL, 0];
        if !rest.iter().zip(fixed).all(|(byte, expected)| *byte == expected) {
            continue;
        }
        if rest.len() < HEADER || (length_at(rest) <= MAX_FRAME && rest.len() < HEADER + length_at(rest)) {
            unfinished.get_or_insert(start);
            continue;
        }
        if length_at(rest) > MAX_FRAME {
            continue;
        }
        let end = HEADER + length_at(rest);
        let hello = serde_json::from_slice::<Value>(&rest[HEADER..end]).ok();
        if let Some(hello) = hello.filter(|message| message.get("hello").is_some()) {
            return (start, Some((start + end, hello)));
        }
    }
    (unfinished.unwrap_or(buffer.len()), None)
}

#[cfg(test)]
#[path = "tunnel_tests.rs"]
mod tests;
