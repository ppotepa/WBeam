//! GNOME's own screen casting and input, through Mutter's D-Bus interfaces.
//!
//! A RemoteDesktop session with a linked ScreenCast session: a new display
//! (`RecordVirtual`) or a monitor (`RecordMonitor`), and input through the
//! `Notify*` calls of the same session. No driver, no permission and no
//! question. GNOME ends both, and removes the display, when our connection
//! closes, however the streamer ends.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use ashpd::zbus::export::futures_util::StreamExt;
use ashpd::zbus::zvariant::{OwnedObjectPath, Value};
use ashpd::zbus::{Connection, Proxy};
use tokio::sync::{mpsc, oneshot};

const REMOTE_DESKTOP: &str = "org.gnome.Mutter.RemoteDesktop";
const SCREEN_CAST: &str = "org.gnome.Mutter.ScreenCast";
/// The first version that can add a display.
const VIRTUAL_DISPLAY_VERSION: u32 = 4;
/// GNOME draws the pointer into the picture.
const CURSOR_EMBEDDED: u32 = 1;
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// What to show.
pub(crate) enum Record {
    /// A new display, as large as the pipeline asks for.
    NewDisplay,
    /// The monitor at this connector.
    Monitor(String),
    /// No picture: only for typing.
    Nothing,
}

/// One input event. Positions are on the stream: pixels of a monitor, and the
/// desktop's units for a new display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Call {
    TouchDown { slot: u32, x: f64, y: f64 },
    TouchMotion { slot: u32, x: f64, y: f64 },
    TouchUp { slot: u32 },
    PointerTo { x: f64, y: f64 },
    Button { code: u16, down: bool },
    /// Steps of a wheel, down or right positive.
    Scroll { horizontal: bool, steps: i32 },
    /// An evdev key code.
    Key { code: u16, down: bool },
    Keysym { sym: u32, down: bool },
}

/// Sends input to the session, in the order of the calls.
#[derive(Clone, Debug)]
pub(crate) struct Remote(mpsc::UnboundedSender<Call>);

impl Remote {
    /// A session of its own that only types, for a picture that does not come
    /// from GNOME. It starts with the first key, as GNOME shows a sign then.
    pub(crate) fn keys_only() -> Self {
        let (calls, mut receiver) = mpsc::unbounded_channel::<Call>();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let Ok(runtime) = runtime else {
                return;
            };
            runtime.block_on(async {
                let Some(first) = receiver.recv().await else {
                    return;
                };
                let opened = async {
                    let connection = Connection::session().await?;
                    anyhow::Ok(Session::open(&connection, &Record::Nothing).await?.0)
                };
                let session = match opened.await {
                    Ok(session) => session,
                    Err(err) => return eprintln!("[wbeam-input] cannot type text: {err:#}"),
                };
                let mut last_error = String::new();
                session.pass(first, &mut last_error).await;
                while let Some(call) = receiver.recv().await {
                    session.pass(call, &mut last_error).await;
                }
            });
        });
        Self(calls)
    }

    pub(crate) fn send(&self, call: Call) {
        // Without the session there is nothing to control.
        let _ = self.0.send(call);
    }

    /// The calls arrive at the receiver, whatever desktop passes them on.
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<Call>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (Self(sender), receiver)
    }
}

/// A running session.
#[derive(Debug)]
pub(crate) struct Cast {
    pub node_id: u32,
    pub remote: Remote,
    /// GNOME ended the session, for example because the user stopped it.
    pub ended: Arc<AtomicBool>,
}

/// Whether this desktop has both interfaces.
pub(crate) async fn available() -> bool {
    let ask = async {
        let connection = Connection::session().await?;
        version(&connection, REMOTE_DESKTOP).await?;
        version(&connection, SCREEN_CAST).await
    };
    matches!(tokio::time::timeout(ANSWER_WITHIN, ask).await, Ok(Ok(_)))
}

async fn version(connection: &Connection, service: &'static str) -> ashpd::zbus::Result<u32> {
    let path = format!("/{}", service.replace('.', "/"));
    let proxy = Proxy::new(connection, service, path, service).await?;
    proxy.get_property::<i32>("Version").await.map(|version| version.max(0) as u32)
}

/// Starts a session on a thread of its own, which lives as long as the program.
pub(crate) async fn start(record: Record) -> Result<Cast> {
    let (calls, receiver) = mpsc::unbounded_channel();
    let (started, answer) = oneshot::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ended);
    thread::Builder::new()
        .name("wbeam-mutter".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            match runtime {
                Ok(runtime) => runtime.block_on(serve(record, started, receiver, &flag)),
                Err(err) => drop(started.send(Err(err.into()))),
            }
        })
        .context("cannot start a thread for GNOME's session")?;
    let node_id = tokio::time::timeout(ANSWER_WITHIN * 2, answer)
        .await
        .context("GNOME does not answer. Try again.")?
        .context("GNOME's session ended at once")??;
    Ok(Cast { node_id, remote: Remote(calls), ended })
}

struct Session {
    remote_desktop: Proxy<'static>,
    stream: OwnedObjectPath,
}

