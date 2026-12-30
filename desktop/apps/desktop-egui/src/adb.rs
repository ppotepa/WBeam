use crate::{background_command, exe_dir, WindowsProfile};
use std::{
    io::Write,
    net::SocketAddr,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::Duration,
};

// Reuse the native command deadline used by the Tauri panel.
#[rustfmt::skip]
#[path = "../../desktop-tauri/src-tauri/src/process_timeout.rs"]
mod process_timeout;

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
pub const PREVIEW_INSTALL: &str =
    "Install WayBeam Preview with scripts/windows/install-preview.ps1 to verify the APK first.";

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub serial: String,
    pub state: String,
    pub model: String,
    pub app_installed: Option<bool>,
}

impl Device {
    pub fn ready(&self) -> bool {
        self.state == "device"
    }

    pub fn title(&self) -> &str {
        if self.model.is_empty() {
            &self.serial
        } else {
            &self.model
        }
    }

    pub fn transport(&self) -> &'static str {
        if self.serial.contains(':') || self.serial.contains("._adb") {
            "Wi-Fi"
        } else if self.serial.starts_with("emulator-") {
            "Emulator"
        } else {
            "USB"
        }
    }
}

fn adb() -> Command {
    let executable = if cfg!(windows) { "adb.exe" } else { "adb" };
    let program = std::env::var_os("WBEAM_ADB_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let directory = exe_dir().ok()?;
            [
                directory.join(executable),
                directory.join("platform-tools").join(executable),
            ]
            .into_iter()
            .find(|path| path.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(executable));
    let mut command = background_command(program);
    command.stdin(Stdio::null());
    command
}

fn output(args: &[&str], timeout: Duration, label: &str) -> Result<Output, String> {
    process_timeout::command_output_timeout(adb().args(args), timeout, label)
}

fn stdout(result: &Output) -> String {
    String::from_utf8_lossy(&result.stdout).trim().to_owned()
}

fn combined(result: &Output) -> String {
    format!(
        "{}\n{}",
        stdout(result),
        String::from_utf8_lossy(&result.stderr).trim()
    )
}

fn last_line(text: &str) -> &str {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("ADB gave no details.")
}

fn checked(args: &[&str], label: &str) -> Result<String, String> {
    let result = output(args, QUERY_TIMEOUT, label)?;
    if result.status.success() {
        Ok(stdout(&result))
    } else {
        Err(format!("{label}. {}", last_line(&combined(&result))))
    }
}

pub fn scan() -> Result<Vec<Device>, String> {
    let text = checked(&["devices", "-l"], "Could not scan Android devices")?;
    let mut devices = parse_devices(&text);
    for device in devices.iter_mut().filter(|device| device.ready()) {
        device.app_installed = app_installed(&device.serial);
    }
    Ok(devices)
}

fn parse_devices(output: &str) -> Vec<Device> {
    const STATES: &[&str] = &[
        "no permissions",
        "device",
        "unauthorized",
        "offline",
        "authorizing",
        "connecting",
        "recovery",
        "sideload",
        "bootloader",
        "rescue",
        "host",
        "unknown",
    ];
    let mut devices: Vec<_> = output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('*') || line.starts_with("List of devices") {
                return None;
            }
            // ADB pads short names for -l, long names can have only one delimiter.
            // The delimiter is before the state, including for names like "adb-… (2)._adb…".
            let (serial, rest) = line.split_once('\t').or_else(|| {
                line.match_indices(char::is_whitespace)
                    .find_map(|(index, _)| {
                        let suffix = line[index..].trim_start();
                        STATES
                            .iter()
                            .any(|state| {
                                suffix.strip_prefix(state).is_some_and(|tail| {
                                    tail.is_empty() || tail.starts_with(char::is_whitespace)
                                })
                            })
                            .then_some((&line[..index], suffix))
                    })
            })?;
            let serial = serial.trim();
            let rest = rest.trim();
            if serial.is_empty() || rest.is_empty() {
                return None;
            }
            let state = if rest.starts_with("no permissions") {
                "no permissions"
            } else {
                rest.split_whitespace().next()?
            };
            let model = rest
                .split_whitespace()
                .find_map(|part| part.strip_prefix("model:"))
                .unwrap_or_default()
                .replace('_', " ");
            Some(Device {
                serial: serial.into(),
                state: state.into(),
                model,
                app_installed: None,
            })
        })
        .collect();
    devices.sort_by(|first, second| first.serial.cmp(&second.serial));
    devices.dedup_by(|first, second| first.serial == second.serial);
    devices
}

