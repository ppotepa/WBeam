//! What the kernel still holds of the stream: written by the streamer and not
//! yet taken by the other end (adb), so the connection is behind.

/// Bytes that wait on either end of the connections to `port` on this computer.
pub fn waiting_bytes(port: u16) -> u64 {
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|table| waiting_in(&table, port))
        .sum()
}

fn waiting_in(table: &str, port: u16) -> u64 {
    let port = format!("{port:04X}");
    let is_port = |address: &str| address.rsplit(':').next() == Some(port.as_str());
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace().skip(1);
            let (local, remote, state) = (fields.next()?, fields.next()?, fields.next()?);
            let (to_send, to_read) = fields.next()?.split_once(':')?;
            // Only established connections.
            let waiting = match state {
                "01" if is_port(local) => to_send,
                "01" if is_port(remote) => to_read,
                _ => return None,
            };
            u64::from_str_radix(waiting, 16).ok()
        })
        .sum()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn pictures_that_nobody_takes_are_seen_waiting() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let _device = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut streamer, _) = listener.accept().unwrap();
        assert_eq!(waiting_bytes(port), 0);
        streamer.set_nonblocking(true).unwrap();
        let mut written = 0;
        while let Ok(count) = streamer.write(&[0; 65536]) {
            written += count as u64;
        }
        // The kernel moves them from one end to the other in its own time.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let waiting = waiting_bytes(port);
        assert!(waiting > written / 2 && waiting <= written, "{waiting} of {written}");
    }
}