impl Session {
    /// Returns the session and the PipeWire node of its picture.
    async fn open(connection: &Connection, record: &Record) -> Result<(Self, u32)> {
        if matches!(record, Record::NewDisplay)
            && version(connection, SCREEN_CAST).await? < VIRTUAL_DISPLAY_VERSION
        {
            anyhow::bail!(
                "This version of GNOME can't add a display by itself. Use the EVDI driver, \
                 or mirror a screen."
            );
        }
        let desktop = Proxy::new(
            connection,
            REMOTE_DESKTOP,
            "/org/gnome/Mutter/RemoteDesktop",
            REMOTE_DESKTOP,
        )
        .await?;
        let path: OwnedObjectPath = desktop.call("CreateSession", &()).await?;
        let remote_desktop = Proxy::new(
            connection,
            REMOTE_DESKTOP,
            path,
            "org.gnome.Mutter.RemoteDesktop.Session",
        )
        .await?;
        if matches!(record, Record::Nothing) {
            remote_desktop.call::<_, _, ()>("Start", &()).await?;
            let stream = OwnedObjectPath::try_from("/")?;
            return Ok((Self { remote_desktop, stream }, 0));
        }
        let id: String = remote_desktop.get_property("SessionId").await?;

        let cast = Proxy::new(connection, SCREEN_CAST, "/org/gnome/Mutter/ScreenCast", SCREEN_CAST)
            .await?;
        let linked = HashMap::from([("remote-desktop-session-id", Value::from(id.as_str()))]);
        let path: OwnedObjectPath = cast.call("CreateSession", &(linked,)).await?;
        let screen_cast =
            Proxy::new(connection, SCREEN_CAST, path, "org.gnome.Mutter.ScreenCast.Session")
                .await?;
        let mut options = HashMap::from([("cursor-mode", Value::from(CURSOR_EMBEDDED))]);
        let stream: OwnedObjectPath = match record {
            Record::NewDisplay => {
                // No sign in the top bar that the screen is being shared: it
                // is a screen of its own.
                options.insert("is-platform", Value::from(true));
                screen_cast.call("RecordVirtual", &(options,)).await?
            }
            Record::Monitor(connector) => {
                screen_cast.call("RecordMonitor", &(connector.as_str(), options)).await?
            }
            Record::Nothing => unreachable!("handled above"),
        };
        let events = Proxy::new(
            connection,
            SCREEN_CAST,
            stream.clone(),
            "org.gnome.Mutter.ScreenCast.Stream",
        )
        .await?;
        // Before the start, so that the node is not missed.
        let mut added = events.receive_signal("PipeWireStreamAdded").await?;
        remote_desktop.call::<_, _, ()>("Start", &()).await?;
        let node_id = added
            .next()
            .await
            .context("GNOME gave no picture")?
            .body()
            .deserialize()?;
        Ok((Self { remote_desktop, stream }, node_id))
    }

    /// Passes the input on, and says once why GNOME refuses it.
    async fn pass(&self, call: Call, last_error: &mut String) {
        if let Err(err) = self.notify(call).await {
            let error = err.to_string();
            if error != *last_error {
                eprintln!("[wbeam-input] GNOME refused {call:?}: {error}");
                *last_error = error;
            }
        }
    }

    async fn notify(&self, call: Call) -> ashpd::zbus::Result<()> {
        let session = &self.remote_desktop;
        let stream = self.stream.as_str();
        match call {
            Call::TouchDown { slot, x, y } => {
                session.call("NotifyTouchDown", &(stream, slot, x, y)).await
            }
            Call::TouchMotion { slot, x, y } => {
                session.call("NotifyTouchMotion", &(stream, slot, x, y)).await
            }
            Call::TouchUp { slot } => session.call("NotifyTouchUp", &(slot,)).await,
            Call::PointerTo { x, y } => {
                session.call("NotifyPointerMotionAbsolute", &(stream, x, y)).await
            }
            Call::Button { code, down } => {
                session.call("NotifyPointerButton", &(i32::from(code), down)).await
            }
            Call::Scroll { horizontal, steps } => {
                let axis = u32::from(horizontal);
                session.call("NotifyPointerAxisDiscrete", &(axis, steps)).await
            }
            Call::Key { code, down } => {
                session.call("NotifyKeyboardKeycode", &(u32::from(code), down)).await
            }
            Call::Keysym { sym, down } => {
                session.call("NotifyKeyboardKeysym", &(sym, down)).await
            }
        }
    }
}

async fn serve(
    record: Record,
    started: oneshot::Sender<Result<u32>>,
    mut calls: mpsc::UnboundedReceiver<Call>,
    ended: &AtomicBool,
) {
    let opened = async {
        let connection = Connection::session().await?;
        let (session, node_id) = Session::open(&connection, &record).await?;
        let closed = session.remote_desktop.receive_signal("Closed").await?;
        anyhow::Ok((session, node_id, closed))
    };
    let (session, node_id, mut closed) = match opened.await {
        Ok(opened) => opened,
        Err(err) => {
            let _ = started.send(Err(err.context("GNOME did not share the screen")));
            return;
        }
    };
    if started.send(Ok(node_id)).is_err() {
        return;
    }
    let mut last_error = String::new();
    loop {
        tokio::select! {
            call = calls.recv() => {
                // Nobody is left to control, so GNOME ends the session with us.
                let Some(call) = call else { break };
                session.pass(call, &mut last_error).await;
            }
            _ = closed.next() => {
                ended.store(true, Ordering::Release);
                break;
            }
        }
    }
    let _ = session.remote_desktop.call::<_, _, ()>("Stop", &()).await;
}
