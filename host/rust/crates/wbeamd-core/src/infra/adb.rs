//! ADB reverse-port management.
//!
//! Keeps the Android device able to reach the host's stream and control
//! ports over USB via `usb_reverse.sh` and `adb reverse`.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::process::Command;
use tracing::{debug, warn};

use crate::domain::device_name::device_of;

const ANDROID_DEVICE_STREAM_PORT: u16 = 5000;
const ANDROID_DEVICE_CONTROL_PORT: u16 = 5001;
/// A start waits for `wm size`, so a hung adb must not hold the session forever.
const ADB_TIMEOUT: Duration = Duration::from_secs(8);
const REVERSE_PAUSE: Duration = Duration::from_millis(800);

/// One task at a time renews the mappings of a device; the value is when.
type ReverseSlot = Arc<tokio::sync::Mutex<Option<Instant>>>;

fn reverse_slot(serial: &str) -> ReverseSlot {
    static SLOTS: OnceLock<StdMutex<HashMap<String, ReverseSlot>>> = OnceLock::new();
    let mut slots = SLOTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slots.entry(serial.to_string()).or_default().clone()
}

/// Run `usb_reverse.sh` and `adb reverse` to expose host ports on the device.
pub async fn ensure_usb_reverse(
    root: &Path,
    stream_port: u16,
    control_port: u16,
    reason: &str,
    target_serial: Option<&str>,
) {
    let script = root.join("host/scripts/usb_reverse.sh");
    let mut serials = adb_target_serials(target_serial).await;
    // A device that is back may have another name by now.
    if target_serial.is_some() {
        for serial in &mut serials {
            *serial = current_name(serial).await;
        }
    }

    if serials.is_empty() {
        warn!(
            reason,
            "no adb devices in 'device' state for reverse mapping"
        );
        return;
    }

    for serial in serials {
        let slot = reverse_slot(&serial);
        let Ok(mut last) = slot.try_lock() else {
            debug!(reason, %serial, "skipping reverse refresh (another one is in progress)");
            continue;
        };
        if last.is_some_and(|at| at.elapsed() < REVERSE_PAUSE) {
            continue;
        }
        *last = Some(Instant::now());
        debug!(reason, %serial, "refreshing adb reverse mappings");
        ensure_serial_reverse(&script, &serial, stream_port, control_port, reason).await;
    }
}

/// Run a command whose output does not matter, for at most `ADB_TIMEOUT`.
async fn run_quiet(command: &mut Command) -> io::Result<ExitStatus> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(ADB_TIMEOUT, command.status())
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")))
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
    let mut command = Command::new(script);
    command
        .arg(ANDROID_DEVICE_STREAM_PORT.to_string())
        .arg(stream_port.to_string())
        .env("WBEAM_ANDROID_SERIAL", serial);
    match run_quiet(&mut command).await {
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
    let mut command = Command::new("adb");
    command
        .arg("-s")
        .arg(serial)
        .arg("reverse")
        .arg(format!("tcp:{device_port}"))
        .arg(format!("tcp:{host_port}"));
    match run_quiet(&mut command).await {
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

/// The device's screen, as large as apps are drawn on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceScreen {
    pub size: String,
    /// Pixels per inch that Android draws for.
    pub dpi: Option<u32>,
}

pub async fn device_screen(target_serial: Option<&str>) -> Option<DeviceScreen> {
    let serial = adb_target_serials(target_serial).await.into_iter().next()?;
    parse_screen(&shell_query(&serial, &["wm size; wm density"]).await?)
}

fn parse_screen(raw: &str) -> Option<DeviceScreen> {
    Some(DeviceScreen {
        size: parse_wm_size(raw)?,
        dpi: labelled(raw, "Override density:", |value| value.parse::<u32>().is_ok())
            .or_else(|| labelled(raw, "Physical density:", |value| value.parse::<u32>().is_ok()))
            .and_then(|value| value.parse().ok())
            .filter(|dpi| (60..=1_000).contains(dpi)),
    })
}

/// Value of the first line that starts with `label` and has a valid value.
fn labelled(raw: &str, label: &str, valid: impl Fn(&str) -> bool) -> Option<String> {
    raw.lines()
        .filter_map(|line| line.trim().strip_prefix(label))
        .map(str::trim)
        .find(|value| valid(value))
        .map(str::to_string)
}

/// The largest picture that a video decoder of the device plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderLimit {
    pub width: u32,
    pub height: u32,
    /// Size of the blocks that a picture is coded in, and how many there may be.
    pub block: (u32, u32),
    pub blocks: u64,
    /// Also plays a picture with these two sides swapped.
    pub turns: bool,
}

