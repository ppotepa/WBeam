//! The tests play the app's end of the tunnel over a socket.

use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;

const SOON: Duration = Duration::from_secs(5);

struct App {
    stream: TcpStream,
    served: JoinHandle<io::Result<()>>,
    say: mpsc::Sender<Value>,
    heard: mpsc::Receiver<Value>,
    ports: watch::Sender<Vec<u16>>,
}

impl App {
    /// A tunnel whose app may open `ports`, before anything was sent.
    async fn silent(ports: &[u16]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (host, _) = listener.accept().await.unwrap();
        let (reader, writer) = host.into_split();
        let (say, say_queue) = mpsc::channel(8);
        let (heard_queue, heard) = mpsc::channel(8);
        let (ports, port_queue) = watch::channel(ports.to_vec());
        let ends = Ends { say: say_queue, heard: heard_queue, ports: port_queue };
        let served = tokio::spawn(serve(reader, writer, ends));
        Self { stream, served, say, heard, ports }
    }

    async fn new(ports: &[u16]) -> Self {
        let mut app = Self::silent(ports).await;
        assert_eq!(app.next().await, (0, CONTROL, br#"{"hello":1}"#.to_vec()));
        app.send(0, CONTROL, br#"{"hello":1,"name":"Test Pad"}"#).await;
        assert_eq!(app.heard().await["name"], "Test Pad");
        app
    }

    async fn heard(&mut self) -> Value {
        timeout(SOON, self.heard.recv()).await.unwrap().unwrap()
    }

    async fn send(&mut self, channel: u16, kind: u8, data: &[u8]) {
        self.stream.write_all(&frame(channel, kind, data)).await.unwrap();
    }

    async fn open(&mut self, channel: u16, port: u16) {
        self.send(channel, OPEN, &port.to_be_bytes()).await;
    }

    async fn next(&mut self) -> (u16, u8, Vec<u8>) {
        let mut header = [0; HEADER];
        timeout(SOON, self.stream.read_exact(&mut header)).await.expect("a frame").unwrap();
        let mut data = vec![0; length_at(&header)];
        self.stream.read_exact(&mut data).await.unwrap();
        (u16::from_be_bytes([header[0], header[1]]), header[2], data)
    }

    /// The data of `channel` until there are `count` bytes; credit is skipped.
    async fn data(&mut self, channel: u16, count: usize) -> Vec<u8> {
        let mut all = Vec::new();
        while all.len() < count {
            let (from, kind, data) = self.next().await;
            if kind == DATA {
                assert_eq!(from, channel);
                all.extend(data);
            }
        }
        all
    }

    /// Nothing but credit arrives for a while.
    async fn quiet(&mut self) {
        let mut byte = [0];
        let seen = timeout(Duration::from_millis(300), self.stream.peek(&mut byte)).await;
        assert!(seen.is_err(), "unexpected: {:?}", self.next().await);
    }
}

/// A program on this computer that gives back what it gets.
async fn echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    port
}

/// A program that sends `count` bytes to whoever connects, and closes.
async fn source(count: usize) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = stream.write_all(&vec![7; count]).await;
            });
        }
    });
    port
}

#[tokio::test]
async fn several_connections_run_at_once_and_stay_apart() {
    let port = echo().await;
    let mut app = App::new(&[port]).await;
    for channel in 1..=3 {
        app.open(channel, port).await;
    }
    for channel in [2, 3, 1] {
        app.send(channel, DATA, format!("channel {channel}").as_bytes()).await;
        assert_eq!(app.data(channel, 9).await, format!("channel {channel}").as_bytes());
    }
}

#[tokio::test]
async fn a_connection_that_is_not_read_does_not_hold_up_the_others() {
    let (lots, echoes) = (source(4 * WINDOW).await, echo().await);
    let mut app = App::new(&[lots, echoes]).await;
    app.open(1, lots).await;
    assert_eq!(app.data(1, WINDOW).await.len(), WINDOW);
    app.open(2, echoes).await;
    app.send(2, DATA, b"still here").await;
    assert_eq!(app.data(2, 10).await, b"still here");
}

