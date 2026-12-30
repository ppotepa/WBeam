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
    let code = if output.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE")
        || output.contains("INCONSISTENT_CERTIFICATES")
    {
        "@install-signature"
    } else if output.contains("INSTALL_FAILED_USER_RESTRICTED") {
        "@install-blocked"
    } else if output.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE") {
        "@install-space"
    } else if output.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
        "@install-newer"
    } else if output.contains("INSTALL_FAILED_OLDER_SDK") {
        "@install-old-android"
    } else {
        return format!("@install-failed|{}", last_line(output));
    };
    code.to_string()
}

#[tauri::command]
pub(crate) async fn device_install_app(serial: String, replace: Option<bool>) -> Result<String, String> {
    let guard = DeviceActionGuard::acquire(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        install_app_blocking(&serial, replace == Some(true))
    })
    .await
    .map_err(|e| format!("Installation worker failed: {e}"))?
}

/// Puts the package on the device. `replace` removes an app first that somebody
/// else signed, and that adb would not update.
fn install_package(adb: &Path, serial: &str, package: &Path, replace: bool) -> Result<(), String> {
    if replace {
        // A failure shows in the installation, which then says why.
        let _ = command_output_timeout(
            Command::new(adb).args(["-s", serial, "uninstall", "com.wbeam"]),
            INSTALL_TIMEOUT,
            "adb uninstall",
        )?;
    }
    let output = command_output_timeout(
        Command::new(adb).args(["-s", serial, "install", "-r"]).arg(package),
        INSTALL_TIMEOUT,
        "adb install",
    )?;
    let text = combined_output(&output);
    // Old adb versions exit with 0 and print "Failure [...]".
    if !output.status.success() || text.contains("Failure [") {
        crate::ui_service_log("device_install_app", "error", text.trim());
        return Err(explain_install_failure(&text));
    }
    Ok(())
}

fn install_app_blocking(serial: &str, replace: bool) -> Result<String, String> {
    let root = crate::repo_root();
    let package = find_app_package(&root).ok_or_else(|| "@no-package".to_string())?;
    crate::ui_service_log("device_install_app", "begin", &format!("serial={serial}"));
    let installed = install_package(Path::new("adb"), serial, &package, replace);
    // The device may have changed even if adb reported an error.
    forget_device_snapshot(serial);
    installed?;
    crate::ui_service_log("device_install_app", "ok", &format!("serial={serial}"));

    let installed = adb_apk_version(serial);
    match host_build_revision_from_health() {
        // Without this the panel would offer the same update again and again.
        Some(expected) if !installed.is_empty() && installed != expected => {
            Err(format!("@install-mismatch|{installed}, {expected}"))
        }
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
    let invalid = || "@bad-address".to_string();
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
        Err("@bad-code".to_string())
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
        return Err("@adb-too-old".to_string());
    }
    if lower.contains("wrong password") || lower.contains("pairing code") {
        return Err("@pair-refused".to_string());
    }
    if no_answer(&lower) {
        return Err("@pair-silent".to_string());
    }
    Err(format!("@pair-failed|{}", last_line(text)))
}

fn connect_result(text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("failed to authenticate") || lower.contains("unauthorized") {
        return Err("@connect-untrusted".to_string());
    }
    if no_answer(&lower) {
        return Err("@connect-silent".to_string());
    }
    if lower.contains("connected to") {
        return Ok(());
    }
    Err(format!("@connect-failed|{}", last_line(text)))
}

fn log_result(action: &str, result: &Result<(), String>) {
    crate::ui_service_log(action, if result.is_ok() { "ok" } else { "error" }, "");
}

