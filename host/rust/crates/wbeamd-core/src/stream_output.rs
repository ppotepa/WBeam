//! What the streamer prints, and what the session learns from it.

use super::*;

fn parse_bool_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "1"
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
        || trimmed.eq_ignore_ascii_case("on")
}

struct EffectiveRuntimeParser<'a> {
    body: &'a str,
}

impl<'a> EffectiveRuntimeParser<'a> {
    fn from_line(line: &'a str) -> Option<Self> {
        Some(Self {
            body: line.trim().strip_prefix(EFFECTIVE_RUNTIME_PREFIX)?.trim(),
        })
    }

    pub(crate) fn value(&self, key: &str) -> Option<&'a str> {
        self.body.split_whitespace().find_map(|token| {
            let (raw_key, raw_value) = token.split_once('=')?;
            (raw_key.trim() == key).then_some(raw_value.trim())
        })
    }

    fn parse_u32(&self, key: &str, default: u32) -> u32 {
        self.value(key)
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(default)
    }

    fn parse_i32(&self, key: &str, default: i32) -> i32 {
        self.value(key)
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(default)
    }

    fn parse_bool(&self, key: &str) -> bool {
        self.value(key).map(parse_bool_token).unwrap_or(false)
    }

    fn parse_string(&self, key: &str, default: &str) -> String {
        self.value(key)
            .map(str::to_owned)
            .unwrap_or_else(|| default.to_string())
    }

    fn parse_size(&self) -> String {
        let width = self.parse_u32("size", 0);
        let height = self.parse_u32("height", 0);
        if width > 0 && height > 0 {
            return format!("{width}x{height}");
        }
        if let Some(raw) = self.value("size") {
            if raw.contains('x') {
                return raw.to_string();
            }
        }
        "0x0".to_string()
    }
}

