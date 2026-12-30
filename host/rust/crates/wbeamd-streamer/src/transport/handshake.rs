//! A client proves that it has the key before it gets a picture. That happens
//! beside the stream, so that one which fails or stays silent keeps nobody out.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rand::Rng;

use super::latency::{lock, Latency, SharedLatency};
use crate::input::wire::{Decoder, AUTH_LEN};
use crate::packetize::build_aux_header;

/// HELLO byte[5]: the client has to prove the key.
pub(super) const HELLO_AUTH: u8 = 0x08;
const PROOF_LIMIT: Duration = Duration::from_secs(5);
/// The kind of the AUX frame with which this computer proves the key.
const AUX_COMPUTER: u8 = 0;
const MAX_WAITING: usize = 64;
/// The app answers within this; a client that waits longer may make room.
const JUST_NOW: Duration = Duration::from_secs(1);

/// A connection that may get the stream.
pub(super) struct Client {
    pub conn: TcpStream,
    pub address: SocketAddr,
    pub session_id: u64,
    /// Present when the client proved the key; its next messages go through it.
    pub decoder: Option<Decoder>,
    /// Whether it has the HELLO already, sent before it proved the key.
    pub greeted: bool,
    /// The picture size that its HELLO names.
    pub size: (u32, u32),
    pub latency: SharedLatency,
}

impl Client {
    pub(super) fn new(
        conn: TcpStream,
        address: SocketAddr,
        session_id: u64,
        size: (u32, u32),
    ) -> Self {
        let latency = SharedLatency::new(Latency::new(Instant::now()).into());
        Self {
            conn,
            address,
            session_id,
            decoder: None,
            greeted: false,
            size,
            latency,
        }
    }
}

/// Where clients wait until they proved the key.
pub(super) struct Door {
    proven: mpsc::Sender<Client>,
    ready: mpsc::Receiver<Client>,
    /// The connections still proving, the oldest first; the second value is
    /// held while they do.
    waiting: VecDeque<(TcpStream, Arc<()>, Instant)>,
}

impl Door {
    pub(super) fn new() -> Self {
        let (proven, ready) = mpsc::channel();
        Self {
            proven,
            ready,
            waiting: VecDeque::new(),
        }
    }

    /// Send `hello` and wait for the proof on a thread of its own.
    pub(super) fn admit(
        &mut self,
        conn: TcpStream,
        address: SocketAddr,
        key: &str,
        size: (u32, u32),
        hello: impl Fn(u64) -> Vec<u8>,
    ) {
        self.forget_done();
        if self.waiting.len() >= MAX_WAITING {
            // The oldest one, unless all came just now: then any of them, so
            // that a flood of silent ones cannot aim at the real client.
            let out = match self.waiting.front() {
                Some((_, _, since)) if since.elapsed() >= JUST_NOW => 0,
                _ => rand::thread_rng().gen_range(0..self.waiting.len()),
            };
            if let Some((silent, ..)) = self.waiting.remove(out) {
                let _ = silent.shutdown(Shutdown::Both);
            }
        }
        let session_id: u64 = rand::thread_rng().gen();
        let held = Arc::new(());
        let Ok(watched) = conn.try_clone() else {
            return;
        };
        self.waiting.push_back((watched, Arc::clone(&held), Instant::now()));
        let mut client = Client::new(conn, address, session_id, size);
        let mut decoder = Decoder::new(key, session_id);
        let latency = Arc::clone(&client.latency);
        decoder.on_shown(move |seq| lock(&latency).shown(seq, Instant::now()));
        let hello = hello(session_id);
        let proven = self.proven.clone();
        thread::spawn(move || match prove(&mut client.conn, &mut decoder, &hello) {
            Ok(()) => {
                client.decoder = Some(decoder);
                client.greeted = true;
                drop(held);
                let _ = proven.send(client);
            }
            Err(why) => {
                println!("[wbeam-framed] client refused: {why}");
                // The door holds another handle to the connection.
                let _ = client.conn.shutdown(Shutdown::Both);
            }
        });
    }

    /// The client that proved the key last; earlier ones it has replaced.
    pub(super) fn next(&mut self) -> Option<Client> {
        let client = self.ready.try_iter().last();
        // Its connection has to close when the session ends.
        self.forget_done();
        client
    }

    fn forget_done(&mut self) {
        self.waiting.retain(|(_, held, _)| Arc::strong_count(held) > 1);
    }
}

fn prove(conn: &mut TcpStream, decoder: &mut Decoder, hello: &[u8]) -> Result<(), String> {
    let deadline = Instant::now() + PROOF_LIMIT;
    conn.write_all(hello).map_err(|err| err.to_string())?;
    // No more than the proof: what follows is for the reader of the session.
    let mut message = [0u8; AUTH_LEN];
    let mut got = 0;
    while got < message.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("it did not prove the key in time".into());
        }
        conn.set_read_timeout(Some(left)).map_err(|err| err.to_string())?;
        match conn.read(&mut message[got..]) {
            Ok(0) => return Err("it closed the connection".into()),
            Ok(count) => got += count,
            Err(err) if matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    conn.set_read_timeout(None).map_err(|err| err.to_string())?;
    if !decoder.authenticate(&message) {
        return Err("wrong key".into());
    }
    // The first frame, and only for who proved the key: the app shows and
    // sends nothing before it, so another program on this port gets nothing.
    let proof = [&[AUX_COMPUTER][..], &decoder.computer_proof()].concat();
    conn.write_all(&[&build_aux_header(proof.len())[..], &proof].concat())
        .map_err(|err| err.to_string())
}

/// Reads the messages of a client that may not touch, for its SHOWN.
pub(super) struct Listener {
    conn: TcpStream,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Listener {
    pub(super) fn new(conn: &TcpStream, mut decoder: Decoder) -> Option<Self> {
        let conn_for_thread = conn.try_clone().ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            #[cfg(windows)]
            let mut reader = super::windows::Input(&conn_for_thread);
            #[cfg(unix)]
            let mut reader = &conn_for_thread;
            while !stopped.load(Ordering::Acquire) {
                match reader.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(count) => drop(decoder.push(&chunk[..count])),
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    #[cfg(windows)]
                    Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                    Err(_) => return,
                }
            }
        });
        Some(Self {
            conn: conn.try_clone().ok()?,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.conn.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
