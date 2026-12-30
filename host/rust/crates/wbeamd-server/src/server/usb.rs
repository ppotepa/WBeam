//! Devices on the cable without USB debugging (docs/DEVELOPMENT.md): what the panel
//! asks about them, and the session that each one gets instead of an app launch.

use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;
use wbeamd_core::infra::adb::{DecoderLimit, DeviceScreen};
use wbeamd_core::infra::cable;
use wbeamd_usb::{Hello, Limit, Session, Usb};

use crate::AppState;

/// How soon a device hears that its stream is over.
const SWEEP: Duration = Duration::from_secs(1);

/// What the apps on the cable say goes to the sessions, which ask there
/// instead of adb.
pub(crate) fn new() -> std::sync::Arc<Usb> {
    Usb::new(|serial, hello| cable::set(serial, hello.map(cable_device)))
}

fn cable_device(hello: &Hello) -> cable::CableDevice {
    let limit = |limit: Limit| DecoderLimit {
        width: limit.width,
        height: limit.height,
        block: (limit.block_w, limit.block_h),
        blocks: limit.blocks,
        turns: limit.turns,
    };
    cable::CableDevice {
        screen: DeviceScreen {
            size: format!("{}x{}", hello.width, hello.height),
            dpi: Some(hello.density).filter(|density| *density > 0),
        },
        h264: hello.h264.map(limit),
        h265: hello.h265.map(limit),
    }
}

/// Look at the cable for as long as the service runs.
pub(crate) fn watch(state: AppState) {
    tokio::spawn(state.usb.clone().watch());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP).await;
            sweep(&state).await;
        }
    });
}

/// A stream that was stopped, or that ended by itself, ends on its device too.
pub(crate) async fn sweep(state: &AppState) {
    for serial in state.usb.sessions() {
        let live = match state.sessions.find_session(Some(&serial), None).await {
            Some(core) => core.is_live().await,
            None => false,
        };
        if !live {
            state.usb.set_session(&serial, None);
        }
    }
}

/// A stream started: what the launch of the app carries over adb goes through
/// the cable instead.
pub(crate) fn started(state: &AppState, serial: Option<&str>, stream_port: u16) {
    let Some(serial) = serial.map(str::trim).filter(|serial| cable::is_cable(serial)) else {
        return;
    };
    // The panel wrote the key before it asked for the start.
    let Some(key) = state.access.session_key(stream_port) else {
        warn!(serial, stream_port, "usb: the session has no key");
        return;
    };
    let session = Session {
        serial: serial.to_string(),
        stream_port,
        control_port: state.sessions.control_port,
        key,
        input: state.access.session_value(stream_port, "touch").as_deref() == Some("1"),
    };
    state.usb.set_session(serial, Some(session));
}

pub(crate) async fn get_devices(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!({ "devices": state.usb.list() }))
}

#[derive(Deserialize)]
pub(crate) struct Connect {
    id: String,
}

/// The panel's "Connect".
pub(crate) async fn post_connect(State(state): State<AppState>, Query(query): Query<Connect>) -> Response {
    match state.usb.connect(&query.id).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(error) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": error }))).into_response(),
    }
}