fn app_installed(serial: &str) -> Option<bool> {
    let result = output(
        &[
            "-s",
            serial,
            "shell",
            "pm",
            "path",
            WindowsProfile::current().package(),
        ],
        QUERY_TIMEOUT,
        "Check Android app",
    )
    .ok()?;
    let text = stdout(&result);
    if text.lines().any(|line| line.starts_with("package:")) {
        Some(true)
    } else if text.is_empty() && result.stderr.iter().all(u8::is_ascii_whitespace) {
        Some(false)
    } else {
        None
    }
}

pub fn verify_ready(serial: &str) -> Result<(), String> {
    if serial.is_empty()
        || serial.len() > 128
        || !serial
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._-:()[]%".contains(&byte))
    {
        return Err("The Android app cannot use this device's ADB serial.".into());
    }
    let state = checked(
        &["-s", serial, "get-state"],
        "Could not check the device connection",
    )?;
    if state != "device" {
        return Err("Unlock the device and allow debugging, then try again.".into());
    }
    match app_installed(serial) {
        Some(true) => Ok(()),
        Some(false) if crate::preview() => Err(PREVIEW_INSTALL.into()),
        Some(false) => Err("Install the WayBeam app on this device before mirroring.".into()),
        None => Err("Could not check for the WayBeam app. Unlock the device and try again.".into()),
    }
}

pub fn verify_touch(serial: &str) -> Result<(), String> {
    if serial.contains(':') || serial.contains("._adb") || serial.starts_with("emulator-") {
        return Err("Touch control requires a USB connection.".into());
    }
    let api = checked(
        &["-s", serial, "shell", "getprop", "ro.build.version.sdk"],
        "Could not check the Android version",
    )?;
    if !api.parse::<u32>().is_ok_and(|version| version >= 24) {
        return Err("Touch control requires Android 7 or later.".into());
    }
    Ok(())
}