#[tauri::command]
pub(crate) async fn adb_pair_device(address: String, code: String) -> Result<String, String> {
    let address = validated_address(&address)?;
    let code = validated_pairing_code(&code)?;
    tauri::async_runtime::spawn_blocking(move || {
        let result = pair(Path::new("adb"), &address, &code);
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

/// What adb finds on the local network.
#[derive(Debug, PartialEq, serde::Serialize)]
pub(crate) struct WirelessService {
    name: String,
    /// "connect", "pairing" or "legacy" (the older, unencrypted `adb tcpip`).
    kind: &'static str,
    address: String,
}

// Lines of name, service type and address. A second device of the same name
// gets " (2)", so the name may hold a space.
fn parse_services(text: &str) -> Vec<WirelessService> {
    text.lines()
        .filter_map(|line| {
            let mut parts: Vec<&str> = line.split_whitespace().collect();
            let address = validated_address(parts.pop()?).ok()?;
            let kind = match parts.pop()?.trim_end_matches('.') {
                "_adb-tls-connect._tcp" => "connect",
                "_adb-tls-pairing._tcp" => "pairing",
                "_adb._tcp" => "legacy",
                _ => return None,
            };
            let name = parts.join(" ");
            (!name.is_empty()).then_some(WirelessService { name, kind, address })
        })
        .collect()
}

fn services_result(success: bool, text: &str) -> Result<Vec<WirelessService>, String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("unknown command") || lower.contains("mdns daemon unavailable") {
        return Err("@adb-too-old".to_string());
    }
    if !success {
        return Err(format!("@adb|{}", last_line(text)));
    }
    Ok(parse_services(text))
}

#[tauri::command]
pub(crate) async fn adb_mdns_services() -> Result<Vec<WirelessService>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let output = command_output_timeout(
            Command::new("adb").args(["mdns", "services"]),
            CONNECT_TIMEOUT,
            "adb mdns",
        )?;
        services_result(output.status.success(), &combined_output(&output))
    })
    .await
    .map_err(|e| format!("Search worker failed: {e}"))?
}

/// What the device scans with "Pair device with QR code": it then offers a
/// pairing service of this name, which takes this password.
#[derive(serde::Serialize)]
pub(crate) struct PairingQr {
    name: String,
    password: String,
    size: i32,
    /// The dark squares, as the path of an SVG picture.
    path: String,
}

fn random_word(length: usize) -> std::io::Result<String> {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = vec![0u8; length];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes.iter().map(|byte| char::from(LETTERS[usize::from(*byte) % LETTERS.len()])).collect())
}

fn qr_text(name: &str, password: &str) -> String {
    format!("WIFI:T:ADB;S:{name};P:{password};;")
}

#[tauri::command]
pub(crate) fn pairing_qr() -> Result<PairingQr, String> {
    let failed = |e: &dyn std::fmt::Display| format!("@pair-failed|{e}");
    let name = format!("waybeam-{}", random_word(6).map_err(|e| failed(&e))?);
    let password = random_word(12).map_err(|e| failed(&e))?;
    let code = qrcodegen::QrCode::encode_text(&qr_text(&name, &password), qrcodegen::QrCodeEcc::Medium)
        .map_err(|e| failed(&e))?;
    let size = code.size();
    let path = (0..size)
        .flat_map(|y| (0..size).map(move |x| (x, y)))
        .filter(|(x, y)| code.get_module(*x, *y))
        .map(|(x, y)| format!("M{x} {y}h1v1h-1z"))
        .collect();
    Ok(PairingQr { name, password, size, path })
}

/// Pairs with `secret`, the six digits or the password of the QR code. It goes
/// through adb's input, because every user of this computer can read the
/// arguments of a process.
fn pair(adb: &Path, address: &str, secret: &str) -> Result<(), String> {
    crate::adb_server_is_ours()?;
    let failed = |e: std::io::Error| format!("@pair-failed|{e}");
    let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(failed)?;
    std::io::Write::write_all(&mut ours, format!("{secret}\n").as_bytes()).map_err(failed)?;
    drop(ours);
    let mut command = Command::new(adb);
    command.args(["pair", address]).stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(theirs)));
    let output = command_output_timeout(&mut command, PAIR_TIMEOUT, "adb pair")?;
    invalidate_devices_cache();
    pair_result(&combined_output(&output).replace(secret, "***"))
}

#[tauri::command]
pub(crate) async fn adb_pair_qr(address: String, password: String) -> Result<(), String> {
    let address = validated_address(&address)?;
    if !(8..=32).contains(&password.len()) || !password.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("@bad-code".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let result = pair(Path::new("adb"), &address, &password);
        log_result("adb_pair_qr", &result);
        result
    })
    .await
    .map_err(|e| format!("Pairing worker failed: {e}"))?
}

// A network device's serial is its address or its mDNS name.
fn validated_wireless_serial(serial: &str) -> Result<&str, String> {
    let by_name = !serial.starts_with('-') && (serial.ends_with("._adb-tls-connect._tcp") || serial.ends_with("._adb._tcp"));
    if by_name || validated_address(serial).is_ok() {
        Ok(serial)
    } else {
        Err("@bad-address".to_string())
    }
}

