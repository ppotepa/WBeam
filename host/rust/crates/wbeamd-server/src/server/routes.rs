use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;

use axum::{
    extract::{Query, Request, State},
    http::{header, HeaderMap, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use wbeamd_core::infra::process::build_revision;

use crate::server::files::post_file;
use crate::server::usb::{get_devices, post_connect};
use crate::*;

pub(crate) fn build_router(app_state: AppState) -> Router {
    Router::new()
        .route("/status", get(get_status))
        .route("/host-probe", get(get_host_probe))
        .route("/health", get(get_health))
        .route("/presets", get(get_presets))
        .route("/metrics", get(get_metrics))
        .route("/speedtest", get(get_speedtest))
        .route("/virtual/probe", get(get_virtual_probe))
        .route("/virtual/doctor", get(get_virtual_doctor))
        .route("/start", post(post_start))
        .route("/stop", post(post_stop))
        .route("/apply", post(post_apply))
        .route("/client-metrics", post(post_client_metrics))
        .route("/v1/status", get(get_status))
        .route("/v1/host-probe", get(get_host_probe))
        .route("/v1/health", get(get_health))
        .route("/v1/presets", get(get_presets))
        .route("/v1/metrics", get(get_metrics))
        .route("/v1/speedtest", get(get_speedtest))
        .route("/v1/virtual/probe", get(get_virtual_probe))
        .route("/v1/virtual/doctor", get(get_virtual_doctor))
        .route("/v1/start", post(post_start))
        .route("/v1/stop", post(post_stop))
        .route("/v1/apply", post(post_apply))
        .route("/v1/client-metrics", post(post_client_metrics))
        .route("/v1/files", post(post_file))
        .route("/v1/usb-devices", get(get_devices))
        .route("/v1/usb-connect", post(post_connect))
        .layer(middleware::from_fn_with_state(app_state.clone(), require_key))
        // Added last, so asked first: a web page learns nothing about keys.
        .layer(middleware::from_fn(refuse_web_pages))
        .with_state(app_state)
}

/// What a caller has to know. The daemon's own token, new at every start, opens
/// everything; the key of a session only what its device does with it.
pub(crate) struct ApiAccess {
    pub(crate) token: String,
    /// Where the panel leaves the key of each session.
    pub(crate) runtime_dir: PathBuf,
}

impl ApiAccess {
    /// Make a new token and put it where only this user's programs can read
    /// it, as a header line for `curl -H @file`.
    pub(crate) fn create(runtime_dir: PathBuf) -> std::io::Result<Self> {
        let mut bytes = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        // Renamed into place: a reader never sees half a line.
        let new = runtime_dir.join(format!("wbeam-api-header.{}", std::process::id()));
        let _ = std::fs::remove_file(&new);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(&new)?
            .write_all(format!("Authorization: Bearer {token}\n").as_bytes())?;
        std::fs::rename(&new, runtime_dir.join("wbeam-api-header"))?;
        Ok(Self { token, runtime_dir })
    }

    /// What the panel wrote for the session on `stream_port` under `name`.
    pub(crate) fn session_value(&self, stream_port: u16, name: &str) -> Option<String> {
        let file = self.runtime_dir.join(format!("wbeam-session-{stream_port}"));
        let lines = std::fs::read_to_string(file).ok()?;
        lines.lines().find_map(|line| {
            line.split_once('=')
                .filter(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    pub(crate) fn session_key(&self, stream_port: u16) -> Option<String> {
        self.session_value(stream_port, "key")
            .filter(|key| key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// Whether the user lets this session's device send files.
    pub(crate) fn allows_files(&self, stream_port: u16) -> bool {
        self.session_value(stream_port, "clipboard").as_deref() == Some("1")
    }
}

async fn require_key(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let sent = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_string);
    if sent.as_deref() == Some(state.access.token.as_str()) {
        return next.run(request).await;
    }
    let path = request.uri().path();
    let path = path.strip_prefix("/v1").unwrap_or(path);
    // Enough to see that the daemon runs, and nothing about its sessions.
    if request.method() == Method::GET && path == "/health" {
        let body = serde_json::json!({
            "ok": true,
            "service": "wbeamd-rust",
            "build_revision": build_revision(),
        });
        return Json(body).into_response();
    }
    let of_a_device = matches!(
        (request.method().as_str(), path),
        ("GET", "/status") | ("POST", "/client-metrics") | ("POST", "/stop") | ("POST", "/files")
    );
    if let Some(sent) = sent.filter(|_| of_a_device) {
        if is_own_session(&state, request.uri(), &sent).await {
            return next.run(request).await;
        }
    }
    let body = serde_json::json!({
        "ok": false,
        "error": "This request has no valid key. Start the stream again from the WayBeam panel.",
    });
    (StatusCode::UNAUTHORIZED, Json(body)).into_response()
}

/// What a device sends to the API in place of its session's key, which opens
/// the picture and signs the input and so is never sent anywhere.
fn api_token(key: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("a key of any length");
    mac.update(b"api");
    mac.finalize().into_bytes()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `sent` belongs to the session that the request is about.
async fn is_own_session(state: &AppState, uri: &Uri, sent: &str) -> bool {
    let Ok(Query(query)) = Query::<SessionQuery>::try_from_uri(uri) else {
        return false;
    };
    let serial = query.serial.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (Some(serial), Some(port)) = (serial, query.stream_port) else {
        return false;
    };
    if state.access.session_key(port).map(|key| api_token(&key)).as_deref() != Some(sent) {
        return false;
    }
    // The serial picks the session, so it has to be the one on this port. A key
    // is over with its session, also while its file is still there.
    let session = state.sessions.find_session(Some(serial), Some(port)).await;
    session.is_some_and(|core| core.stream_port() == port)
}

async fn refuse_web_pages(request: Request, next: Next) -> Response {
    if comes_from_web_page(request.headers()) {
        let body = serde_json::json!({
            "ok": false,
            "error": "Web pages may not control WayBeam. Use the WayBeam panel.",
        });
        return (StatusCode::FORBIDDEN, Json(body)).into_response();
    }
    next.run(request).await
}

/// A browser on this computer reaches 127.0.0.1 for any page it shows. It names
/// the page in `Origin` or `Sec-Fetch-Site`, and in `Host` a name that was made
/// to resolve here (DNS rebinding). This does not stop programs on the same
/// computer: they can still call the API.
fn comes_from_web_page(headers: &HeaderMap) -> bool {
    headers.contains_key(header::ORIGIN)
        || headers
            .get_all("sec-fetch-site")
            .iter()
            .any(|site| !matches!(site.as_bytes(), b"none" | b"same-origin"))
        // A missing Host passes: HTTP/1.0 tools send none.
        || headers
            .get_all(header::HOST)
            .iter()
            .any(|host| !host.to_str().is_ok_and(is_address_or_localhost))
}

fn is_address_or_localhost(host: &str) -> bool {
    if host.parse::<SocketAddr>().is_ok() {
        return true;
    }
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        _ => host,
    };
    match name.strip_prefix('[') {
        Some(ip) => ip
            .strip_suffix(']')
            .is_some_and(|ip| ip.parse::<Ipv6Addr>().is_ok()),
        None => name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderName, HeaderValue};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_static(name),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn panel_app_and_tools_are_not_web_pages() {
        for allowed in [
            &[][..],
            &[("host", "127.0.0.1:5001")],
            &[("host", "127.0.0.1")],
            &[("host", "localhost:5001")],
            &[("host", "LocalHost")],
            &[("host", "[::1]:5001")],
            &[("host", "[::1]")],
            &[("host", "192.168.1.10:5001")],
            &[("host", "127.0.0.1:5001"), ("sec-fetch-site", "none")],
            &[("sec-fetch-site", "same-origin")],
        ] {
            assert!(!comes_from_web_page(&headers(allowed)), "{allowed:?}");
        }
    }

    #[test]
    fn requests_a_browser_makes_for_a_page_are_refused() {
        for refused in [
            &[("origin", "http://example.com")][..],
            &[("origin", "null")],
            &[("origin", "http://127.0.0.1:5001")],
            &[("sec-fetch-site", "cross-site")],
            &[("sec-fetch-site", "same-site")],
            &[("host", "rebound.example.com:5001")],
            &[("host", "rebound.example.com")],
            &[("host", "127.0.0.1.example.com:5001")],
            &[("host", "localhost.example.com")],
            &[("host", "[example.com]:5001")],
            &[("host", "")],
            &[("host", "127.0.0.1:5001"), ("host", "example.com")],
        ] {
            assert!(comes_from_web_page(&headers(refused)), "{refused:?}");
        }
    }

    async fn status_line(address: SocketAddr, request: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response.lines().next().unwrap_or_default().to_string()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn router_answers_403_to_a_web_page_on_every_route() {
        let router = build_router(crate::session_tests::new_state());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });

        let close = "Connection: close\r\n\r\n";
        let plain = format!(
            "GET /v1/presets HTTP/1.1\r\nHost: {address}\r\n\
             Authorization: Bearer {}\r\n{close}",
            "a".repeat(32)
        );
        assert_eq!(status_line(address, &plain).await, "HTTP/1.1 200 OK");

        for path in ["/v1/presets", "/presets", "/v1/stop", "/no-such-route"] {
            // OPTIONS: a browser asks it first, and it stops nothing.
            let page = format!(
                "OPTIONS {path} HTTP/1.1\r\nHost: {address}\r\n\
                 Origin: http://example.com\r\n{close}"
            );
            assert_eq!(
                status_line(address, &page).await,
                "HTTP/1.1 403 Forbidden",
                "{path}"
            );
        }
    }
}
