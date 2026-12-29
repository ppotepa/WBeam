use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::{
    extract::Request,
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};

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
        .route("/tuning", post(post_tuning))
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
        .route("/v1/tuning", post(post_tuning))
        .route("/v1/client-metrics", post(post_client_metrics))
        .layer(middleware::from_fn(refuse_web_pages))
        .with_state(app_state)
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
    use std::sync::Arc;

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

    #[tokio::test]
    async fn router_answers_403_to_a_web_page_on_every_route() {
        let root = std::env::temp_dir().join(format!("wbeam-routes-test-{}", std::process::id()));
        let core = Arc::new(DaemonCore::new(root.clone(), 7100, 7101));
        let sessions = Arc::new(SessionRegistry::new(root, 7100, 7101, core));
        let router = build_router(AppState {
            sessions,
            kscreen: Default::default(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });

        let close = "Connection: close\r\n\r\n";
        let plain = format!("GET /v1/presets HTTP/1.1\r\nHost: {address}\r\n{close}");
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