pub fn launch_stream(
    serial: &str,
    stream_port: u16,
    control_port: u16,
    key: &str,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    // The host alone owns the tunnels. A late write here could recreate a
    // mapping after the service has released the stream port.
    let profile = WindowsProfile::current();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        let list = checked(
            &["-s", serial, "reverse", "--list"],
            "Could not check ADB reverse",
        )?;
        if tunnels_ready(profile, &list, stream_port, control_port) {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(
                "The host could not establish the ADB tunnels. Reconnect and try again.".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // A replacement session may have acquired these ports during the wait.
    verify()?;
    let command = launch_command(profile, serial, stream_port);
    let label = "Open WayBeam on Android";
    if !crate::touch::valid_key(key) {
        return Err("Invalid Android session key.".into());
    }
    let result = {
        let (reader, mut writer) = std::io::pipe().map_err(|error| format!("{label}. {error}"))?;
        // The script fits in the pipe. ADB gets the key on stdin and the
        // explicitly addressed activity receives it as a launch extra.
        writeln!(writer, "{command} --es wbeam_key {key}")
            .map_err(|error| format!("{label}. {error}"))?;
        drop(writer);
        process_timeout::command_output_timeout(
            adb()
                .args(["-s", serial, "shell", "-T", "sh"])
                .stdin(Stdio::from(reader)),
            QUERY_TIMEOUT,
            label,
        )?
    };
    let text = combined(&result).replace(key, "***");
    if !result.status.success()
        || !text.contains("Starting: Intent")
        || text.contains("Error")
        || text.contains("Exception")
    {
        return Err(format!(
            "Could not open WayBeam on Android. {}",
            last_line(&text)
        ));
    }
    Ok(())
}

fn launch_command(profile: WindowsProfile, serial: &str, stream_port: u16) -> String {
    // The preview has a different application ID but shares the Java namespace.
    let package = profile.package();
    format!("am start -n {package}/com.wbeam.PanelLaunch --es wbeam_serial '{serial}' --ei wbeam_stream_port {stream_port}")
}

fn tunnels_ready(profile: WindowsProfile, list: &str, stream_port: u16, control_port: u16) -> bool {
    let mapped = |local: u16, remote: u16| {
        let from = format!("tcp:{local}");
        let to = format!("tcp:{remote}");
        list.lines().any(|line| {
            let mut fields = line.split_whitespace().rev();
            fields.next() == Some(to.as_str()) && fields.next() == Some(from.as_str())
        })
    };
    profile.accepts_session_port(stream_port)
        && mapped(profile.android_stream_port(), stream_port)
        && mapped(profile.android_control_port(), control_port)
        && match profile {
            WindowsProfile::Standard => mapped(stream_port, stream_port),
            WindowsProfile::Preview => control_port == profile.control_port(),
        }
}

fn apk_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WBEAM_ANDROID_APK").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let directory = exe_dir().ok()?;
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    [
        directory.join("wbeam-android.apk"),
        directory.join("android/wbeam-android.apk"),
        repo.join("android/wbeam-android.apk"),
        repo.join("android/app/build/outputs/apk/debug/app-debug.apk"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

#[cfg(windows)]
fn verified_standard_apk(apk: &std::path::Path) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    let revision = std::env::var("WBEAM_BUILD_REV")
        .ok()
        .or_else(|| option_env!("WBEAM_BUILD_REV").map(str::to_owned))
        .ok_or("Set WBEAM_BUILD_REV to the expected Android version.")?;
    let signer = std::env::var("WBEAM_ANDROID_SIGNER_SHA256").map_err(|_| {
        "Set WBEAM_ANDROID_SIGNER_SHA256 to the trusted signing certificate fingerprint."
    })?;
    let code = std::env::var("WBEAM_VERSION_CODE").unwrap_or_else(|_| "1".into());
    // FILE_SHARE_READ denies writes and replacement between verification and install.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(apk)
        .map_err(|error| format!("Could not lock Android package. {error}"))?;
    // Embed the same validator used by the preview installer. No device input,
    // file name or build setting is interpolated into the command text.
    const VERIFY: &str = concat!(
        "$ErrorActionPreference='Stop'\n& {\n",
        include_str!("../../../../scripts/windows/verify-apk.ps1"),
        "\n} -Path $env:WBEAM_ANDROID_APK -Package com.wbeam -Revision $env:WBEAM_BUILD_REV ",
        "-SignerSha256 $env:WBEAM_ANDROID_SIGNER_SHA256 -VersionCode $env:WBEAM_VERSION_CODE"
    );
    let result = process_timeout::command_output_timeout(
        background_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", VERIFY])
            .env("WBEAM_ANDROID_APK", apk)
            .env("WBEAM_BUILD_REV", revision)
            .env("WBEAM_ANDROID_SIGNER_SHA256", signer)
            .env("WBEAM_VERSION_CODE", code)
            .stdin(Stdio::null()),
        Duration::from_secs(30),
        "Verify Android package",
    )?;
    if !result.status.success() || !stdout(&result).starts_with("Verified com.wbeam ") {
        return Err("APK verification failed. Check the package, version, signing certificate, Java and Android SDK build tools.".into());
    }
    Ok(file)
}

pub fn install(serial: &str) -> Result<&'static str, String> {
    if crate::preview() {
        return Err(PREVIEW_INSTALL.into());
    }
    let apk = apk_path()
        .ok_or("Place wbeam-android.apk next to WayBeam Desktop or set WBEAM_ANDROID_APK.")?;
    if !apk.is_file() {
        return Err(format!("The APK was not found at {}.", apk.display()));
    }
    #[cfg(windows)]
    let _verified_file = verified_standard_apk(&apk)?;
    let result = process_timeout::command_output_timeout(
        adb().args(["-s", serial, "install", "-r"]).arg(apk),
        Duration::from_secs(180),
        "Install the WayBeam app",
    )?;
    let text = combined(&result);
    if result.status.success() && text.lines().any(|line| line.trim() == "Success") {
        return Ok("WayBeam app installed.");
    }
    Err(format!(
        "Could not install the WayBeam app. {}",
        last_line(&text)
    ))
}

fn address(raw: &str) -> Result<&str, &'static str> {
    let value = raw.trim();
    if value
        .parse::<SocketAddr>()
        .is_ok_and(|address| address.port() != 0)
    {
        return Ok(value);
    }
    let invalid = "Enter the address and port shown on Android, for example 192.168.1.20:41234.";
    let (host, port) = value.rsplit_once(':').ok_or(invalid)?;
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    let port_ok = port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0);
    if host_ok && port_ok {
        Ok(value)
    } else {
        Err(invalid)
    }
}

pub fn pair(value: &str, code: &str) -> Result<&'static str, String> {
    let address = address(value)?;
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Enter the six-digit pairing code shown on Android.".into());
    }
    let result = output(
        &["pair", address, code],
        Duration::from_secs(20),
        "Pair over Wi-Fi",
    )?;
    let text = combined(&result).replace(code, "******");
    if result.status.success() && text.contains("Successfully paired") {
        Ok("Paired. Use the address on the main Wireless debugging screen to connect.")
    } else {
        Err(format!("Could not pair. {}", last_line(&text)))
    }
}

