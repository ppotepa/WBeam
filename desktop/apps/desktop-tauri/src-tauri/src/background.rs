//! Staying around without a window: hiding instead of quitting, the start at
//! login, and notices while nobody can see the window.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::Manager;

/// The start at login runs the program with this, so that no window appears.
pub(crate) const HIDDEN: &str = "--hidden";

const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// The user's setting; closing the window then only hides it.
static KEEP_RUNNING: AtomicBool = AtomicBool::new(false);

pub(crate) fn keeps_running() -> bool {
    KEEP_RUNNING.load(Ordering::SeqCst)
}

pub(crate) fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn is_hidden(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("main").and_then(|window| window.is_visible().ok()) == Some(false)
}

#[tauri::command]
pub(crate) fn set_background(app: tauri::AppHandle, on: bool) {
    KEEP_RUNNING.store(on, Ordering::SeqCst);
    // Nobody could reach a hidden window of a program that is not meant to stay.
    if !on && is_hidden(&app) {
        show(&app);
    }
}

fn autostart_file() -> Option<PathBuf> {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let config = absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))?;
    Some(config.join("autostart/waybeam.desktop"))
}

// Desktop Entry rules for a quoted argument: these need a backslash, and the
// file format doubles every backslash.
pub(crate) fn quoted(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn autostart_entry(root: &Path) -> String {
    // A source checkout has no VERSION.txt and no installed command.
    let program = if root.join("VERSION.txt").is_file() {
        "waybeam-desktop".to_string()
    } else {
        quoted(&root.join("desktop.sh"))
    };
    format!(
        "[Desktop Entry]\nType=Application\nName=WayBeam\nExec={program} {HIDDEN}\nIcon=waybeam\nTerminal=false\n"
    )
}

fn write_autostart(file: &Path, root: &Path, on: bool) -> std::io::Result<()> {
    if on {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        return fs::write(file, autostart_entry(root));
    }
    match fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

#[tauri::command]
pub(crate) fn start_at_login() -> bool {
    autostart_file().is_some_and(|file| file.is_file())
}

#[tauri::command]
pub(crate) fn set_start_at_login(on: bool) -> Result<(), String> {
    let file = autostart_file().ok_or_else(|| "@autostart|HOME is not set".to_string())?;
    write_autostart(&file, &crate::repo_root(), on).map_err(|e| format!("@autostart|{e}"))
}

/// A string in the text form that `gdbus` reads.
fn text_value(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!("\"{escaped}\"")
}

/// The notification service of the desktop. It may read the body as markup.
fn notification(title: &str, body: &str) -> Command {
    let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut command = Command::new("gdbus");
    command
        .args(["call", "--session", "--dest", "org.freedesktop.Notifications"])
        .args(["--object-path", "/org/freedesktop/Notifications"])
        .args(["--method", "org.freedesktop.Notifications.Notify"])
        .args([&text_value("WayBeam"), "uint32 0", &text_value("waybeam"), &text_value(title), &text_value(&body)])
        .args(["@as []", "@a{sv} {}", "int32 -1"]);
    command
}

/// Says what happened, but only while the window can't say it itself.
#[tauri::command]
pub(crate) async fn notify_if_hidden(app: tauri::AppHandle, title: String, body: String) {
    if !is_hidden(&app) {
        return;
    }
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let mut command = notification(&title, &body);
        match crate::process_timeout::command_output_timeout(&mut command, NOTIFY_TIMEOUT, "notification") {
            Ok(output) if output.status.success() => {}
            Ok(output) => crate::ui_service_log("notify", "error", String::from_utf8_lossy(&output.stderr).trim()),
            Err(err) => crate::ui_service_log("notify", "error", &err),
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_at_login_is_hidden_and_goes_away_again() {
        let dir = std::env::temp_dir().join(format!("wbeam-autostart-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let checkout = dir.join("Way Beam $1");
        fs::create_dir_all(&checkout).unwrap();
        let file = dir.join("config/autostart/waybeam.desktop");

        write_autostart(&file, &checkout, true).unwrap();
        let exec = format!("Exec=\"{}/Way Beam \\\\$1/desktop.sh\" --hidden\n", dir.display());
        assert!(fs::read_to_string(&file).unwrap().contains(&exec), "{}", fs::read_to_string(&file).unwrap());

        fs::write(checkout.join("VERSION.txt"), "WBEAM_VERSION=1\n").unwrap();
        write_autostart(&file, &checkout, true).unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("Exec=waybeam-desktop --hidden\n"));

        write_autostart(&file, &checkout, false).unwrap();
        write_autostart(&file, &checkout, false).unwrap();
        assert!(!file.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_name_can_not_change_what_a_notice_says() {
        let command = notification("Picture on \"A\", [] stopped", "<b>&\nnext");
        let args: Vec<_> = command.get_args().filter_map(|arg| arg.to_str()).collect();
        assert!(args.contains(&r#""Picture on \"A\", [] stopped""#), "{args:?}");
        assert!(args.contains(&r#""&lt;b&gt;&amp;\nnext""#), "{args:?}");
    }
}
