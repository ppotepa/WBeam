//! Getting a device ready from the panel: installing the app over adb and
//! pairing or connecting over Wi-Fi debugging.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::adb::{
    adb_apk_version, forget_device_snapshot, host_build_revision_from_health, invalidate_devices_cache,
};
use crate::process_timeout::command_output_timeout;
use crate::DeviceActionGuard;

const INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const PAIR_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

// The packaged app wins; a checkout has the result of its last Android build.
fn find_app_package(root: &Path) -> Option<PathBuf> {
    [
        "android/wbeam-android.apk",
        "android/app/build/outputs/apk/debug/app-debug.apk",
        "android/app/build/outputs/apk/release/app-release.apk",
    ]
    .iter()
    .map(|relative| root.join(relative))
    .find(|path| path.is_file())
}

fn last_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .last()
        .unwrap_or("adb gave no reason")
}

fn explain_install_failure(output: &str) -> String {
    let hint = if output.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE")
        || output.contains("INCONSISTENT_CERTIFICATES")
    {
        "The device has a WayBeam app with a different signature. Uninstall it on the device, then install again."
    } else if output.contains("INSTALL_FAILED_USER_RESTRICTED") {
        "The device blocked the installation. In Developer options, allow Install via USB, then try again."
    } else if output.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE") {
        "There is not enough free space on the device."
    } else if output.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
        "The device has a newer version of the app. Update WayBeam on this computer, or uninstall the app on the device."
    } else if output.contains("INSTALL_FAILED_OLDER_SDK") {
        "This Android version is too old for the app."
    } else {
        return format!("The app could not be installed: {}", last_line(output));
    };
    hint.to_string()
}

#[tauri::command]
pub(crate) async fn device_install_app(serial: String) -> Result<String, String> {
    let guard = DeviceActionGuard::acquire(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        install_app_blocking(&serial)
    })
    .await
    .map_err(|e| format!("Installation worker failed: {e}"))?
}

fn install_app_blocking(serial: &str) -> Result<String, String> {
    let root = crate::repo_root();
    let package = find_app_package(&root).ok_or_else(|| {
        "There is no app package on this computer. In a source checkout, run ./waybeam android build first.".to_string()
    })?;
    crate::ui_service_log("device_install_app", "begin", &format!("serial={serial}"));
    let output = command_output_timeout(
        Command::new("adb").args(["-s", serial, "install", "-r"]).arg(&package),
        INSTALL_TIMEOUT,
        "adb install",
    );
    // The device may have changed even if adb reported an error.
    forget_device_snapshot(serial);
    let output = output?;
    let text = combined_output(&output);
    // Old adb versions exit with 0 and print "Failure [...]".
    if !output.status.success() || text.contains("Failure [") {
        crate::ui_service_log("device_install_app", "error", text.trim());
        return Err(explain_install_failure(&text));
    }
    crate::ui_service_log("device_install_app", "ok", &format!("serial={serial}"));

    let installed = adb_apk_version(serial);
    match host_build_revision_from_health() {
        // Without this the panel would offer the same update again and again.
        Some(expected) if !installed.is_empty() && installed != expected => Err(format!(
            "The app was installed, but it is version {installed} and the service needs {expected}. In a source checkout, run ./waybeam android build, then update again."
        )),
        _ => Ok(installed),
    }
}

fn combined_output(output: &std::process::Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Accepts `host:port`. The value becomes an adb argument, so it can never
/// start with a dash or carry anything but a host name or IPv4 address.
fn validated_address(raw: &str) -> Result<String, String> {
    let value = raw.trim();
    let invalid = || "Enter the address as shown on the device, for example 192.168.1.20:41234.".to_string();
    let (host, port) = value.rsplit_once(':').ok_or_else(invalid)?;
    let edge_ok = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let host_ok = host.len() <= 253
        && edge_ok(host.chars().next())
        && edge_ok(host.chars().last())
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let port_ok = port.len() <= 5
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0);
    if host_ok && port_ok {
        Ok(format!("{host}:{port}"))
    } else {
        Err(invalid())
    }
}

fn validated_pairing_code(raw: &str) -> Result<String, String> {
    let code = raw.trim();
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        Ok(code.to_string())
    } else {
        Err("The pairing code has six digits.".to_string())
    }
}

fn no_answer(lower: &str) -> bool {
    ["refused", "timed out", "no route", "failed to connect", "protocol fault"]
        .iter()
        .any(|marker| lower.contains(marker))
}

// adb reports several failures with exit code 0, so the text decides.
fn pair_result(text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("successfully paired") {
        return Ok(());
    }
    if lower.contains("unknown command") {
        return Err("The adb on this computer is too old to pair over Wi-Fi. Install Android platform-tools 30 or newer.".to_string());
    }
    if lower.contains("wrong password") || lower.contains("pairing code") {
        return Err("The device refused the code. Codes expire when you leave that screen, so open it again and use the new one.".to_string());
    }
    if no_answer(&lower) {
        return Err("The device did not answer. Check the address, and use the port shown next to the pairing code.".to_string());
    }
    Err(format!("Pairing did not work: {}", last_line(text)))
}

