//! The text on the clipboard, the same on the computer and on the device.
//! What was copied is never written to the log.

mod gnome;
mod wayland;

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use crate::transport::Link;

/// What a message of the video connection can hold.
const MAX_BYTES: usize = 60_000;
/// The kinds of text that are exchanged, the best first.
const TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];
/// Password managers offer this beside a password.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";
/// An application that owns the clipboard has this long to hand it over.
const TRANSFER_WITHIN: Duration = Duration::from_secs(2);

/// The kind to read of a clipboard that offers `types`; None without text, and
/// for a password.
fn readable(types: &[String]) -> Option<&'static str> {
    if types.iter().any(|kind| kind == SECRET_HINT) {
        return None;
    }
    TEXT_TYPES.into_iter().find(|text| types.iter().any(|kind| kind == text))
}

/// What both sides hold, so that nothing is sent back or twice.
pub(crate) struct Exchange {
    link: Arc<Link>,
    known: Option<String>,
    told_too_long: bool,
}

impl Exchange {
    fn new(link: Arc<Link>) -> Self {
        Self { link, known: None, told_too_long: false }
    }

    /// The computer's clipboard now holds these bytes.
    fn copied(&mut self, bytes: &[u8]) {
        if bytes.len() > MAX_BYTES {
            if !self.told_too_long {
                self.told_too_long = true;
                println!("[wbeam] a copied text is too long for the device and stays here");
            }
            self.known = None;
            return;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return;
        };
        if !text.is_empty() && self.known.as_deref() != Some(text) {
            self.link.aux.clipboard(text);
            self.known = Some(text.to_string());
        }
    }

    /// It holds no text, or a secret.
    fn forget(&mut self) {
        self.known = None;
    }

    /// The device copied this. True when the computer has to take it.
    fn pasted(&mut self, text: &str) -> bool {
        let new = !text.is_empty() && self.known.as_deref() != Some(text);
        if new {
            self.known = Some(text.to_string());
        }
        new
    }
}

/// Wait until `file` can be read or written, at the latest until `deadline`.
fn wait(file: &File, events: libc::c_short, deadline: Instant) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    let mut fd = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
    // Safety: one descriptor, which `file` keeps open.
    match unsafe { libc::poll(&mut fd, 1, left.as_millis().try_into().unwrap_or(0)) } {
        0 => Err(ErrorKind::TimedOut.into()),
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// What the other side of the pipe writes, up to one byte more than fits.
fn receive(pipe: OwnedFd) -> io::Result<Vec<u8>> {
    let (mut pipe, deadline) = (File::from(pipe), Instant::now() + TRANSFER_WITHIN);
    let (mut text, mut chunk) = (Vec::new(), [0; 4096]);
    while text.len() <= MAX_BYTES {
        wait(&pipe, libc::POLLIN, deadline)?;
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => text.extend_from_slice(&chunk[..count]),
            Err(err) if matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(err) => return Err(err),
        }
    }
    text.truncate(MAX_BYTES + 1);
    Ok(text)
}

/// Write `text` to an application that pastes it.
fn hand_over(pipe: OwnedFd, mut text: &[u8]) -> io::Result<()> {
    let (mut pipe, deadline) = (File::from(pipe), Instant::now() + TRANSFER_WITHIN);
    while !text.is_empty() {
        wait(&pipe, libc::POLLOUT, deadline)?;
        match pipe.write(text) {
            Ok(count) => text = &text[count..],
            Err(err) if matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// The read and the write end of a new pipe.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // Safety: two new descriptors that nothing else owns.
    unsafe {
        if libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])))
    }
}

/// Reports once whether the desktop's clipboard can be shared.
type Started = mpsc::Sender<Result<()>>;

fn run_on_thread(
    serve: fn(Exchange, UnboundedReceiver<String>, &Started) -> Result<()>,
    link: &Arc<Link>,
) -> Result<()> {
    let (paste, pasted) = unbounded_channel();
    let (started, answer) = mpsc::channel();
    let exchange = Exchange::new(Arc::clone(link));
    thread::Builder::new().name("wbeam-clipboard".into()).spawn(move || {
        if let Err(err) = serve(exchange, pasted, &started) {
            // Told to whoever still waits for the start, else to the log.
            if let Err(mpsc::SendError(Err(err))) = started.send(Err(err)) {
                eprintln!("[wbeam] the clipboard is no longer shared: {err:#}");
            }
        }
    })?;
    answer
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| anyhow!("the desktop does not answer"))??;
    link.on_paste(paste);
    Ok(())
}

