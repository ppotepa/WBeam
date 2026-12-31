//! PipeWire pictures, and the Wayland XDG portal session for them.
//!
//! Requests a `ScreenCast` portal session, lets the user pick a monitor,
//! and returns the PipeWire file descriptor + node ID needed to build the
//! GStreamer source element.

use std::fs::File;
use std::os::unix::io::OwnedFd;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use ashpd::desktop::screencast::{Screencast, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use ashpd::WindowIdentifier;

use crate::cli::{ResolvedConfig, WaylandSourceType};
use crate::gnome::{Monitor, SharedPlacement};

use super::backend::mutter::Remote;

/// A picture that PipeWire delivers.
#[derive(Debug)]
pub struct PipeWireStream {
    /// PipeWire node ID for the selected source.
    pub node_id: u32,
    pub source: Source,
}

#[derive(Debug)]
pub enum Source {
    /// The portal hands over its own connection to PipeWire, which `OwnedFd`
    /// closes on drop.
    Portal {
        fd: OwnedFd,
        /// Where the shared screen is on the desktop, if the portal says so.
        position: Option<(i32, i32)>,
    },
    /// From GNOME itself, see `backend::mutter`.
    Gnome(Gnome),
    /// From KDE itself, see `backend::kwin`.
    Kde(Kde),
}

#[derive(Debug)]
pub struct Kde {
    pub remote: Remote,
    pub ended: Arc<AtomicBool>,
    pub placement: SharedPlacement,
    /// An existing screen, and not a new display.
    pub mirror: bool,
    /// KWin's name for the screen that is shown.
    pub screen: String,
}

#[derive(Debug)]
pub struct Gnome {
    pub remote: Remote,
    pub ended: Arc<AtomicBool>,
    pub view: GnomeView,
}

/// What GNOME shows.
#[derive(Debug)]
pub enum GnomeView {
    /// A new display. The connectors that were there `before`, to find it, and
    /// the lock that keeps another streamer from adding one until it is found.
    NewDisplay { before: Vec<String>, lock: Option<File> },
    Mirror(Monitor),
}

/// Open a screencasting portal session and return the PipeWire stream handle.
pub async fn request_portal_stream(cfg: &ResolvedConfig) -> Result<PipeWireStream> {
    let proxy = Screencast::new().await?;
    let source_type = match cfg.wayland_source_type {
        WaylandSourceType::Monitor => SourceType::Monitor,
        WaylandSourceType::Virtual => SourceType::Virtual,
    };
    // A portal that lacks the source closes the session, and the next call
    // would then fail with an unrelated "Invalid session".
    if let Ok(available) = proxy.available_source_types().await {
        if !available.contains(source_type) {
            bail!(missing_source_message(source_type));
        }
    }
    let restore_token = cfg
        .restore_token_file
        .as_deref()
        .and_then(read_restore_token_file);

    let session = match open_session(&proxy, cfg, source_type, restore_token.as_deref()).await {
        Err(err) if restore_token.is_some() => {
            eprintln!("[wbeam] restore-token select failed, retrying without token: {err}");
            // The failed attempt closed its session.
            open_session(&proxy, cfg, source_type, None).await
        }
        result => result,
    }?;

    let results = proxy
        .start(&session, &WindowIdentifier::default())
        .await
        .map_err(readable)?
        .response()
        .map_err(readable)?;
    if let Some(token) = results.restore_token() {
        if let Some(path) = cfg.restore_token_file.as_deref() {
            if let Err(err) = write_restore_token_file(path, token) {
                eprintln!("[wbeam] failed to save restore token to {path}: {err}");
            }
        }
    }
    // Extract node_id directly from the reference — no .cloned() heap copy.
    let stream = results.streams().first().context("Portal returned no streams")?;
    let node_id = stream.pipe_wire_node_id();
    let position = stream.position();

    // The portal hands us ownership of the fd; `OwnedFd` closes it on drop.
    let fd = proxy.open_pipe_wire_remote(&session).await?;

    Ok(PipeWireStream { node_id, source: Source::Portal { fd, position } })
}

async fn open_session<'a>(
    proxy: &Screencast<'a>,
    cfg: &ResolvedConfig,
    source_type: SourceType,
    restore_token: Option<&str>,
) -> Result<Session<'a, Screencast<'a>>> {
    let persist_mode = match cfg.portal_persist_mode {
        1 => PersistMode::Application,
        2 => PersistMode::ExplicitlyRevoked,
        _ => PersistMode::DoNot,
    };
    let session = proxy.create_session().await.map_err(readable)?;
    proxy
        .select_sources(
            &session,
            cfg.cursor_mode,
            source_type.into(),
            false, // multiple=false: single monitor, no extra allocations
            restore_token,
            persist_mode,
        )
        .await
        .map_err(readable)?
        .response()
        .map_err(readable)?;
    Ok(session)
}

fn missing_source_message(source_type: SourceType) -> &'static str {
    match source_type {
        SourceType::Virtual => {
            "This desktop's screen sharing can't add a display. Use the EVDI driver, or mirror a screen."
        }
        _ => "This desktop's screen sharing can't show a whole screen.",
    }
}

/// The panel shows this text, so it names what happened on the desktop.
fn readable(err: ashpd::Error) -> anyhow::Error {
    match err {
        // Without a program that asks, Sway's portal answers "cancelled" at once.
        ashpd::Error::Response(ResponseError::Cancelled)
            if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| name.to_lowercase().contains("sway")) =>
        {
            anyhow!("Sway did not ask which screen to share, or the question was cancelled. Install slurp and try again.")
        }
        ashpd::Error::Response(ResponseError::Cancelled) => {
            anyhow!("Screen sharing was cancelled in the desktop's permission window.")
        }
        ashpd::Error::Response(ResponseError::Other) => {
            anyhow!("The desktop did not share the screen. Try again.")
        }
        other => other.into(),
    }
}

fn read_restore_token_file(path: &str) -> Option<String> {
    let value = std::fs::read_to_string(path).ok()?;
    let token = value.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn write_restore_token_file(path: &str, token: &str) -> Result<()> {
    let parent = Path::new(path).parent().map(|p| p.to_path_buf());
    if let Some(dir) = parent {
        std::fs::create_dir_all(&dir)?;
    }
    std::fs::write(path, token.as_bytes())?;
    Ok(())
}