pub fn connect(value: &str) -> Result<&'static str, String> {
    let address = address(value)?;
    let result = output(
        &["connect", address],
        Duration::from_secs(15),
        "Connect over Wi-Fi",
    )?;
    let text = combined(&result);
    if result.status.success()
        && text.lines().any(|line| {
            line.starts_with("connected to ") || line.starts_with("already connected to ")
        })
    {
        Ok("ADB connection established.")
    } else {
        Err(format!("Could not connect. {}", last_line(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_exact_current_tunnels() {
        use WindowsProfile::Standard;
        let list = "UsbFfs tcp:5000 tcp:5002\nUsbFfs tcp:5001 tcp:5001\nUsbFfs tcp:5002 tcp:5002";
        assert!(tunnels_ready(Standard, list, 5002, 5001));
        assert!(!tunnels_ready(Standard, list, 5000, 5001));
        assert!(!tunnels_ready(Standard, list, 5002, 5003));
        assert!(!tunnels_ready(
            Standard,
            "tcp:5000 tcp:5002\ntcp:5001 tcp:5001",
            5002,
            5001
        ));
    }

    #[test]
    fn preview_uses_two_isolated_routes_and_the_correct_activity() {
        use WindowsProfile::{Preview, Standard};
        let list = "tcp:5000 tcp:5002\ntcp:15000 tcp:25003\ntcp:15001 tcp:25001";
        assert!(tunnels_ready(Preview, list, 25003, 25001));
        assert!(!tunnels_ready(Preview, list, 25004, 25001));
        assert!(!tunnels_ready(Standard, list, 25003, 25001));
        assert!(!tunnels_ready(
            Preview,
            "tcp:15000 tcp:5002\ntcp:15001 tcp:5001",
            5002,
            5001
        ));
        let serial = "adb-XYZ (2)._adb-tls-connect._tcp";
        assert_eq!(launch_command(Preview, serial, 25003),
            "am start -n com.wbeam.winegui/com.wbeam.PanelLaunch --es wbeam_serial 'adb-XYZ (2)._adb-tls-connect._tcp' --ei wbeam_stream_port 25003");
    }

    #[test]
    #[ignore = "requires scripts/windows/mock-adb.rs and a staged APK"]
    fn android_with_mock_adb() {
        let path = PathBuf::from(std::env::var_os("WBEAM_ADB_BIN").unwrap());
        assert_eq!(path.file_name().unwrap(), "mock-adb.exe");
        assert!(std::env::var_os("WAYBEAM_TEST_LOG").is_some());
        pair("127.0.0.1:39101", "123456").unwrap();
        connect("127.0.0.1:39102").unwrap();
        if crate::preview() {
            assert_eq!(install("TEST01"), Err(PREVIEW_INSTALL.into()));
        } else {
            install("TEST01").unwrap();
        }
        verify_ready("TEST01").unwrap();
        let profile = WindowsProfile::current();
        let video = profile.stream_port() + 2;
        let control = profile.control_port();
        let mut routes = vec![
            (profile.android_stream_port(), video),
            (profile.android_control_port(), control),
        ];
        if !crate::preview() {
            routes.push((video, video));
        }
        for (from, to) in routes {
            checked(
                &[
                    "-s",
                    "TEST01",
                    "reverse",
                    &format!("tcp:{from}"),
                    &format!("tcp:{to}"),
                ],
                "Create simulated reverse",
            )
            .unwrap();
        }
        let key = "1234567890abcdef1234567890abcdef";
        launch_stream("TEST01", video, control, key, || Ok(())).unwrap();
        let log = std::fs::read_to_string(std::env::var_os("WAYBEAM_TEST_LOG").unwrap()).unwrap();
        assert!(!log.contains(key));
        assert_eq!(scan().unwrap()[0].app_installed, Some(true));
    }

    #[test]
    fn scan_keeps_unready_connections_and_reads_adb_models() {
        let devices = parse_devices(
            "* daemon started successfully\r\nList of devices attached\r\n\
            TabletABC            device product:tab model:Test_Tablet transport_id:1\r\n\
            adb-XYZ (2)._adb-tls-connect._tcp device model:Phone\r\n\
            ABC\tunauthorized\r\nDEF offline\r\nD0 no permissions (user is not in group)\r\n",
        );
        assert_eq!(devices.len(), 5);
        assert_eq!(devices[0].state, "unauthorized");
        assert_eq!(devices[1].state, "no permissions");
        assert_eq!(devices[2].state, "offline");
        assert_eq!(devices[3].title(), "Test Tablet");
        assert_eq!(devices[4].serial, "adb-XYZ (2)._adb-tls-connect._tcp");
        assert_eq!(devices[4].transport(), "Wi-Fi");
    }

    #[test]
    fn wireless_address_requires_a_host_and_explicit_valid_port() {
        for value in ["192.168.0.8:12345", "phone.local:13966", "[fd12::2]:13377"] {
            assert_eq!(address(value), Ok(value));
        }
        for value in [
            "--help:10",
            "tablet:0",
            "tablet:+20",
            "tablet",
            "tablet;echo:32",
        ] {
            assert!(address(value).is_err());
        }
    }
}
