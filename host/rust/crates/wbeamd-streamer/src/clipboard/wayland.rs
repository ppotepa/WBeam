//! The clipboard of KDE and of the wlroots desktops, through the data control
//! protocol of Wayland: the standardised one, else the one of wlroots.

use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd};

use anyhow::{bail, Context, Result};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::UnboundedReceiver;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, Proxy, QueueHandle,
};

use super::{hand_over, pipe, readable, receive, Exchange, Started, TEXT_TYPES};

/// Offered beside our text, to know our own clipboard again.
const OURS: &str = "application/x-waybeam";

/// Wait up to a tenth of a second for something to read.
fn something_within_a_moment(connection: std::os::fd::BorrowedFd) -> bool {
    let mut fd = libc::pollfd { fd: connection.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // Safety: one descriptor, which is borrowed for the call.
    unsafe { libc::poll(&mut fd, 1, 100) > 0 }
}

struct Probe;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub(super) fn serve(
    exchange: Exchange,
    pasted: UnboundedReceiver<String>,
    started: &Started,
) -> Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland desktop")?;
    let (globals, _) = registry_queue_init::<Probe>(&connection)?;
    let offers = |name: &str| {
        globals.contents().with_list(|list| list.iter().any(|global| global.interface == name))
    };
    if offers("ext_data_control_manager_v1") {
        ext::share(&connection, exchange, pasted, started)
    } else if offers("zwlr_data_control_manager_v1") {
        wlr::share(&connection, exchange, pasted, started)
    } else {
        bail!("it has no data control protocol")
    }
}

/// The two protocols have the same requests and events under other names.
macro_rules! data_control {
    ($module:ident, $($protocol:ident)::+,
     $manager_module:ident::$Manager:ident, $device_module:ident::$Device:ident,
     $source_module:ident::$Source:ident, $offer_module:ident::$Offer:ident) => {
        mod $module {
            use super::*;
            use $($protocol)::+::$device_module::{self, $Device};
            use $($protocol)::+::$manager_module::$Manager;
            use $($protocol)::+::$offer_module::{self, $Offer};
            use $($protocol)::+::$source_module::{self, $Source};

            struct State {
                exchange: Exchange,
                /// The kinds that each new offer names.
                offers: HashMap<ObjectId, Vec<String>>,
                /// Set when the clipboard changed, to what holds it now.
                selected: Option<Option<$Offer>>,
                /// The device's text, for whoever pastes it.
                held: String,
                finished: bool,
            }

            impl State {
                fn drop_offer(&mut self, offer: $Offer) {
                    self.offers.remove(&offer.id());
                    offer.destroy();
                }

                /// Read what the new owner of the clipboard offers.
                fn read(&mut self, offer: $Offer, connection: &Connection) -> Result<()> {
                    let types = self.offers.remove(&offer.id()).unwrap_or_default();
                    if !types.iter().any(|kind| kind == OURS) {
                        match readable(&types) {
                            Some(kind) => {
                                let (read, write) = pipe()?;
                                offer.receive(kind.to_string(), write.as_fd());
                                connection.flush()?;
                                drop(write);
                                match receive(read) {
                                    Ok(text) => self.exchange.copied(&text),
                                    Err(err) => eprintln!("[wbeam] cannot read the clipboard: {err}"),
                                }
                            }
                            None => self.exchange.forget(),
                        }
                    }
                    offer.destroy();
                    Ok(())
                }
            }

            impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
                fn event(
                    _: &mut Self,
                    _: &wl_registry::WlRegistry,
                    _: wl_registry::Event,
                    _: &GlobalListContents,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
            delegate_noop!(State: ignore wl_seat::WlSeat);
            delegate_noop!(State: $Manager);

            impl Dispatch<$Device, ()> for State {
                fn event(
                    state: &mut Self,
                    _: &$Device,
                    event: $device_module::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    match event {
                        $device_module::Event::DataOffer { id } => {
                            state.offers.insert(id.id(), Vec::new());
                        }
                        $device_module::Event::Selection { id } => {
                            if let Some(Some(unread)) = state.selected.replace(id) {
                                state.drop_offer(unread);
                            }
                        }
                        // What is merely marked is not on the clipboard.
                        $device_module::Event::PrimarySelection { id: Some(offer) } => {
                            state.drop_offer(offer);
                        }
                        $device_module::Event::Finished => state.finished = true,
                        _ => {}
                    }
                }

                event_created_child!(State, $Device, [
                    $device_module::EVT_DATA_OFFER_OPCODE => ($Offer, ()),
                ]);
            }

            impl Dispatch<$Offer, ()> for State {
                fn event(
                    state: &mut Self,
                    offer: &$Offer,
                    event: $offer_module::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    if let $offer_module::Event::Offer { mime_type } = event {
                        state.offers.entry(offer.id()).or_default().push(mime_type);
                    }
                }
            }

            impl Dispatch<$Source, ()> for State {
                fn event(
                    state: &mut Self,
                    source: &$Source,
                    event: $source_module::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    match event {
                        $source_module::Event::Send { fd, .. } => {
                            // Elsewhere, so that a slow reader holds nothing up.
                            let text = state.held.clone();
                            std::thread::spawn(move || hand_over(fd, text.as_bytes()));
                        }
                        $source_module::Event::Cancelled => source.destroy(),
                        _ => {}
                    }
                }
            }

            pub(super) fn share(
                connection: &Connection,
                exchange: Exchange,
                mut pasted: UnboundedReceiver<String>,
                started: &Started,
            ) -> Result<()> {
                let (globals, mut queue) = registry_queue_init::<State>(connection)?;
                let handle = queue.handle();
                let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).context("no seat")?;
                let manager: $Manager = globals.bind(&handle, 1..=1, ())?;
                let device = manager.get_data_device(&seat, &handle, ());
                let mut state = State {
                    exchange,
                    offers: HashMap::new(),
                    selected: None,
                    held: String::new(),
                    finished: false,
                };
                // What is on the clipboard already stays here.
                queue.roundtrip(&mut state)?;
                if let Some(Some(offer)) = state.selected.take() {
                    state.drop_offer(offer);
                }
                // Nobody waits any more: the start was given up.
                if started.send(Ok(())).is_err() {
                    return Ok(());
                }

                loop {
                    queue.dispatch_pending(&mut state)?;
                    match state.selected.take() {
                        Some(Some(offer)) => state.read(offer, connection)?,
                        Some(None) => state.exchange.forget(),
                        None => {}
                    }
                    match pasted.try_recv() {
                        Ok(text) if state.exchange.pasted(&text) => {
                            state.held = text;
                            let source = manager.create_data_source(&handle, ());
                            for kind in TEXT_TYPES.into_iter().chain([OURS]) {
                                source.offer(kind.to_string());
                            }
                            device.set_selection(Some(&source));
                        }
                        Ok(_) | Err(TryRecvError::Empty) => {}
                        Err(TryRecvError::Disconnected) => return Ok(()),
                    }
                    if state.finished {
                        bail!("the desktop ended it");
                    }
                    queue.flush()?;
                    if let Some(events) = queue.prepare_read() {
                        if something_within_a_moment(events.connection_fd()) {
                            events.read()?;
                        }
                    }
                }
            }
        }
    };
}

data_control!(
    ext,
    wayland_protocols::ext::data_control::v1::client,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1
);
data_control!(
    wlr,
    wayland_protocols_wlr::data_control::v1::client,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1
);