#[tokio::test]
async fn no_more_is_sent_than_the_app_has_room_for() {
    let port = source(2 * WINDOW).await;
    let mut app = App::new(&[port]).await;
    app.open(1, port).await;
    assert_eq!(app.data(1, WINDOW).await.len(), WINDOW);
    app.quiet().await;
    app.send(1, CREDIT, &1000u32.to_be_bytes()).await;
    assert_eq!(app.data(1, 1000).await.len(), 1000);
    app.quiet().await;
    app.send(1, CREDIT, &(2 * WINDOW as u32).to_be_bytes()).await;
    assert_eq!(app.data(1, WINDOW - 1000).await.len(), WINDOW - 1000);
    // The program closed: the end comes after all of its data.
    assert_eq!(app.next().await, (1, CLOSE, Vec::new()));
}

#[tokio::test]
async fn frames_that_arrive_in_pieces_are_put_together() {
    let port = echo().await;
    let mut app = App::new(&[port]).await;
    let mut bytes = frame(1, OPEN, &port.to_be_bytes());
    bytes.extend(frame(1, DATA, b"torn"));
    app.stream.set_nodelay(true).unwrap();
    for byte in bytes {
        app.stream.write_all(&[byte]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(app.data(1, 4).await, b"torn");
}

#[tokio::test]
async fn only_the_ports_of_the_session_can_be_reached() {
    let (allowed, other) = (echo().await, TcpListener::bind("127.0.0.1:0").await.unwrap());
    let refused = other.local_addr().unwrap().port();
    let mut app = App::new(&[allowed]).await;
    app.open(1, refused).await;
    assert_eq!(app.next().await, (1, CLOSE, Vec::new()));
    assert!(timeout(Duration::from_millis(100), other.accept()).await.is_err());
    // When the session is over, so is the way to it.
    app.ports.send(Vec::new()).unwrap();
    app.open(2, allowed).await;
    assert_eq!(app.next().await, (2, CLOSE, Vec::new()));
}

#[tokio::test]
async fn an_app_that_ignores_the_credit_loses_only_that_connection() {
    // A program that never reads.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stuck = listener.local_addr().unwrap().port();
    let echoes = echo().await;
    let mut app = App::new(&[stuck, echoes]).await;
    app.open(1, stuck).await;
    for _ in 0..256 {
        app.send(1, DATA, &[0; 64 * 1024]).await;
    }
    loop {
        let (channel, kind, _) = app.next().await;
        assert_eq!(channel, 1);
        if kind == CLOSE {
            break;
        }
    }
    app.open(2, echoes).await;
    app.send(2, DATA, b"fine").await;
    assert_eq!(app.data(2, 4).await, b"fine");
}

#[tokio::test]
async fn control_messages_go_both_ways() {
    let mut app = App::new(&[]).await;
    app.say.send(json!({"end": true})).await.unwrap();
    assert_eq!(app.next().await, (0, CONTROL, br#"{"end":true}"#.to_vec()));
    app.send(0, CONTROL, br#"{"hello":1,"width":800}"#).await;
    assert_eq!(app.heard().await["width"], 800);
}

#[tokio::test]
async fn what_was_meant_for_an_earlier_service_is_skipped() {
    let mut app = App::silent(&[]).await;
    // The end of one frame and another one, then the answer to our hello.
    app.stream.write_all(&[9, 0, 0, 5, 0, 200]).await.unwrap();
    app.stream.write_all(&frame(3, DATA, b"old picture reports")).await.unwrap();
    app.send(0, CONTROL, br#"{"hello": 1, "name": "back"}"#).await;
    assert_eq!(app.heard().await["name"], "back");
}

#[tokio::test]
async fn nonsense_ends_the_tunnel_without_a_panic() {
    for nonsense in [
        vec![0xff; 64],
        frame(1, 9, b""),
        frame(0, CONTROL, b"not json"),
        frame(0, CONTROL, b"[1]"),
        frame(1, OPEN, b"one"),
        vec![0, 1, DATA, 0xff, 0xff, 0xff, 0xff],
    ] {
        let mut app = App::new(&[]).await;
        app.stream.write_all(&nonsense).await.unwrap();
        let ended = timeout(SOON, &mut app.served).await.expect("the tunnel ends").unwrap();
        assert!(ended.is_err(), "{nonsense:?}");
    }
    // A cable that is pulled in the middle of a frame is just the end.
    let mut app = App::new(&[]).await;
    app.stream.write_all(&[0, 1, DATA, 0]).await.unwrap();
    app.stream.shutdown().await.unwrap();
    assert!(timeout(SOON, &mut app.served).await.unwrap().unwrap().is_ok());
}
