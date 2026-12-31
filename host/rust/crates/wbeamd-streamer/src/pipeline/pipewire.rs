//! pipewiresrc does not always notice that PipeWire ended, and then delivers no
//! picture for ever. A connection of our own that says nothing always does.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;

use gstreamer::glib;

/// True, and the loop ends, once PipeWire is gone.
pub(crate) fn watch_pipewire(main_loop: &glib::MainLoop) -> Arc<AtomicBool> {
    let gone = Arc::new(AtomicBool::new(false));
    let (flag, main_loop) = (Arc::clone(&gone), main_loop.clone());
    if let Some(socket) = socket() {
        on_end(&socket, move || {
            flag.store(true, Ordering::Release);
            // Queued, so it also ends a loop that does not run yet.
            glib::idle_add_once(move || main_loop.quit());
        });
    }
    gone
}

/// Where PipeWire's own programs look for it.
fn socket() -> Option<PathBuf> {
    let name = std::env::var_os("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
    let dir = std::env::var_os("PIPEWIRE_RUNTIME_DIR").or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))?;
    Some(Path::new(&dir).join(name))
}

fn on_end(socket: &Path, ended: impl FnOnce() + Send + 'static) {
    let Ok(mut server) = UnixStream::connect(socket) else {
        return;
    };
    thread::spawn(move || {
        let _ = io::copy(&mut server, &mut io::sink());
        ended();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn the_stream_learns_that_pipewire_ended() {
        let path = std::env::temp_dir().join(format!("wbeam-pipewire-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let server = UnixListener::bind(&path).unwrap();
        let (ended, end) = mpsc::channel();
        on_end(&path, move || ended.send(()).unwrap());

        let (connection, _) = server.accept().unwrap();
        assert!(end.recv_timeout(Duration::from_millis(200)).is_err(), "PipeWire still runs");
        drop(connection);

        end.recv_timeout(Duration::from_secs(5)).expect("PipeWire is gone");
        std::fs::remove_file(&path).unwrap();
    }
}
