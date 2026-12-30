//! Touch, and what else the streamer has to know about a device.
//!
//! The panel makes a new key for each start and gives it to both ends: to the
//! app when it launches it, and to the streamer in a file that only this user
//! can read. Other apps on the device can reach the same ports, but not the key,
//! so they get neither the picture nor the computer's input.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The user has this long to type the administrator password.
const SETUP_TIMEOUT: Duration = Duration::from_secs(180);
const KEYBOARD_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether touch can work here: "ready", "setup" (needs the permission) or
/// "unsupported" (the desktop can't tie a touch screen to one display).
pub(crate) fn state(desktop: &str) -> &'static str {
    if !desktop.to_ascii_lowercase().contains("gnome") {
        return "unsupported";
    }
    if may_create_input_devices() { "ready" } else { "setup" }
}

fn may_create_input_devices() -> bool {
    // SAFETY: the path is a constant that ends with a zero byte.
    unsafe { libc::access(c"/dev/uinput".as_ptr(), libc::W_OK) == 0 }
}

/// Always the same for a device. The streamer uses the lower half on its own,
/// so neither part may be zero.
fn display_id(device_id: &str) -> u32 {
    let hash = device_id
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    if hash & 0xffff == 0 { hash | 1 } else { hash }
}

/// The streamer reads the same name, see `input/session.rs` there.
fn session_file(dir: &Path, stream_port: u16) -> PathBuf {
    dir.join(format!("wbeam-session-{stream_port}"))
}

pub(crate) fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())
}

fn new_key() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn write_session(dir: &Path, stream_port: u16, contents: &str) -> io::Result<()> {
    let path = session_file(dir, stream_port);
    let temporary = path.with_extension("new");
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    file.write_all(contents.as_bytes())?;
    fs::rename(&temporary, &path)
}

/// What the streamer may do with a device during one start.
#[derive(Clone, Copy, Default)]
pub(crate) struct Allowed {
    pub(crate) touch: bool,
    pub(crate) main_screen: bool,
    pub(crate) clipboard: bool,
    pub(crate) audio: bool,
}

impl Allowed {
    /// Where others can read the key, it must open neither input nor the clipboard.
    pub(crate) fn unless_exposed(self, exposed: bool) -> Self {
        Self { touch: self.touch && !exposed, clipboard: self.clipboard && !exposed, ..self }
    }
}

/// Tells the streamer about the device before a start. Returns the key that the
/// app has to show it.
pub(crate) fn prepare(stream_port: u16, device_id: &str, allowed: Allowed) -> Result<String, String> {
    let failed = |e: io::Error| format!("@session-file|{e}");
    let dir = runtime_dir().ok_or_else(|| "@session-file|XDG_RUNTIME_DIR is not set".to_string())?;
    let key = new_key().map_err(failed)?;
    write_session(&dir, stream_port, &contents(device_id, &key, allowed)).map_err(failed)?;
    Ok(key)
}

fn contents(device_id: &str, key: &str, allowed: Allowed) -> String {
    format!(
        "display_id={}\nkey={key}\ntouch={}\nmain_screen={}\nclipboard={}\naudio={}\n",
        display_id(device_id),
        u8::from(allowed.touch),
        u8::from(allowed.main_screen),
        u8::from(allowed.clipboard),
        u8::from(allowed.audio),
    )
}

/// After Stop the last key must not open a later stream. A stream that could not
/// be stopped keeps it: without it nobody could use that stream or stop it.
pub(crate) fn forget_key_after<T>(stop: &Result<T, String>, stream_port: u16) {
    if let Some(dir) = runtime_dir() {
        drop_key_after(stop, &dir, stream_port);
    }
}

fn drop_key_after<T>(stop: &Result<T, String>, dir: &Path, stream_port: u16) {
    if stop.is_ok() {
        let _ = drop_key(dir, stream_port);
    }
}

fn drop_key(dir: &Path, stream_port: u16) -> io::Result<()> {
    let text = fs::read_to_string(session_file(dir, stream_port))?;
    let kept: String = text
        .lines()
        .filter(|line| line.starts_with("display_id="))
        .map(|line| format!("{line}\n"))
        .collect();
    write_session(dir, stream_port, &kept)
}

