pub(crate) mod aux_queue;
mod handshake;
mod latency;
mod link;
mod sender;
#[cfg(windows)]
pub(crate) mod windows;

use std::net::{Ipv4Addr, TcpListener};

use crate::cli::StreamMode;

/// HELLO byte[5]: the computer's sound comes along.
#[cfg(target_os = "linux")]
pub(crate) const HELLO_AUDIO: u8 = 0x40;
/// HELLO byte[5]: the clipboard is shared.
#[cfg(target_os = "linux")]
pub(crate) const HELLO_CLIPBOARD: u8 = 0x80;

/// The video is for this computer only: `adb` carries it to the device.
pub(crate) fn listen(port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    // The sender must notice that the stream stops while nobody connects.
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// HELLO byte[5] codec flag — signals HEVC/H.265 stream to the Android client.
pub(crate) const HELLO_CODEC_HEVC: u8 = 0x01;
/// The host accepts touch on this connection. Older apps ignore the bit.
pub(crate) const HELLO_TOUCH: u8 = 0x04;
const HELLO_MODE_ULTRA: u8 = 0x10;
const HELLO_MODE_STABLE: u8 = 0x20;
const HELLO_MODE_QUALITY: u8 = 0x30;

pub(crate) fn hello_mode_bits(mode: StreamMode) -> u8 {
    match mode {
        StreamMode::Ultra => HELLO_MODE_ULTRA,
        StreamMode::Stable => HELLO_MODE_STABLE,
        StreamMode::Quality => HELLO_MODE_QUALITY,
    }
}

pub(crate) use link::Link;
pub(crate) use sender::spawn_sender;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_reaches_the_stream_and_a_busy_port_is_an_error() {
        let listener = listen(0).unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.ip().is_loopback());
        assert!(listen(address.port()).is_err());
    }
}
