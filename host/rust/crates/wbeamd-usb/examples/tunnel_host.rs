//! The computer's end of the tunnel over TCP, for tests with the app's end:
//!
//!   cargo run -p wbeamd-usb --example tunnel_host -- LISTEN_PORT STREAM_PORT CONTROL_PORT
//!
//! It prints `listening on 127.0.0.1:PORT` (0 picks a free port) and takes one
//! connection. It answers each hello with a session for those two ports, prints
//! every control message of the app as one line, and sends the app each JSON
//! line of its input, for example `{"end":true}`.

use std::io::BufRead;

use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use wbeamd_usb::tunnel::{serve, Ends};
use wbeamd_usb::Session;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let ports: Vec<u16> = std::env::args().skip(1).filter_map(|arg| arg.parse().ok()).collect();
    let [listen, stream_port, control_port] = ports[..] else {
        eprintln!("tunnel_host LISTEN_PORT STREAM_PORT CONTROL_PORT");
        std::process::exit(2);
    };
    let listener = TcpListener::bind(("127.0.0.1", listen)).await?;
    println!("listening on {}", listener.local_addr()?);
    let (app, _) = listener.accept().await?;
    app.set_nodelay(true)?;
    let (reader, writer) = app.into_split();

    let (say, say_queue) = mpsc::channel(8);
    let (heard_queue, mut heard) = mpsc::channel::<Value>(8);
    let (_ports, port_queue) = watch::channel(vec![stream_port, control_port]);
    let lines = say.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(message) => _ = lines.blocking_send(message),
                Err(err) => eprintln!("not JSON: {err}"),
            }
        }
    });
    let session = Session {
        serial: "usb:TESTPAD1".to_string(),
        stream_port,
        control_port,
        key: "00112233445566778899aabbccddeeff".to_string(),
        input: false,
    };
    tokio::spawn(async move {
        while let Some(message) = heard.recv().await {
            println!("{message}");
            if message.get("hello").is_some() {
                let _ = say.send(json!({ "session": session })).await;
            }
        }
    });
    serve(reader, writer, Ends { say: say_queue, heard: heard_queue, ports: port_queue }).await
}
