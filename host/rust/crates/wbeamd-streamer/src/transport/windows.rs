//! WinSock uses the same blocking mode for the sender and its input reader.
//! After the proof the socket becomes nonblocking in both directions.

use std::io::{self, ErrorKind, Read};
use std::net::TcpStream;
use std::os::windows::io::{AsRawSocket, RawSocket};

use windows_sys::Win32::Networking::WinSock::{
    WSAGetLastError, WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, WSAPOLLFD,
};

fn poll(socket: RawSocket, events: i16, timeout_ms: i32) -> io::Result<i16> {
    let mut descriptor = WSAPOLLFD {
        fd: socket as usize,
        events,
        revents: 0,
    };
    // The TCP listener or stream keeps the WinSock socket alive for the call.
    if unsafe { WSAPoll(&mut descriptor, 1, timeout_ms) } < 0 {
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    Ok(descriptor.revents)
}

pub(super) fn read_ready(socket: RawSocket, timeout_ms: i32) -> io::Result<i16> {
    poll(socket, POLLRDNORM, timeout_ms)
}

pub(super) fn write_ready(stream: &TcpStream) -> io::Result<bool> {
    let timeout = stream
        .write_timeout()?
        .map_or(40, |duration| duration.as_millis().clamp(1, 200) as i32);
    let events = poll(stream.as_raw_socket(), POLLWRNORM, timeout)?;
    if events & (POLLERR | POLLHUP | POLLNVAL) != 0 {
        return Err(ErrorKind::ConnectionAborted.into());
    }
    Ok(events & POLLWRNORM != 0)
}

/// Wake periodically to check for shutdown and release expired contacts.
pub(crate) struct Input<'a>(pub(crate) &'a TcpStream);

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if read_ready(self.0.as_raw_socket(), 100)? == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        self.0.read(buf)
    }
}