pub(crate) fn parse_effective_runtime_line(line: &str, reason: &str) -> Option<EffectiveRuntimeConfig> {
    let parser = EffectiveRuntimeParser::from_line(line)?;

    Some(EffectiveRuntimeConfig {
        requested_encoder: parser.parse_string("requested_encoder", "unknown"),
        resolved_backend: parser.parse_string("resolved_backend", "unknown"),
        raw_format: parser.parse_string("raw_format", "unknown"),
        size: parser.parse_size(),
        fps: parser.parse_u32("fps", 0),
        bitrate_kbps: parser.parse_u32("bitrate_kbps", 0),
        cursor_mode: parser.parse_string("cursor_mode", "unknown"),
        gop: parser.parse_u32("gop", 0),
        stream_mode: parser.parse_string("stream_mode", "unknown"),
        queue_max_buffers: parser.parse_u32("queue_max_buffers", 0),
        queue_max_time_ms: parser.parse_u32("queue_max_time_ms", 0),
        appsink_max_buffers: parser.parse_u32("appsink_max_buffers", 0),
        appsink_drop: parser.parse_bool("appsink_drop"),
        appsink_sync: parser.parse_bool("appsink_sync"),
        capture_backend: parser.parse_string("capture_backend", "unknown"),
        parse_mode: parser.parse_string("parse_mode", "unknown"),
        timeout_pull_ms: parser.parse_u32("timeout_pull_ms", 0),
        timeout_write_ms: parser.parse_u32("timeout_write_ms", 0),
        timeout_disconnect: parser.parse_bool("timeout_disconnect"),
        videorate_drop_only: parser.parse_bool("videorate_drop_only"),
        pipewire_keepalive_ms: parser.parse_i32("pipewire_keepalive_ms", 0),
        snapshot_unix_ms: 0,
        snapshot_reason: reason.to_string(),
    })
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The lines in which the streamer reports on a running stream, every second
/// or two for as long as it runs.
pub(crate) fn is_periodic_status_line(line: &str) -> bool {
    [
        "[wbeam-framed] pipeline_fps=",
        "[wbeam-evdi] frame update:",
        "[wbeam-evdi] appsrc push:",
        "[wbeam-evdi] waiting for ",
        "[wbeam-evdi] idle keepalive:",
        "[wbeam-evdi] wake-discont",
    ]
    .iter()
    .any(|start| line.starts_with(start))
}

impl DaemonCore {
    // NOSONAR S3776 - Event dispatch logic requires conditional branching
    pub(crate) async fn on_stream_output(&self, run_id: u64, line: &str) {
        let now = Instant::now();

        // ── Structured event dispatch (preferred) ────────────────────────────
        // Lines from the streamer prefixed `WBEAM_EVENT:` carry JSON payloads.
        // Handling these here keeps human-readable log parsing as a fallback only.
        if let Some(json) = line.strip_prefix("WBEAM_EVENT:") {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.last_output_at = Some(now);
            Self::handle_structured_stream_event(&mut inner, run_id, json.trim());
            // Do not fall through to the legacy string-match block for event lines.
            return;
        }

        let trimmed = line.trim_start();
        let streaming_started = Self::is_streaming_started_line(line);
        let needs_effective_runtime_snapshot = trimmed.starts_with(EFFECTIVE_RUNTIME_PREFIX);

        // Single-pass: lowercase once, then scan for all patterns.
        let lower = line.to_ascii_lowercase();
        let bitrate_actual_bps = lower
            .contains("kb/s:")
            .then(|| proc::parse_kbps_line_to_bps(line))
            .flatten();
        let transport_runtime = (lower.contains("pipeline_fps=")
            && lower.contains("[wbeam-framed]"))
        .then(|| proc::parse_transport_runtime_line(line))
        .flatten();
        let maybe_error_line = lower.contains("error")
            || lower.contains("failed")
            || lower.contains("panic")
            || lower.contains("cannot")
            || lower.contains("property '");
        let detected_last_error = maybe_error_line
            .then(|| Self::detect_last_error_from_log_line(line))
            .flatten();
        let mut effective_reason: Option<String> = None;

        {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.last_output_at = Some(now);

            if streaming_started {
                Self::mark_streaming_started(&mut inner);
            }
            if let Some(bps) = bitrate_actual_bps {
                inner.metrics.bitrate_actual_bps = bps;
                inner.metrics.bitrate_estimated = false;
            }
            // Transport stats are now primarily delivered via structured WBEAM_EVENT;
            // this call is retained as a belt-and-suspenders fallback for streamer
            // builds that predate the structured event emission.
            if let Some(transport) = transport_runtime {
                inner.metrics.transport_runtime = transport;
            }
            if let Some(error) = detected_last_error {
                Self::note_stream_error(&mut inner, error);
            }
            if needs_effective_runtime_snapshot {
                effective_reason = Some(inner.pending_runtime_snapshot_reason.clone());
            }
        } // end legacy fallback block

        let mut effective_snapshot = effective_reason
            .as_deref()
            .and_then(|reason| parse_effective_runtime_line(line, reason));
        if let Some(snapshot) = effective_snapshot.as_mut() {
            snapshot.snapshot_unix_ms = now_unix_ms();
        }
        if let Some(snapshot) = effective_snapshot {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            inner.effective_runtime_config = Some(snapshot.clone());
            drop(inner);
            self.persist_effective_runtime_snapshot(run_id, &snapshot);
        }
    }

    /// Remember why the streamer may exit. While it runs on, a line about a
    /// failure is no current error, so `last_error` only takes it at the exit.
    fn note_stream_error(inner: &mut Inner, line: String) {
        let is_final = |line: &str| line.starts_with(STREAMER_ERROR_PREFIX);
        // The closing line explains the exit; log lines around it do not.
        if is_final(&line) || !inner.stream_error.as_deref().is_some_and(is_final) {
            inner.stream_error = Some(line);
        }
    }

    fn handle_structured_stream_event(inner: &mut Inner, run_id: u64, event_json: &str) {
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(event_json) {
            match event["event"].as_str() {
                Some("latency") => return Self::note_latency(inner, &event),
                Some("size") => return Self::note_size(inner, run_id, &event),
                // The rest of this one is read below.
                Some("transport_stats") => {
                    if let (Some(rate), Some(frames)) = (inner.rate.as_mut(), event["left_out"].as_u64()) {
                        rate.left_out(frames, Instant::now());
                    }
                }
                _ => {}
            }
        }
        if event_json.contains("\"streaming_started\"") {
            Self::mark_streaming_started(inner);
            info!(run_id, stream_event = "streaming-started");
            return;
        }
        if event_json.contains("\"client_connected\"") {
            info!(run_id, stream_event = "client-connected");
            inner.client_connected = true;
            inner.device_missing_since = None;
            inner.last_error.clear();
            return;
        }
        if event_json.contains("\"client_disconnected\"") {
            // The stream goes on and the device may reconnect at any time.
            inner.client_connected = false;
            // What the client last reported is no longer what the device shows.
            inner.metrics.latest_client_metrics = None;
            inner.metrics.kpi.present_fps = 0.0;
            inner.metrics.kpi.e2e_latency_available = false;
            inner.latency_at = None;
            warn!(
                run_id,
                stream_event = "client-disconnected",
                detail = event_json
            );
            return;
        }
        if event_json.contains("\"transport_stats\"") {
            if let Some(transport) = proc::parse_transport_event(event_json) {
                inner.metrics.transport_runtime = transport;
            }
        }
    }

    /// The streamer's measure of capture to screen of the device.
    fn note_latency(inner: &mut Inner, event: &serde_json::Value) {
        let (Some(p50), Some(p95)) = (event["p50_ms"].as_f64(), event["p95_ms"].as_f64()) else {
            return;
        };
        inner.metrics.kpi.e2e_latency_available = true;
        inner.metrics.kpi.e2e_latency_ms_p50 = p50;
        inner.metrics.kpi.e2e_latency_ms_p95 = p95;
        let now = Instant::now();
        inner.latency_at = Some(now);
        if let (Some(rate), Some(way), Some(frames)) =
            (inner.rate.as_mut(), event["way_ms"].as_f64(), event["frames"].as_u64())
        {
            rate.delayed(way, frames, now);
        }
    }

    /// The picture changed its size during the run.
    fn note_size(inner: &mut Inner, run_id: u64, event: &serde_json::Value) {
        let (Some(width), Some(height)) = (event["width"].as_u64(), event["height"].as_u64()) else {
            return;
        };
        let size = format!("{width}x{height}");
        info!(run_id, %size, "picture size changed");
        if parse_size(&size).is_none() {
            return;
        }
        let Some(effective) = inner.effective_runtime_config.as_mut() else {
            return;
        };
        effective.size = size.clone();
        let (fps, encoder) = (inner.active_config.fps, inner.active_config.encoder.clone());
        if let Some(rate) = inner.rate.as_mut() {
            let ceiling = default_bitrate_kbps(&size, fps, &encoder, rate.wifi);
            let kbps = rate.resize(ceiling);
            inner.send_rate(kbps);
        }
    }

    fn is_streaming_started_line(line: &str) -> bool {
        line.contains("Streaming Wayland screencast")
            || line.contains("Streaming EVDI capture")
            || line.contains("Streaming Windows mirror")
            || line.contains("Streaming benchmark game source")
    }

    fn mark_streaming_started(inner: &mut Inner) {
        inner.state = STATE_STREAMING.to_string();
        inner.last_error.clear();
        inner.stream_error = None;
        inner.stream_started_at = Some(Instant::now());
        inner.last_streaming_line_at = Some(Instant::now());
        inner.metrics.bitrate_actual_bps = u64::from(inner.active_config.bitrate_kbps) * 1000;
        inner.metrics.bitrate_estimated = true;
        inner.no_present_streak = 0;
    }

    pub(crate) fn detect_last_error_from_log_line(line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        if contains_ascii_case_insensitive(trimmed, "panic")
            || contains_ascii_case_insensitive(trimmed, "error")
            || contains_ascii_case_insensitive(trimmed, "failed")
            || contains_ascii_case_insensitive(trimmed, "cannot")
            || contains_ascii_case_insensitive(trimmed, "property '")
        {
            return Some(trimmed.to_string());
        }
        None
    }
}
