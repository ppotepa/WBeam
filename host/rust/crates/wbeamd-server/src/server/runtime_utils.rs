#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use wbeamd_api::ErrorResponse;
use wbeamd_core::{CoreError, DaemonCore};

pub(crate) async fn core_error_response(
    core: Arc<DaemonCore>,
    err: CoreError,
) -> axum::response::Response {
    let status = match err {
        CoreError::Validation(_) | CoreError::UnsupportedHost(_) | CoreError::NoDevice => {
            StatusCode::BAD_REQUEST
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };

    let resp: ErrorResponse = core.error_response(err.to_string()).await;
    (status, Json(resp)).into_response()
}

pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        let mut sigterm = signal(SignalKind::terminate()).expect("sigterm handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = sigterm.recv() => {},
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub(crate) fn default_daemon_root() -> PathBuf {
    #[cfg(windows)]
    return std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));

    #[cfg(not(windows))]
    {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        // host/rust/crates/wbeamd-server -> repo root is 4 levels up.
        path.join("../../../../")
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from("."))
    }
}