#[tauri::command]
pub(crate) async fn adb_disconnect_device(serial: String) -> Result<(), String> {
    validated_wireless_serial(&serial)?;
    tauri::async_runtime::spawn_blocking(move || {
        command_output_timeout(Command::new("adb").args(["disconnect", &serial]), CONNECT_TIMEOUT, "adb disconnect")?;
        invalidate_devices_cache();
        Ok(())
    })
    .await
    .map_err(|e| format!("Connection worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_signature_is_replaced_only_when_asked_to() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wbeam-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An adb that installs only after the other app is gone.
        let adb = dir.join("adb");
        let log = dir.join("log");
        std::fs::write(&adb, format!(
            "#!/bin/sh\necho \"$3\" >> '{log}'\nif [ \"$3\" = install ] && ! grep -q uninstall '{log}'; then\n  echo 'Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE]'; exit 1\nfi\n",
            log = log.display(),
        )).unwrap();
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();

        let package = dir.join("app.apk");
        assert_eq!(install_package(&adb, "TESTPAD1", &package, false).unwrap_err(), "@install-signature");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "install\n");
        install_package(&adb, "TESTPAD1", &package, true).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "install\nuninstall\ninstall\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pairing_code_is_not_on_the_command_line() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wbeam-pair-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let adb = dir.join("adb");
        let log = dir.join("log");
        std::fs::write(&adb, format!(
            "#!/bin/sh\necho \"$*\" > '{log}'\nread -r code\necho \"$code\" >> '{log}'\necho 'Successfully paired'\n",
            log = log.display(),
        )).unwrap();
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();

        pair(&adb, "192.168.1.20:41234", "123456").unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "pair 192.168.1.20:41234\n123456\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
        assert_eq!(pair_result("adb: unknown command pair").unwrap_err(), "@adb-too-old");
        assert!(connect_result("connected to 192.168.1.20:41234").is_ok());
        assert!(connect_result("already connected to 192.168.1.20:41234").is_ok());
        assert!(connect_result("failed to connect to '192.168.1.20:41234': Connection refused").is_err());
        assert_eq!(connect_result("failed to authenticate to 192.168.1.20:41234").unwrap_err(), "@connect-untrusted");
        assert!(connect_result("").is_err());
    }

    #[test]
    fn devices_on_the_network_are_read_from_what_adb_lists() {
        let text = "List of discovered mdns services\nadb-TESTPAD1-a\t_adb-tls-connect._tcp\t192.0.2.20:37123\nadb-TESTPAD1-a (2)\t_adb-tls-pairing._tcp.\t192.0.2.20:41234\nold\t_adb._tcp\t192.0.2.21:5555\nprinter\t_ipp._tcp\t192.0.2.30:631\n";
        let found: Vec<_> = services_result(true, text).unwrap().into_iter().map(|s| (s.name, s.kind)).collect();
        assert_eq!(
            found,
            [("adb-TESTPAD1-a".to_string(), "connect"), ("adb-TESTPAD1-a (2)".to_string(), "pairing"), ("old".to_string(), "legacy")]
        );
        assert_eq!(services_result(false, "adb: unknown command mdns").unwrap_err(), "@adb-too-old");
        assert_eq!(services_result(true, "ERROR: mdns daemon unavailable").unwrap_err(), "@adb-too-old");
    }

    #[test]
    fn the_qr_code_carries_a_new_name_and_password_every_time() {
        let (first, second) = (pairing_qr().unwrap(), pairing_qr().unwrap());
        assert!(first.name.starts_with("waybeam-") && first.name != second.name);
        assert!(first.password.len() >= 10 && first.password != second.password);
        assert_eq!(qr_text("waybeam-a1", "secret99"), "WIFI:T:ADB;S:waybeam-a1;P:secret99;;");
        // A QR picture has 21 squares or more on each side, and some are dark.
        assert!(first.size >= 21 && first.path.starts_with("M0 0h1v1h-1z"));
    }

    #[test]
    fn only_network_devices_are_disconnected() {
        for good in ["192.0.2.20:5555", "adb-TESTPAD1 (2)._adb-tls-connect._tcp"] {
            assert!(validated_wireless_serial(good).is_ok(), "{good}");
        }
        for bad in ["TESTPAD1", "-a._adb._tcp", ""] {
            assert!(validated_wireless_serial(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn install_failures_say_what_to_do() {
        let text = "Performing Streamed Install\nadb: failed to install x.apk: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures]";
        assert_eq!(explain_install_failure(text), "@install-signature");
        assert_eq!(explain_install_failure("Failure [INSTALL_FAILED_USER_RESTRICTED]"), "@install-blocked");
        assert_eq!(explain_install_failure("adb: device offline\n"), "@install-failed|adb: device offline");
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
