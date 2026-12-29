//! ADB reverse-port management.
//!
//! Keeps the Android device able to reach the host's stream and control
//! ports over USB via `usb_reverse.sh` and `adb reverse`.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::process::Command;
use tracing::warn;

const ANDROID_DEVICE_STREAM_PORT: u16 = 5000;
const ANDROID_DEVICE_CONTROL_PORT: u16 = 5001;
/// A start waits for `wm size`, so a hung adb must not hold the session forever.
const ADB_QUERY_TIMEOUT: Duration = Duration::from_secs(8);

static USB_REVERSE_GUARD: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static USB_REVERSE_LAST_AT: OnceLock<StdMutex<Option<Instant>>> = OnceLock::new();

/// Run `usb_reverse.sh` and `adb reverse` to expose host ports on the device.
pub async fn ensure_usb_reverse(
    root: &Path,
    stream_port: u16,
    control_port: u16,
    reason: &str,
    target_serial: Option<&str>,
) {
    let guard = USB_REVERSE_GUARD.get_or_init(|| tokio::sync::Mutex::new(()));
    let _guard = match guard.try_lock() {
        Ok(g) => g,
        Err(_) => {
            warn!(
                reason,
                "skipping reverse refresh (another reverse task in progress)"
            );
            return;
        }
    };
    if refresh_throttled() {
        return;
    }

    tracing::info!(reason, "refreshing adb reverse mappings");

    let script = root.join("host/scripts/usb_reverse.sh");
    let serials = adb_target_serials(target_serial).await;

    if serials.is_empty() {
        warn!(
            reason,
            "no adb devices in 'device' state for reverse mapping"
        );
        return;
    }

    for serial in serials {
        ensure_serial_reverse(&script, &serial, stream_port, control_port, reason).await;
    }
}

fn refresh_throttled() -> bool {
    let last = USB_REVERSE_LAST_AT.get_or_init(|| StdMutex::new(None));
    if let Ok(mut slot) = last.lock() {
        if let Some(prev) = *slot {
            if prev.elapsed() < Duration::from_millis(800) {
                return true;
            }
        }
        *slot = Some(Instant::now());
    }
    false
}

async fn ensure_serial_reverse(
    script: &Path,
    serial: &str,
    stream_port: u16,
    control_port: u16,
    reason: &str,
) {
    apply_usb_reverse_script(script, serial, stream_port, reason).await;
    if needs_stream_compat_mapping(stream_port) {
        apply_adb_reverse(
            serial,
            stream_port,
            stream_port,
            reason,
            "compat adb reverse for stream port",
        )
        .await;
    }
    apply_adb_reverse(
        serial,
        ANDROID_DEVICE_CONTROL_PORT,
        control_port,
        reason,
        "adb reverse for control port",
    )
    .await;
}

async fn apply_usb_reverse_script(script: &Path, serial: &str, stream_port: u16, reason: &str) {
    match Command::new(script)
        .arg(ANDROID_DEVICE_STREAM_PORT.to_string())
        .arg(stream_port.to_string())
        .env("WBEAM_ANDROID_SERIAL", serial)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
    {
        Ok(s) if s.success() => {}
        Ok(s) => warn!(reason, %serial, code = ?s.code(), "usb_reverse.sh failed"),
        Err(e) => warn!(reason, %serial, error = %e, "failed to execute usb_reverse.sh"),
    }
}