/// Share the clipboard for as long as the program runs. False, after one line in
/// the log, where the desktop does not allow it.
pub(crate) fn start(link: &Arc<Link>) -> bool {
    let shared = run_on_thread(gnome::serve, link).or_else(|gnome| {
        run_on_thread(wayland::serve, link)
            .map_err(|wayland| anyhow!("GNOME: {gnome:#}; Wayland: {wayland:#}"))
    });
    match shared {
        Ok(()) => println!("[wbeam] the clipboard is shared with the device"),
        Err(err) => eprintln!("[wbeam] the clipboard cannot be shared on this desktop: {err:#}"),
    }
    link.shares_clipboard()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| kind.to_string()).collect()
    }

    fn sent(link: &Link) -> Option<Vec<u8>> {
        link.aux.pop().map(|payload| payload[1..].to_vec())
    }

    #[test]
    fn only_text_that_is_no_password_is_read() {
        assert_eq!(
            readable(&types(&["UTF8_STRING", "text/plain;charset=utf-8"])),
            Some(TEXT_TYPES[0])
        );
        assert_eq!(readable(&types(&["image/png", "UTF8_STRING"])), Some("UTF8_STRING"));
        assert_eq!(readable(&types(&["image/png", "text/html"])), None);
        assert_eq!(readable(&types(&["UTF8_STRING", "x-kde-passwordManagerHint"])), None);
    }

    #[test]
    fn what_the_device_copied_does_not_come_back_to_it() {
        let link = Arc::new(Link::default());
        let mut exchange = Exchange::new(Arc::clone(&link));
        assert!(exchange.pasted("from the device"));
        // A clipboard manager takes it over.
        exchange.copied(b"from the device");
        assert_eq!(sent(&link), None);
        exchange.copied(b"from the computer");
        assert_eq!(sent(&link), Some(b"from the computer".to_vec()));
        exchange.copied(b"from the computer");
        assert_eq!(sent(&link), None, "not twice");
        assert!(!exchange.pasted("from the computer"), "nor back");
        // After a picture was copied, the same text is new again.
        exchange.forget();
        assert!(exchange.pasted("from the computer"));
    }

    /// Against the desktop that runs, with wl-clipboard installed:
    /// `cargo test -p wbeamd-streamer -- --ignored clipboard`.
    #[test]
    #[ignore = "needs a Wayland desktop and takes its clipboard"]
    fn the_clipboard_of_this_desktop_goes_both_ways() {
        use std::process::{Command, Stdio};
        // wl-copy stays behind to serve the text, so nothing of it is read.
        let copy = |text: &str| {
            let mut wl_copy = Command::new("wl-copy");
            wl_copy.arg(text).stdout(Stdio::null()).stderr(Stdio::null());
            assert!(wl_copy.status().unwrap().success());
        };
        let pause = || thread::sleep(Duration::from_millis(700));
        copy("copied before");
        let link = Arc::new(Link::default());
        assert!(start(&link));
        pause();
        assert_eq!(sent(&link), None, "what was there already stays");
        copy("from the computer");
        pause();
        assert_eq!(sent(&link), Some(b"from the computer".to_vec()));
        link.paster().unwrap().send("from the device".into()).unwrap();
        pause();
        let pasted = Command::new("wl-paste").arg("--no-newline").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&pasted.stdout), "from the device");
        pause();
        assert_eq!(sent(&link), None, "not back to where it came from");
    }

    #[test]
    fn a_text_that_does_not_fit_is_not_sent_at_all() {
        let link = Arc::new(Link::default());
        let mut exchange = Exchange::new(Arc::clone(&link));
        exchange.copied(&vec![b'a'; MAX_BYTES + 1]);
        assert_eq!(sent(&link), None);
        exchange.copied(&vec![b'a'; MAX_BYTES]);
        assert_eq!(sent(&link).map(|text| text.len()), Some(MAX_BYTES));
    }

    #[test]
    fn a_long_text_goes_through_a_pipe_and_a_silent_owner_is_given_up() {
        let (read, write) = pipe().unwrap();
        let text = vec![b'x'; 2 * MAX_BYTES];
        let writer = thread::spawn(move || hand_over(write, &text));
        assert_eq!(receive(read).unwrap().len(), MAX_BYTES + 1);
        let _ = writer.join();
        let (read, _held_open) = pipe().unwrap();
        assert_eq!(receive(read).unwrap_err().kind(), ErrorKind::TimedOut);
    }
}