/// Asks for the administrator password and allows virtual input devices.
#[tauri::command]
pub(crate) async fn touch_allow() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        let wbeam = crate::repo_root().join("wbeam");
        if !crate::service::command_exists("pkexec") {
            return Err(format!("@no-pkexec|'{}'", wbeam.display()));
        }
        let mut command = Command::new("pkexec");
        command.arg(wbeam).args(["deps", "touch", "install"]);
        let output = crate::process_timeout::command_output_timeout(&mut command, SETUP_TIMEOUT, "touch setup")?;
        if output.status.success() {
            return Ok(());
        }
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
        crate::ui_service_log("touch_allow", "error", &reason);
        Err(match output.status.code() {
            // From the pkexec manual: dismissed, or not authorized.
            Some(126 | 127) => "@no-password".to_string(),
            _ => format!("@touch-setup|{reason}"),
        })
    })
    .await
    .map_err(|e| format!("touch setup worker failed: {e}"))?
}

const KEYBOARD: [&str; 2] = ["org.gnome.desktop.a11y.applications", "screen-keyboard-enabled"];

fn gsettings(args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("gsettings");
    command.args(args);
    let output = crate::process_timeout::command_output_timeout(&mut command, KEYBOARD_TIMEOUT, "gsettings")?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
}

/// GNOME's own on-screen keyboard. On a computer with a mouse GNOME never
/// shows it by itself. The setting belongs to the user, so it is not undone.
#[tauri::command]
pub(crate) async fn screen_keyboard() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        gsettings(&["get", KEYBOARD[0], KEYBOARD[1]]).map(|value| value == "true")
    })
    .await
    .map_err(|e| format!("keyboard worker failed: {e}"))?
}

#[tauri::command]
pub(crate) async fn set_screen_keyboard(on: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let value = if on { "true" } else { "false" };
        gsettings(&["set", KEYBOARD[0], KEYBOARD[1], value])
            .map(|_| ())
            .map_err(|e| format!("@keyboard|{e}"))
    })
    .await
    .map_err(|e| format!("keyboard worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn every_device_gets_its_own_steady_number() {
        assert_eq!(display_id("tablet-a"), display_id("tablet-a"));
        assert_ne!(display_id("tablet-a"), display_id("tablet-b"));
        for n in 0..200_000 {
            assert_ne!(display_id(&format!("device-{n}")) & 0xffff, 0);
        }
    }

    #[test]
    fn keys_are_long_and_never_repeat() {
        let key = new_key().unwrap();
        assert_eq!(key.len(), 32);
        assert!(key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(key, new_key().unwrap());
    }

    #[test]
    fn every_start_has_a_key_and_says_what_is_allowed() {
        let id = display_id("TESTPAD1");
        assert_eq!(
            contents("TESTPAD1", "0123abcd", Allowed::default()),
            format!("display_id={id}\nkey=0123abcd\ntouch=0\nmain_screen=0\nclipboard=0\naudio=0\n")
        );
        let all = Allowed { touch: true, main_screen: true, clipboard: true, audio: true };
        assert!(contents("TESTPAD1", "0123abcd", all).contains("touch=1\nmain_screen=1\nclipboard=1\naudio=1\n"));
    }

    #[test]
    fn a_readable_key_opens_neither_input_nor_the_clipboard() {
        let all = Allowed { touch: true, main_screen: true, clipboard: true, audio: true };
        let text = contents("TESTPAD1", "0123abcd", all.unless_exposed(true));
        assert!(text.contains("touch=0\nmain_screen=1\nclipboard=0\naudio=1\n"), "{text}");
        assert!(contents("TESTPAD1", "0123abcd", all.unless_exposed(false)).contains("clipboard=1"));
    }

    #[test]
    fn the_key_is_private_and_gone_after_stop() {
        let dir = std::env::temp_dir().join(format!("wbeam-touch-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = session_file(&dir, 5002);
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let number = display_id("TESTPAD1");
        write_session(&dir, 5002, &contents("TESTPAD1", "0123abcd", Allowed { touch: true, ..Allowed::default() })).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(fs::read_to_string(&path).unwrap().contains("key=0123abcd\n"));
        // A stream that did not stop is still used and stopped with its key.
        drop_key_after::<()>(&Err("refused".into()), &dir, 5002);
        assert!(fs::read_to_string(&path).unwrap().contains("key=0123abcd\n"));
        drop_key_after(&Ok(()), &dir, 5002);
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("display_id={number}\n"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn touch_is_offered_only_where_it_reaches_the_right_display() {
        assert_eq!(state("KDE"), "unsupported");
        assert_eq!(state("unknown"), "unsupported");
        assert_ne!(state("ubuntu:GNOME"), "unsupported");
    }
}
