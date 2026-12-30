use std::io::{IoSlice, Write};
use std::net::TcpStream;

use wbtp_core::{Flags, MAGIC, VERSION};

const HELLO_MAGIC: &[u8; 4] = b"WBS1";
/// The version of the stream; app and computer always have the same.
const HELLO_VERSION: u8 = 0x03;
const HELLO_SIZE: u16 = 24;

/// Build a 22-byte WBTP frame header directly into a stack array.
#[inline]
pub(crate) fn build_header(seq: u32, pts_us: u64, payload_len: usize, is_key: bool) -> [u8; 22] {
    let mut h = [0u8; 22];
    h[0..4].copy_from_slice(MAGIC);
    h[4] = VERSION;
    h[5] = if is_key { Flags::KEYFRAME } else { 0 };
    h[6..10].copy_from_slice(&seq.to_be_bytes());
    h[10..18].copy_from_slice(&pts_us.to_be_bytes());
    h[18..22].copy_from_slice(&(payload_len as u32).to_be_bytes());
    h
}

/// A frame that is no picture: not counted, its payload starts with the kind.
#[inline]
pub(crate) fn build_aux_header(payload_len: usize) -> [u8; 22] {
    let mut h = build_header(0, 0, payload_len, false);
    h[5] = Flags::AUX;
    h
}

/// Build the 24-byte HELLO greeting for a new connection.
///
/// Layout:
///   [0-3]   magic "WBS1"
///   [4]     version = 0x03
///   [5]     codec/mode flags
///   [6-7]   helloLen = 24  (u16 big-endian)
///   [8-15]  session_id     (u64 big-endian)
///   [16-17] width          (u16 big-endian)
///   [18-19] height         (u16 big-endian)
///   [20-21] fps            (u16 big-endian)
///   [22-23] reserved       (0x00, 0x00)
#[inline]
pub(crate) fn build_hello(
    session_id: u64,
    codec_flags: u8,
    width: u32,
    height: u32,
    fps: u32,
) -> [u8; 24] {
    let mut buf = [0u8; 24];
    buf[0..4].copy_from_slice(HELLO_MAGIC);
    buf[4] = HELLO_VERSION;
    buf[5] = codec_flags;
    buf[6..8].copy_from_slice(&HELLO_SIZE.to_be_bytes());
    buf[8..16].copy_from_slice(&session_id.to_be_bytes());
    buf[16..18].copy_from_slice(&(width.min(u16::MAX as u32) as u16).to_be_bytes());
    buf[18..20].copy_from_slice(&(height.min(u16::MAX as u32) as u16).to_be_bytes());
    buf[20..22].copy_from_slice(&(fps.min(u16::MAX as u32) as u16).to_be_bytes());
    // buf[22..24] stays 0x00 (reserved)
    buf
}

/// Write `header` followed by `payload` with vectored I/O until complete.
/// Uses TCP_CORK to coalesce the header and payload into a single TCP segment.
///
/// `sent` counts the bytes of both that are on the wire. After an error it
/// tells how far the frame got, and a second call continues from there.
pub(crate) fn send_all_vectored(
    stream: &mut TcpStream,
    header: &[u8],
    payload: &[u8],
    sent: &mut usize,
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = stream.as_raw_fd();
        let one: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_CORK,
                &one as *const _ as *const libc::c_void,
                std::mem::size_of_val(&one) as libc::socklen_t,
            );
        }
    }

    let result = send_all_vectored_inner(stream, header, payload, sent);

    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = stream.as_raw_fd();
        let zero: libc::c_int = 0;
        unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_CORK,
                &zero as *const _ as *const libc::c_void,
                std::mem::size_of_val(&zero) as libc::socklen_t,
            );
        }
    }

    result
}

fn send_all_vectored_inner(
    stream: &mut TcpStream,
    header: &[u8],
    payload: &[u8],
    sent: &mut usize,
) -> std::io::Result<()> {
    while *sent < header.len() + payload.len() {
        let header_left = &header[(*sent).min(header.len())..];
        let payload_left = &payload[sent.saturating_sub(header.len())..];
        // On WinSock a single large write may be queued in full even on
        // a nonblocking socket with a small SO_SNDBUF. Check for backpressure
        // between chunks, especially when sending a large keyframe.
        #[cfg(windows)]
        let payload_left = &payload_left[..payload_left.len().min(64 * 1024)];
        let bufs = [IoSlice::new(header_left), IoSlice::new(payload_left)];

        let written = stream.write_vectored(&bufs)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "write_vectored=0",
            ));
        }
        *sent += written;
    }

    Ok(())
}