async fn apply_adb_reverse(
    serial: &str,
    device_port: u16,
    host_port: u16,
    reason: &str,
    log_label: &'static str,
) {
    match Command::new("adb")
        .arg("-s")
        .arg(serial)
        .arg("reverse")
        .arg(format!("tcp:{device_port}"))
        .arg(format!("tcp:{host_port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
    {
        Ok(s) if s.success() => {}
        Ok(s) => warn!(reason, %serial, code = ?s.code(), label = log_label, "adb reverse failed"),
        Err(e) => {
            warn!(reason, %serial, error = %e, label = log_label, "failed to execute adb reverse")
        }
    }
}

fn needs_stream_compat_mapping(stream_port: u16) -> bool {
    stream_port != ANDROID_DEVICE_STREAM_PORT
}

pub async fn device_resolution(target_serial: Option<&str>) -> Option<String> {
    let serials = adb_target_serials(target_serial).await;
    let serial = serials.first()?.clone();
    let mut command = Command::new("adb");
    command
        .arg("-s")
        .arg(&serial)
        .args(["shell", "wm", "size"]);
    parse_wm_size(&adb_query(command).await?)
}

/// Run a short adb query and return its stdout, or `None` on failure or timeout.
async fn adb_query(mut command: Command) -> Option<String> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    let output = match tokio::time::timeout(ADB_QUERY_TIMEOUT, command.output()).await {
        Ok(result) => result.ok()?,
        Err(_) => {
            warn!(timeout = ?ADB_QUERY_TIMEOUT, "adb query timed out");
            return None;
        }
    };
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `wm size` prints the panel size and, when the user changed it, an override.
/// The override is the size apps are really drawn at.
fn parse_wm_size(raw: &str) -> Option<String> {
    let labelled = |label: &str| {
        raw.lines()
            .filter_map(|line| line.trim().strip_prefix(label))
            .map(str::trim)
            .find(|value| is_size(value))
            .map(str::to_string)
    };
    labelled("Override size:").or_else(|| labelled("Physical size:"))
}

fn is_size(v: &str) -> bool {
    let mut parts = v.split('x');
    let w_ok = parts.next().and_then(|x| x.parse::<u32>().ok()).is_some();
    let h_ok = parts.next().and_then(|x| x.parse::<u32>().ok()).is_some();
    w_ok && h_ok
}

async fn adb_target_serials(target_serial: Option<&str>) -> Vec<String> {
    if let Some(serial) = target_serial {
        let trimmed = serial.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
    }

    if let Ok(forced) = std::env::var("WBEAM_ANDROID_SERIAL") {
        let trimmed = forced.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
    }

    let mut command = Command::new("adb");
    command.arg("devices");
    adb_query(command)
        .await
        .map(|raw| parse_ready_serials(&raw))
        .unwrap_or_default()
}

/// Serials in the `device` state. adb separates serial and state with a tab;
/// a wireless serial can itself contain spaces.
fn parse_ready_serials(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(|line| line.trim_end().rsplit_once('\t'))
        .filter(|(serial, state)| !serial.trim().is_empty() && state.trim() == "device")
        .map(|(serial, _)| serial.trim().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_mapping_not_needed_for_default_stream_port() {
        assert!(!needs_stream_compat_mapping(5000));
    }

    #[test]
    fn compat_mapping_needed_for_non_default_stream_port() {
        assert!(needs_stream_compat_mapping(5002));
        assert!(needs_stream_compat_mapping(7000));
    }

    #[test]
    fn wireless_serial_with_spaces_is_kept_whole() {
        let raw = "List of devices attached\n\
                   adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp\tdevice\n\
                   R58M123ABC\tunauthorized\n\
                   emulator-5554\tdevice\n\n";
        assert_eq!(
            parse_ready_serials(raw),
            vec![
                "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp".to_string(),
                "emulator-5554".to_string()
            ]
        );
    }

    #[test]
    fn override_size_wins_over_physical_size() {
        assert_eq!(
            parse_wm_size("Physical size: 1600x2560\nOverride size: 1200x1920\n"),
            Some("1200x1920".to_string())
        );
        assert_eq!(
            parse_wm_size("Physical size: 1600x2560\n"),
            Some("1600x2560".to_string())
        );
        assert_eq!(parse_wm_size("Error: device offline\n"), None);
    }

    #[test]
    fn android_device_port_constants_are_stable() {
        assert_eq!(ANDROID_DEVICE_STREAM_PORT, 5000);
        assert_eq!(ANDROID_DEVICE_CONTROL_PORT, 5001);
    }
}