/// Limit of the decoder that the app gets for `encoder`; `None` when unknown.
pub async fn decoder_limit(target_serial: Option<&str>, encoder: &str) -> Option<DecoderLimit> {
    let media_type = match encoder {
        "h264" => "video/avc",
        "h265" => "video/hevc",
        _ => return None,
    };
    let serial = adb_target_serials(target_serial).await.into_iter().next()?;
    let listing = shell_query(&serial, &["dumpsys", "media.player"]).await?;
    parse_decoder_limit(&listing, media_type)
}

/// Android lists the decoders of a media type in the order in which it hands
/// them out, so the first one counts. Secure ones are only for protected video.
fn parse_decoder_limit(raw: &str, media_type: &str) -> Option<DecoderLimit> {
    let heading = format!("Media type '{media_type}':");
    let mut details = raw
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with("Media type "))
        .skip_while(|line| {
            !line.starts_with("Decoder \"") || line.trim_end_matches("\" supports").ends_with(".secure")
        })
        .skip(1)
        .take_while(|line| !line.starts_with("Decoder \""))
        .filter_map(|line| line.split_once(' ')?.1.split_once(" = "))
        .map(|(name, value)| (name, value.trim_matches('"')))
        .collect::<std::collections::HashMap<_, _>>();
    let pair = |value: &str| {
        let (a, b) = value.split_once('x')?;
        Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))
    };
    let (width, height) = pair(details.remove("size-range")?.split_once('-')?.1)?;
    let (block, blocks) = (|| {
        let block = pair(details.get("block-size")?).filter(|(w, h)| *w > 0 && *h > 0)?;
        let blocks: u64 = details.get("block-count-range")?.split_once('-')?.1.parse().ok()?;
        (blocks > 0).then_some((block, blocks))
    })()
    .unwrap_or(((1, 1), u64::MAX));
    // Android only looks whether this is there; its value is 0.
    let turns = details.contains_key("feature-can-swap-width-height");
    (width > 0 && height > 0).then_some(DecoderLimit { width, height, block, blocks, turns })
}

/// Whether adb can use the device right now, under any of its names; `None`
/// when adb does not say.
pub async fn device_ready(serial: &str) -> Option<bool> {
    Some(listed_name(ready_serials().await?, serial).is_some())
}

/// Serials of the devices that adb can use; `None` when it does not say.
async fn ready_serials() -> Option<Vec<String>> {
    let mut command = Command::new("adb");
    command.arg("devices");
    Some(parse_ready_serials(&adb_query(command).await?))
}

/// The name under which the device of `serial` is listed: that one or, failing
/// that, another of its names.
fn listed_name(mut ready: Vec<String>, serial: &str) -> Option<String> {
    let index = ready.iter().position(|name| name == serial).or_else(|| {
        let device = device_of(serial);
        ready.iter().position(|name| device_of(name) == device)
    })?;
    Some(ready.swap_remove(index))
}

/// `serial`, or the name that its device has now.
async fn current_name(serial: &str) -> String {
    ready_serials()
        .await
        .and_then(|ready| listed_name(ready, serial))
        .unwrap_or_else(|| serial.to_string())
}

/// `adb shell` on the device of `serial`. The list of devices is only asked for
/// when that name does not answer.
async fn shell_query(serial: &str, args: &[&str]) -> Option<String> {
    let ask = |name: &str| {
        let mut command = Command::new("adb");
        command.args(["-s", name, "shell"]).args(args);
        adb_query(command)
    };
    if let Some(answer) = ask(serial).await {
        return Some(answer);
    }
    let now = current_name(serial).await;
    if now == serial {
        return None;
    }
    ask(&now).await
}