fn connect_result(text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("failed to authenticate") || lower.contains("unauthorized") {
        return Err("The device does not trust this computer yet. Pair it first.".to_string());
    }
    if no_answer(&lower) {
        return Err("The device did not answer. Check that Wireless debugging is on and use the port from its main screen.".to_string());
    }
    if lower.contains("connected to") {
        return Ok(());
    }
    Err(format!("The connection did not work: {}", last_line(text)))
}

fn log_result(action: &str, result: &Result<(), String>) {
    crate::ui_service_log(action, if result.is_ok() { "ok" } else { "error" }, "");
}

#[tauri::command]
pub(crate) async fn adb_pair_device(address: String, code: String) -> Result<String, String> {
    let address = validated_address(&address)?;
    let code = validated_pairing_code(&code)?;
    tauri::async_runtime::spawn_blocking(move || {
        let output = command_output_timeout(
            Command::new("adb").args(["pair", &address, &code]),
            PAIR_TIMEOUT,
            "adb pair",
        )?;
        invalidate_devices_cache();
        let result = pair_result(&combined_output(&output));
        log_result("adb_pair_device", &result);
        result.map(|()| address)
    })
    .await
    .map_err(|e| format!("Pairing worker failed: {e}"))?
}

#[tauri::command]
pub(crate) async fn adb_connect_device(address: String) -> Result<String, String> {
    let address = validated_address(&address)?;
    tauri::async_runtime::spawn_blocking(move || {
        let output = command_output_timeout(
            Command::new("adb").args(["connect", &address]),
            CONNECT_TIMEOUT,
            "adb connect",
        )?;
        invalidate_devices_cache();
        let result = connect_result(&combined_output(&output));
        log_result("adb_connect_device", &result);
        result.map(|()| address)
    })
    .await
    .map_err(|e| format!("Connection worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_plain_host_and_port() {
        assert_eq!(validated_address(" 192.168.1.20:41234 ").unwrap(), "192.168.1.20:41234");
        assert_eq!(validated_address("tablet.local:5555").unwrap(), "tablet.local:5555");
        for bad in [
            "", "192.168.1.20", "192.168.1.20:", "192.168.1.20:0", "192.168.1.20:70000", ":5555",
            "-s:5555", "--help:1", "host name:5555", "a;reboot:5555", "host:55a5", "host:+555",
        ] {
            assert!(validated_address(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn pairing_codes_have_six_digits() {
        assert_eq!(validated_pairing_code(" 012345 ").unwrap(), "012345");
        for bad in ["", "12345", "1234567", "12345a", "-12345"] {
            assert!(validated_pairing_code(bad).is_err());
        }
    }

    #[test]
    fn adb_text_decides_the_result() {
        assert!(pair_result("Successfully paired to 192.168.1.20:37123 [guid=adb-X]").is_ok());
        assert!(pair_result("Failed: Wrong password or connection was dropped.").is_err());
        assert!(pair_result("adb: unknown command pair").unwrap_err().contains("too old"));
        assert!(connect_result("connected to 192.168.1.20:41234").is_ok());
        assert!(connect_result("already connected to 192.168.1.20:41234").is_ok());
        assert!(connect_result("failed to connect to '192.168.1.20:41234': Connection refused").is_err());
        assert!(connect_result("failed to authenticate to 192.168.1.20:41234").unwrap_err().contains("Pair it first"));
        assert!(connect_result("").is_err());
    }

    #[test]
    fn install_failures_say_what_to_do() {
        let text = "Performing Streamed Install\nadb: failed to install x.apk: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures]";
        assert!(explain_install_failure(text).contains("Uninstall it on the device"));
        assert!(explain_install_failure("Failure [INSTALL_FAILED_USER_RESTRICTED]").contains("Install via USB"));
        assert!(explain_install_failure("adb: device offline\n").contains("adb: device offline"));
    }

    #[test]
    fn packaged_app_is_preferred_over_a_local_build() {
        let root = std::env::temp_dir().join(format!("wbeam-apk-{}", std::process::id()));
        let debug = root.join("android/app/build/outputs/apk/debug");
        std::fs::create_dir_all(&debug).unwrap();
        assert!(find_app_package(&root).is_none());
        std::fs::write(debug.join("app-debug.apk"), b"x").unwrap();
        assert!(find_app_package(&root).unwrap().ends_with("app-debug.apk"));
        std::fs::write(root.join("android/wbeam-android.apk"), b"x").unwrap();
        assert!(find_app_package(&root).unwrap().ends_with("wbeam-android.apk"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
