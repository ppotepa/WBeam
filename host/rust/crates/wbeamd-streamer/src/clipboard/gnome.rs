//! GNOME's clipboard, through a RemoteDesktop session of Mutter that is only
//! for this. No question, and no sign of screen sharing: it is never started.

use std::collections::HashMap;

use anyhow::{Context, Result};
use ashpd::zbus::export::futures_util::StreamExt;
use ashpd::zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};
use ashpd::zbus::{Connection, Proxy};
use tokio::sync::mpsc::UnboundedReceiver;

use super::{hand_over, readable, receive, Exchange, Started, TEXT_TYPES};

const REMOTE_DESKTOP: &str = "org.gnome.Mutter.RemoteDesktop";

pub(super) fn serve(
    exchange: Exchange,
    pasted: UnboundedReceiver<String>,
    started: &Started,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(share(exchange, pasted, started))
}

/// Whether the clipboard is ours, and which kinds it offers.
fn owner_in(options: &HashMap<String, OwnedValue>) -> (bool, Vec<String>) {
    let ours =
        options.get("session-is-owner").is_some_and(|value| matches!(**value, Value::Bool(true)));
    // Mutter wraps the list in a structure of one.
    let types = options.get("mime-types").and_then(|value| match &**value {
        Value::Structure(wrapped) => wrapped.fields().first(),
        list => Some(list),
    });
    let types = match types {
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(|kind| match kind {
                Value::Str(kind) => Some(kind.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    (ours, types)
}

async fn read(session: &Proxy<'_>, kind: &str) -> Result<Vec<u8>> {
    let pipe: OwnedFd = session.call("SelectionRead", &(kind,)).await?;
    Ok(tokio::task::spawn_blocking(move || receive(pipe.into())).await??)
}

async fn write(session: &Proxy<'_>, serial: u32, text: String) -> Result<()> {
    let pipe: OwnedFd = session.call("SelectionWrite", &(serial,)).await?;
    Ok(tokio::task::spawn_blocking(move || hand_over(pipe.into(), text.as_bytes())).await??)
}

async fn share(
    mut exchange: Exchange,
    mut pasted: UnboundedReceiver<String>,
    started: &Started,
) -> Result<()> {
    let connection = Connection::session().await?;
    let path = "/org/gnome/Mutter/RemoteDesktop";
    let desktop = Proxy::new(&connection, REMOTE_DESKTOP, path, REMOTE_DESKTOP).await?;
    let path: OwnedObjectPath =
        desktop.call("CreateSession", &()).await.context("GNOME's interface is not there")?;
    let interface = "org.gnome.Mutter.RemoteDesktop.Session";
    let session = Proxy::new(&connection, REMOTE_DESKTOP, path, interface).await?;
    let no_options = HashMap::<&str, Value>::new();
    session.call::<_, _, ()>("EnableClipboard", &(no_options,)).await?;
    // Listened to only now: what is on the clipboard already stays here.
    let mut owners = session.receive_signal("SelectionOwnerChanged").await?;
    let mut transfers = session.receive_signal("SelectionTransfer").await?;
    let mut closed = session.receive_signal("Closed").await?;
    // Nobody waits any more: the start was given up, so nothing is shared.
    if started.send(Ok(())).is_err() {
        return Ok(());
    }

    // The device's text, for whoever pastes it.
    let mut held = String::new();
    loop {
        tokio::select! {
            text = pasted.recv() => {
                let Some(text) = text else { return Ok(()) };
                if exchange.pasted(&text) {
                    held = text;
                    let kinds = Value::from(TEXT_TYPES.to_vec());
                    let offer = HashMap::from([("mime-types", kinds)]);
                    if let Err(err) = session.call::<_, _, ()>("SetSelection", &(offer,)).await {
                        eprintln!("[wbeam] GNOME did not take the device's clipboard: {err}");
                        exchange.forget();
                    }
                }
            }
            Some(signal) = owners.next() => {
                let options: HashMap<String, OwnedValue> = signal.body().deserialize()?;
                let (ours, types) = owner_in(&options);
                if ours {
                    continue;
                }
                match readable(&types) {
                    Some(kind) => match read(&session, kind).await {
                        Ok(text) => exchange.copied(&text),
                        Err(err) => eprintln!("[wbeam] cannot read the clipboard: {err:#}"),
                    },
                    None => exchange.forget(),
                }
            }
            Some(signal) = transfers.next() => {
                let (_, serial): (String, u32) = signal.body().deserialize()?;
                let done = write(&session, serial, held.clone()).await.is_ok();
                let answer = session.call::<_, _, ()>("SelectionWriteDone", &(serial, done)).await;
                if let Err(err) = answer {
                    eprintln!("[wbeam] GNOME did not take the pasted text: {err}");
                }
            }
            _ = closed.next() => anyhow::bail!("GNOME ended the session"),
        }
    }
}