/// Run a short adb query and return its stdout, or `None` on failure or timeout.
async fn adb_query(mut command: Command) -> Option<String> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    let output = match tokio::time::timeout(ADB_TIMEOUT, command.output()).await {
        Ok(result) => result.ok()?,
        Err(_) => {
            warn!(timeout = ?ADB_TIMEOUT, "adb query timed out");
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
    labelled(raw, "Override size:", is_size).or_else(|| labelled(raw, "Physical size:", is_size))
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

    ready_serials().await.unwrap_or_default()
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
    fn the_exact_name_of_a_device_comes_first() {
        let [old, new] = ["", " (2)"].map(|copy| format!("adb-TESTPAD1-aB3dE9{copy}._adb-tls-connect._tcp"));
        let listed = |ready: &[&String], serial: &str| {
            listed_name(ready.iter().map(|name| name.to_string()).collect(), serial)
        };
        assert_eq!(listed(&[&new, &old], &old), Some(old.clone()));
        assert_eq!(listed(&[&new], &old), Some(new.clone()));
        let cable = "TESTPAD1".to_string();
        assert_eq!(listed(&[&cable], &old), Some(cable.clone()));
        let address = "192.168.1.20:41235".to_string();
        assert_eq!(listed(&[&address, &new], "192.168.1.20:5555"), None);
        assert_eq!(listed(&[&address], &old), None);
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
    fn the_density_is_the_one_that_apps_are_drawn_for() {
        let dpi = |raw: &str| parse_screen(raw).unwrap().dpi;
        let size = "Physical size: 1600x2560\n";
        assert_eq!(dpi(&format!("{size}Physical density: 320\n")), Some(320));
        assert_eq!(dpi(&format!("{size}Physical density: 320\nOverride density: 360\n")), Some(360));
        assert_eq!(dpi(size), None);
        assert_eq!(dpi(&format!("{size}Physical density: 0\n")), None);
        assert_eq!(parse_screen("Physical density: 320\n"), None);
    }

    #[test]
    fn the_first_open_decoder_sets_the_limit() {
        let decoder = |name: &str, size: &str| {
            format!(
                "  Decoder \"{name}\" supports\n    details: AMessage(what = 0x00000000) = {{\n\
                 string alignment = \"2x2\"\n\
                 string block-count-range = \"16-14400\"\n\
                 string block-size = \"16x16\"\n\
                 int32_t feature-can-swap-width-height = 0\n\
                 string size-range = \"64x64-{size}\"\n      }}\n"
            )
        };
        let raw = format!(
            "Decoder infos by media types:\n\nMedia type 'video/avc':\n{}{}{}\
             Media type 'video/hevc':\n{}\n\
             Encoder infos by media types:\nMedia type 'video/avc':\n  Encoder \"e\" supports\n",
            decoder("c2.x.avc.decoder.secure", "1280x720"),
            decoder("c2.x.avc.decoder", "2560x1440"),
            decoder("c2.android.avc.decoder", "1920x1088"),
            decoder("c2.x.hevc.decoder", "4096x2176"),
        );
        let limit = |width, height| DecoderLimit { width, height, block: (16, 16), blocks: 14400, turns: true };
        assert_eq!(parse_decoder_limit(&raw, "video/avc"), Some(limit(2560, 1440)));
        assert_eq!(parse_decoder_limit(&raw, "video/hevc"), Some(limit(4096, 2176)));
        assert_eq!(parse_decoder_limit(&raw, "video/av01"), None);
        assert_eq!(parse_decoder_limit("Can't find service: media.player\n", "video/avc"), None);
        // An encoder's own limits say nothing about playing.
        let only_encoder = "Media type 'video/avc':\n  Encoder \"e\" supports\n    string size-range = \"2x2-640x480\"\n";
        assert_eq!(parse_decoder_limit(only_encoder, "video/avc"), None);
        let no_turning = raw.replace("feature-can-swap-width-height", "other");
        assert!(!parse_decoder_limit(&no_turning, "video/avc").unwrap().turns);
        let no_blocks = raw.replace("block-count-range", "other");
        assert_eq!(parse_decoder_limit(&no_blocks, "video/avc").unwrap().blocks, u64::MAX);
    }

    #[test]
    fn android_device_port_constants_are_stable() {
        assert_eq!(ANDROID_DEVICE_STREAM_PORT, 5000);
        assert_eq!(ANDROID_DEVICE_CONTROL_PORT, 5001);
    }
}
