//! Live numbers of one device's stream, reduced to what the panel shows.

use serde::Serialize;
use serde_json::Value;

use crate::device_name::device_of;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamStats {
    state: String,
    present_fps: f64,
    client_connected: bool,
    client_reporting: bool,
    frames_sent: u64,
    bitrate_kbps: u64,
    bitrate_estimated: bool,
    latency_ms: Option<f64>,
    size: String,
    encoder: String,
    backend: String,
    uptime_sec: u64,
    last_error: String,
}

fn text(value: &Value, pointer: &str) -> String {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn number(value: &Value, pointer: &str) -> f64 {
    value.pointer(pointer).and_then(Value::as_f64).unwrap_or(0.0)
}

fn count(value: &Value, pointer: &str) -> u64 {
    value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

fn flag(value: &Value, pointer: &str) -> bool {
    value.pointer(pointer).and_then(Value::as_bool).unwrap_or(false)
}

// For an unknown device the daemon answers with its default session. Only an
// answer that names this device counts.
fn parse_stats(json: &Value, serial: &str) -> Option<StreamStats> {
    if device_of(text(json, "/target_serial").trim()) != device_of(serial) {
        return None;
    }
    let first = |pointers: [&str; 2]| {
        pointers.iter().map(|p| text(json, p)).find(|v| !v.is_empty()).unwrap_or_default()
    };
    Some(StreamStats {
        state: text(json, "/state"),
        present_fps: number(json, "/metrics/kpi/present_fps"),
        client_connected: json.pointer("/metrics/client_connected").and_then(Value::as_bool).unwrap_or(true),
        client_reporting: json.pointer("/metrics/latest_client_metrics").is_some_and(|v| !v.is_null()),
        frames_sent: count(json, "/metrics/transport_runtime/seq"),
        bitrate_kbps: count(json, "/metrics/bitrate_actual_bps") / 1000,
        bitrate_estimated: flag(json, "/metrics/bitrate_estimated"),
        latency_ms: flag(json, "/metrics/kpi/e2e_latency_available")
            .then(|| number(json, "/metrics/kpi/e2e_latency_ms_p50")),
        size: first(["/effective_runtime_config/size", "/active_config/size"]),
        encoder: first(["/effective_runtime_config/requested_encoder", "/active_config/encoder"]),
        backend: text(json, "/effective_runtime_config/capture_backend"),
        uptime_sec: count(json, "/metrics/stream_uptime_sec"),
        last_error: text(json, "/last_error"),
    })
}

#[tauri::command]
pub(crate) async fn device_stream_stats(serial: String, stream_port: u16) -> Option<StreamStats> {
    tauri::async_runtime::spawn_blocking(move || {
        let url = format!(
            "http://127.0.0.1:{}/v1/metrics?serial={}&stream_port={stream_port}",
            crate::wbeam_control_port(),
            crate::encode_query_component(&serial),
        );
        let output = crate::curl().args(["-fsS", "--max-time", "1", &url]).output().ok()?;
        if !output.status.success() {
            return None;
        }
        parse_stats(&serde_json::from_slice(&output.stdout).ok()?, &serial)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer() -> Value {
        json!({
            "state": "STREAMING", "target_serial": "tablet", "last_error": "",
            "active_config": { "size": "1280x800", "encoder": "h264" },
            "effective_runtime_config": { "size": "2560x1600", "requested_encoder": "h264", "capture_backend": "evdi" },
            "metrics": {
                "bitrate_actual_bps": 14_200_000u64, "bitrate_estimated": false, "stream_uptime_sec": 12,
                "kpi": { "present_fps": 59.5, "e2e_latency_available": false, "e2e_latency_ms_p50": 0.0 },
                "client_connected": true, "latest_client_metrics": { "present_fps": 59.5 },
                "transport_runtime": { "seq": 700 }
            }
        })
    }

    #[test]
    fn reads_the_running_configuration_and_real_numbers() {
        let stats = parse_stats(&answer(), "tablet").unwrap();
        assert_eq!(stats.size, "2560x1600");
        assert_eq!(stats.bitrate_kbps, 14_200);
        assert_eq!(stats.frames_sent, 700);
        assert!(stats.client_connected && stats.client_reporting);
        // Not measured is not zero.
        assert_eq!(stats.latency_ms, None);
    }

    #[test]
    fn answers_about_another_session_are_ignored() {
        assert_eq!(parse_stats(&answer(), "phone"), None);
        let mut renamed = answer();
        renamed["target_serial"] = json!("adb-TESTPAD1-aB3dE9._adb-tls-connect._tcp");
        assert!(parse_stats(&renamed, "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp").is_some());
        let mut default_session = answer();
        default_session.as_object_mut().unwrap().remove("target_serial");
        assert_eq!(parse_stats(&default_session, "tablet"), None);
    }

    #[test]
    fn missing_numbers_do_not_claim_a_picture() {
        let mut json = answer();
        json["metrics"] = json!({ "latest_client_metrics": null });
        let stats = parse_stats(&json, "tablet").unwrap();
        assert!(!stats.client_reporting);
        // An older service does not say it. That is no reason to blame the device.
        assert!(stats.client_connected);
        json["metrics"]["client_connected"] = json!(false);
        assert!(!parse_stats(&json, "tablet").unwrap().client_connected);
        assert_eq!((stats.frames_sent, stats.uptime_sec), (0, 0));
    }
}
