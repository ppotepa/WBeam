use serde::Serialize;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const SERVICE_NAME: &str = "wbeam-daemon";

static SERVICE_ACTION_BUSY: AtomicBool = AtomicBool::new(false);

struct ServiceActionGuard;

impl ServiceActionGuard {
    fn acquire() -> Result<Self, String> {
        SERVICE_ACTION_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "@service-busy".to_string())?;
        Ok(Self)
    }
}

impl Drop for ServiceActionGuard {
    fn drop(&mut self) {
        SERVICE_ACTION_BUSY.store(false, Ordering::Release);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceStatus {
    pub(crate) available: bool,
    pub(crate) installed: bool,
    pub(crate) active: bool,
    pub(crate) enabled: bool,
    pub(crate) summary: String,
    /// Another account listens on the service's port, so ours can't work.
    pub(crate) port_taken: Option<u16>,
}

pub(crate) fn service_ready_for_device_actions() -> Result<(), String> {
    let svc = service_status_blocking();
    if !svc.available {
        return Err("@no-systemd".to_string());
    }
    if !svc.installed {
        return Err("@service-missing".to_string());
    }
    if !svc.active {
        return Err("@service-off".to_string());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn service_status() -> ServiceStatus {
    tauri::async_runtime::spawn_blocking(service_status_blocking)
        .await
        .unwrap_or_else(|err| ServiceStatus {
            available: false,
            installed: false,
            active: false,
            enabled: false,
            summary: format!("service status worker failed: {err}"),
            port_taken: None,
        })
}

pub(crate) fn service_status_blocking() -> ServiceStatus {
    // One question with every answer in it: the panel asks with each look.
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "show", "-p", "LoadState,ActiveState,SubState,UnitFileState", SERVICE_NAME]);
    apply_systemctl_user_env(&mut cmd);
    let shown = crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(6), "systemctl show");
    let status = match shown {
        Err(_) if !command_exists("systemctl") => ServiceStatus {
            available: false,
            installed: false,
            active: false,
            enabled: false,
            summary: "systemctl not available".to_string(),
            port_taken: None,
        },
        shown => {
            let text = shown
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_default();
            let mut status = status_of(&text, unit_file_path().exists());
            if !status.active {
                if let Some(lock_hint) = daemon_lock_hint() {
                    status.summary.push_str(&format!("; {lock_hint}"));
                }
            }
            status
        }
    };
    crate::ui_service_log_news("service_status", "ok", &status.summary);
    ServiceStatus { port_taken: crate::taken_port(), ..status }
}

/// Reads what `systemctl show` says, a "Name=value" line for each property.
fn status_of(shown: &str, unit_file: bool) -> ServiceStatus {
    let value = |name: &str| {
        shown.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('=')).unwrap_or_default()
    };
    let installed = value("LoadState") == "loaded" || unit_file;
    // Treat transitional systemd states as active from UI perspective to avoid
    // "double click start" behavior when service is still activating.
    let active_state = value("ActiveState");
    let active = matches!(active_state, "active" | "activating" | "reloading");
    let enabled = value("UnitFileState") == "enabled";
    let summary = format!(
        "installed={installed} active={active} enabled={enabled} state={active_state} sub_state={}",
        value("SubState")
    );
    ServiceStatus { available: true, installed, active, enabled, summary, port_taken: None }
}

pub(crate) fn systemctl_show_prop(prop: &str) -> Option<String> {
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "show", "-p", prop, "--value", SERVICE_NAME]);
    apply_systemctl_user_env(&mut cmd);
    crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(6), "systemctl show")
        .ok()
        .and_then(|out| {
            if !out.status.success() {
                return None;
            }
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        })
}

pub(crate) fn daemon_lock_hint() -> Option<String> {
    let dir = crate::touch::runtime_dir()?;
    for lock_path in ["wbeamd-service-5001.lock", "wbeamd.lock"].map(|name| dir.join(name)) {
        let pid_text = match fs::read_to_string(lock_path) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let pid = match pid_text.trim().parse::<u32>() {
            Ok(v) => v,
            Err(_) => continue,
        };

        let output = match Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !output.status.success() {
            continue;
        }
        let comm = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if comm.contains("wbeamd-server") {
            return Some(format!("lock held by pid={pid} ({comm})"));
        }
    }
    None
}

// A service start never terminates arbitrary processes by PID, lock-file
// contents, or command-line substring. systemd owns only the managed unit;
// a separate foreground daemon or busy port is reported as a start error.

pub(crate) fn ensure_systemctl() -> Result<(), String> {
    if command_exists("systemctl") {
        Ok(())
    } else {
        Err("@no-systemd".to_string())
    }
}

pub(crate) fn apply_systemctl_user_env(cmd: &mut Command) {
    // The owner of this entry is us; no need to run `id` for every question.
    let uid = fs::metadata("/proc/self").map(|own| own.uid());

    if let Ok(uid) = uid {
        let runtime = format!("/run/user/{uid}");
        cmd.env("XDG_RUNTIME_DIR", &runtime);
        cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime}/bus"));
    } else {
        cmd.env_remove("XDG_RUNTIME_DIR");
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS");
    }
    cmd.env_remove("DISPLAY");
    cmd.env_remove("XAUTHORITY");
    cmd.env_remove("WAYLAND_DISPLAY");
}

pub(crate) fn command_exists(name: &str) -> bool {
    // Positional parameter is data, never interpolated into shell source.
    Command::new("sh")
        .args(["-c", "command -v \"$1\" >/dev/null 2>&1", "sh", name])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub(crate) fn systemctl_state(action: &str) -> Option<String> {
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", action, SERVICE_NAME]);
    apply_systemctl_user_env(&mut cmd);
    crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(6), "systemctl state")
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn systemctl_user(args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user").args(args);
    apply_systemctl_user_env(&mut cmd);
    let output = crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(20), "systemctl")?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let msg = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("systemctl exited with {}", output.status)
    };
    Err(msg)
}

pub(crate) fn unit_file_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(format!(".config/systemd/user/{SERVICE_NAME}.service"))
}

// The shell installer and Tauri manage the same user unit. A desktop reinstall
// must not silently replace explicit overrides. Preserve only recognized
// single-key Environment= directives in the original [Service] section; never
// carry over arbitrary ExecStart lines.
fn preserved_service_environment(previous: &str) -> String {
    const KEYS: &[&str] = &["WBEAM_CAPTURE_BACKEND", "WBEAM_RUST_STREAMER_BIN", "WBEAM_EVDI_LIB_DIR"];
    let mut in_service = false;
    let mut entries: Vec<(String, String, String)> = Vec::new();
    for raw_line in previous.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_service = line == "[Service]";
            continue;
        }
        if !in_service {
            continue;
        }
        let Some(assignment) = line.strip_prefix("Environment=") else {
            continue;
        };
        let Some((key, value)) = assignment.trim_matches('"').split_once('=') else {
            continue;
        };
        if !KEYS.contains(&key) {
            continue;
        }
        // systemd interprets the last assignment to a key as authoritative.
        let entry = (key.to_string(), value.to_string(), line.to_string());
        if let Some(existing) = entries.iter_mut().find(|(name, ..)| name.as_str() == key) {
            *existing = entry;
        } else {
            entries.push(entry);
        }
    }
    // Older installers wrote wayland_portal for everybody, which would hide the
    // desktop's own way of adding a display. Only evdi was a choice.
    entries
        .into_iter()
        .filter(|(key, value, _)| key != "WBEAM_CAPTURE_BACKEND" || value == "evdi")
        .map(|(.., line)| line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// `daemon_bin` overrides the runner of the repository.
fn render_unit(
    root: &str,
    daemon_bin: Option<&str>,
    control_port: u16,
    stream_port: u16,
    preserved_env: &str,
) -> String {
    let app_name = crate::branding::APP_NAME;
    // %t is the user's runtime directory: nobody else can hold the lock there.
    let service_lock_file = format!("%t/wbeamd-service-{control_port}.lock");
    let (program, args) = if let Some(bin) = daemon_bin {
        // Backward compatible override for prebuilt daemon binaries.
        let root = unit_quoted(root);
        let args = format!("--control-port {control_port} --stream-port {stream_port} --root {root}");
        (bin.to_string(), args)
    } else {
        // Default to repository runner to avoid stale release-binary drift.
        let runner = format!("{root}/host/scripts/run_wbeamd.sh");
        (runner, format!("{control_port} {stream_port}"))
    };
    // Without the program, as after a removal, systemd leaves the unit alone.
    // It can only check a full path.
    let condition = if program.starts_with('/') {
        format!("ConditionPathExists={}\n", program.replace('%', "%%"))
    } else {
        String::new()
    };
    let program = unit_quoted(&program);
    let root = unit_quoted(&format!("WBEAM_ROOT={root}"));
    format!(
        "[Unit]\nDescription={app_name} Screen Streaming Daemon\nAfter=graphical-session.target\n{condition}\n[Service]\nType=simple\nExecStart={program} {args}\nRestart=on-failure\nRestartSec=3\nEnvironment=RUST_LOG=info\nEnvironment={root}\nEnvironment=WBEAM_LOCK_FILE={service_lock_file}\n{preserved_env}\n\n[Install]\nWantedBy=default.target\n"
    )
}

/// One word of a unit file, whatever it contains. `%` starts a specifier there.
fn unit_quoted(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    format!("\"{escaped}\"")
}

/// KWin lets only a program add a display and give input that an installed
/// desktop file names. A package brings that file, a source checkout needs one.
const STREAMER_ENTRY: &str = "applications/waybeam-streamer.desktop";

fn streamer_entry_file() -> Option<PathBuf> {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let data = absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|home| home.join(".local/share")))?;
    Some(data.join(STREAMER_ENTRY))
}

/// The streamer that the service runs, chosen as the service chooses it.
fn named_streamer(unit: &str) -> Option<String> {
    preserved_service_environment(unit)
        .lines()
        .filter_map(|line| {
            line.strip_prefix("Environment=")?.trim_matches('"').strip_prefix("WBEAM_RUST_STREAMER_BIN=")
        })
        .last()
        .map(str::to_string)
        .or_else(|| crate::wbeam_config_value("WBEAM_RUST_STREAMER_BIN"))
}

fn streamer_entry(program: &Path) -> String {
    // KWin compares the first word of Exec with the program, so quotes are only
    // there where the path can't be written without them.
    let text = program.to_string_lossy();
    let plain = !text.chars().any(|c| c.is_whitespace() || "\"'\\<>~|&;$*?#()`%".contains(c));
    let exec = if plain { text.into_owned() } else { crate::background::quoted(program) };
    format!(
        "[Desktop Entry]\nType=Application\nName=WayBeam\nExec={exec}\nNoDisplay=true\n\
         X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_kwin_fake_input\n"
    )
}

fn write_streamer_entry(file: &Path, root: &Path, named: Option<&str>) -> std::io::Result<()> {
    if root == Path::new(crate::PACKAGED_ROOT) {
        // One left from a source checkout would hide the package's own.
        return remove_if_there(file);
    }
    let program = named.map(PathBuf::from).unwrap_or_else(|| {
        let installed = root.join("bin/wbeamd-streamer");
        if installed.exists() { installed } else { root.join("host/rust/target/release/wbeamd-streamer") }
    });
    // Not built yet: the next start of the service comes here again.
    let Ok(program) = fs::canonicalize(program) else {
        return Ok(());
    };
    let entry = streamer_entry(&program);
    if fs::read_to_string(file).is_ok_and(|found| found == entry) {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, entry)
}

fn remove_if_there(file: &Path) -> std::io::Result<()> {
    match fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Only KDE needs the file, so a failure never stops the set-up or the start.
pub(crate) fn ensure_streamer_entry() {
    let Some(file) = streamer_entry_file() else {
        return;
    };
    let unit = fs::read_to_string(unit_file_path()).unwrap_or_default();
    if let Err(err) = write_streamer_entry(&file, &crate::repo_root(), named_streamer(&unit).as_deref()) {
        crate::ui_service_log("streamer_entry", "error", &err.to_string());
    }
}

pub(crate) fn service_unit_content(previous_unit: &str) -> String {
    let root_path = crate::repo_root();
    let daemon_bin = crate::wbeam_config_value("WBEAM_DAEMON_BIN");
    render_unit(
        &root_path.to_string_lossy(),
        daemon_bin.as_deref(),
        crate::wbeam_control_port(),
        crate::wbeam_stream_port(),
        &preserved_service_environment(previous_unit),
    )
}

#[cfg(test)]
mod service_unit_migration_tests {
    use super::{named_streamer, preserved_service_environment, render_unit, status_of, write_streamer_entry};
    use std::fs;
    use std::path::Path;

    fn has_line(unit: &str, line: &str) -> bool {
        unit.lines().any(|found| found == line)
    }

    #[test]
    fn paths_with_spaces_and_percent_signs_reach_systemd_whole() {
        let unit = render_unit("/home/u/My Apps/100% wbeam", None, 5001, 5000, "");
        let runner = "/home/u/My Apps/100%% wbeam/host/scripts/run_wbeamd.sh";
        for line in [
            format!("ExecStart=\"{runner}\" 5001 5000"),
            format!("ConditionPathExists={runner}"),
            "Environment=\"WBEAM_ROOT=/home/u/My Apps/100%% wbeam\"".to_string(),
        ] {
            assert!(has_line(&unit, &line), "{line}\nnot in\n{unit}");
        }
        // The condition belongs to [Unit].
        assert!(unit.find("ConditionPathExists=") < unit.find("[Service]"));
    }

    #[test]
    fn a_named_daemon_is_the_program_that_has_to_exist() {
        let unit = render_unit("/srv/w beam", Some("/opt/w beam/wbeamd"), 5001, 5000, "");
        let start = "ExecStart=\"/opt/w beam/wbeamd\" --control-port 5001 --stream-port 5000 --root \"/srv/w beam\"";
        assert!(has_line(&unit, start), "{unit}");
        assert!(has_line(&unit, "ConditionPathExists=/opt/w beam/wbeamd"), "{unit}");
        assert!(has_line(&unit, "Environment=WBEAM_LOCK_FILE=%t/wbeamd-service-5001.lock"), "{unit}");
        // A name that is looked up in PATH has no path to check.
        let unit = render_unit("/srv/wbeam", Some("wbeamd"), 5001, 5000, "");
        assert!(!unit.contains("ConditionPathExists"), "{unit}");
    }

    #[test]
    fn a_unit_written_before_keeps_its_settings_when_written_anew() {
        let old = "[Service]\nExecStart=/srv/w/host/scripts/run_wbeamd.sh 5001 5000\nEnvironment=WBEAM_ROOT=/srv/w\nEnvironment=WBEAM_CAPTURE_BACKEND=evdi\n";
        let preserved = preserved_service_environment(old);
        let new = render_unit("/srv/w", None, 5001, 5000, &preserved);
        assert_eq!(preserved_service_environment(&new), "Environment=WBEAM_CAPTURE_BACKEND=evdi");
        assert_eq!(render_unit("/srv/w", None, 5001, 5000, &preserved_service_environment(&new)), new);
    }

    #[test]
    fn a_reinstall_keeps_the_chosen_driver_and_never_opens_the_network() {
        let previous = r#"[Unit]
Description=WayBeam
[Service]
ExecStart=/old/command --do-not-preserve
Environment=RUST_LOG=trace
Environment=WBEAM_CAPTURE_BACKEND=evdi
Environment="WBEAM_STREAM_BIND_ADDR=192.0.2.10"
Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1"
Environment="WBEAM_CONTROL_BIND_ADDR=192.0.2.10"
Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1"
Environment="WBEAM_EVDI_LIB_DIR=/opt/old evdi"
[Install]
Environment=WBEAM_RUST_STREAMER_BIN=/elsewhere
"#;
        assert_eq!(
            preserved_service_environment(previous),
            "Environment=WBEAM_CAPTURE_BACKEND=evdi\nEnvironment=\"WBEAM_EVDI_LIB_DIR=/opt/old evdi\""
        );
    }

    #[test]
    fn a_checkout_names_its_streamer_for_kwin_and_follows_when_it_moves() {
        let dir = std::env::temp_dir().join(format!("wbeam-streamer-entry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let built = |root: &str| {
            let program = dir.join(root).join("host/rust/target/release/wbeamd-streamer");
            fs::create_dir_all(program.parent().unwrap()).unwrap();
            fs::write(&program, "").unwrap();
            fs::canonicalize(&program).unwrap()
        };
        let file = dir.join("data/applications/waybeam-streamer.desktop");

        // Nothing is named before the streamer is built.
        write_streamer_entry(&file, &dir.join("empty"), None).unwrap();
        assert!(!file.exists());

        let first = built("one");
        write_streamer_entry(&file, &dir.join("one"), None).unwrap();
        let entry = fs::read_to_string(&file).unwrap();
        assert!(entry.contains(&format!("\nExec={}\n", first.display())), "{entry}");
        assert!(entry.contains("\nX-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_kwin_fake_input\n"));

        built("two words");
        write_streamer_entry(&file, &dir.join("two words"), None).unwrap();
        let entry = fs::read_to_string(&file).unwrap();
        assert!(entry.contains("two words/host/rust/target/release/wbeamd-streamer\"\n"), "{entry}");

        // A package brings its own; the checkout's must not stay in front of it.
        write_streamer_entry(&file, Path::new(crate::PACKAGED_ROOT), None).unwrap();
        assert!(!file.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_systemd_says_of_the_service_is_shown_as_it_is() {
        // In systemd's own order, which is not the order asked for.
        let running = "SubState=running\nLoadState=loaded\nActiveState=active\nUnitFileState=enabled\n";
        let status = status_of(running, false);
        assert!(status.installed && status.active && status.enabled, "{}", status.summary);
        let stopped = "LoadState=loaded\nActiveState=inactive\nSubState=dead\nUnitFileState=disabled\n";
        let status = status_of(stopped, false);
        assert!(status.installed && !status.active && !status.enabled, "{}", status.summary);
        let none = "LoadState=not-found\nActiveState=inactive\nSubState=dead\nUnitFileState=\n";
        assert!(!status_of(none, false).installed);
        // Written and not yet read by systemd.
        assert!(status_of(none, true).installed);
    }

    #[test]
    fn the_streamer_named_in_the_unit_is_the_one_kwin_is_told_about() {
        let unit = "[Service]\nEnvironment=\"WBEAM_RUST_STREAMER_BIN=/opt/my streamer\"\n";
        assert_eq!(named_streamer(unit).as_deref(), Some("/opt/my streamer"));
    }

    #[test]
    fn a_backend_that_every_installation_got_is_dropped() {
        for old in ["WBEAM_CAPTURE_BACKEND=wayland_portal", "\"WBEAM_CAPTURE_BACKEND=wayland_portal\""] {
            assert_eq!(preserved_service_environment(&format!("[Service]\nEnvironment={old}\n")), "");
        }
        // The last assignment is the one systemd uses.
        let both = "[Service]\nEnvironment=WBEAM_CAPTURE_BACKEND=evdi\nEnvironment=WBEAM_CAPTURE_BACKEND=wayland_portal\n";
        assert_eq!(preserved_service_environment(both), "");
        let quoted = "[Service]\nEnvironment=\"WBEAM_CAPTURE_BACKEND=evdi\"\n";
        assert_eq!(preserved_service_environment(quoted), "Environment=\"WBEAM_CAPTURE_BACKEND=evdi\"");
    }
}

#[tauri::command]
pub(crate) async fn service_install() -> Result<ServiceStatus, String> {
    let guard = ServiceActionGuard::acquire()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        service_install_blocking()
    })
    .await
    .map_err(|e| format!("service_install worker failed: {e}"))?
}

fn service_install_blocking() -> Result<ServiceStatus, String> {
    ensure_systemctl()?;
    crate::forget_config();
    let unit_path = unit_file_path();
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("@service-files|{e}"))?;
    }

    let previous = match fs::read_to_string(&unit_path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("@service-files|{err}")),
    };
    fs::write(&unit_path, service_unit_content(&previous))
        .map_err(|e| format!("@service-files|{e}"))?;
    ensure_streamer_entry();

    systemctl_user(&["daemon-reload"])?;
    systemctl_user(&["enable", SERVICE_NAME])?;
    Ok(service_status_blocking())
}

const UPDATE_TIMEOUT: Duration = Duration::from_secs(40);

/// Puts this version's service in the place of the one that runs. systemd does it
/// as one job, so a slow computer can't leave the old one stopped and the new one
/// not started, whatever becomes of this program.
#[tauri::command]
pub(crate) async fn service_update() -> Result<ServiceStatus, String> {
    let guard = ServiceActionGuard::acquire()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        service_update_blocking()
    })
    .await
    .map_err(|e| format!("service_update worker failed: {e}"))?
}

fn service_update_blocking() -> Result<ServiceStatus, String> {
    crate::ui_service_log("service_update", "begin", "");
    service_install_blocking()?;
    let _ = systemctl_user(&["reset-failed", SERVICE_NAME]);
    let before = systemctl_show_prop("InvocationID");
    systemctl_user(&["restart", "--no-block", SERVICE_NAME])?;
    // Nothing to wait for without its port, and the panel says why.
    if crate::taken_port().is_some() {
        return Ok(service_status_blocking());
    }
    let deadline = Instant::now() + UPDATE_TIMEOUT;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
        let run = systemctl_show_prop("InvocationID");
        if run.is_some() && run != before {
            match systemctl_state("is-active").as_deref() {
                Some("active") => {
                    crate::ui_service_log("service_update", "ok", "");
                    return Ok(service_status_blocking());
                }
                Some("failed") => break,
                _ => {}
            }
        }
    }
    crate::ui_service_log("service_update", "error", "the new service did not start in time");
    Err("@service-unreachable".to_string())
}

#[tauri::command]
pub(crate) async fn service_uninstall() -> Result<ServiceStatus, String> {
    let guard = ServiceActionGuard::acquire()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        service_uninstall_blocking()
    })
    .await
    .map_err(|e| format!("service_uninstall worker failed: {e}"))?
}

fn service_uninstall_blocking() -> Result<ServiceStatus, String> {
    ensure_systemctl()?;
    let _ = systemctl_user(&["stop", SERVICE_NAME]);
    let _ = systemctl_user(&["disable", SERVICE_NAME]);
    let unit_path = unit_file_path();
    if unit_path.exists() {
        fs::remove_file(&unit_path).map_err(|e| format!("@service-files|{e}"))?;
    }
    if let Some(file) = streamer_entry_file() {
        remove_if_there(&file).map_err(|e| format!("@service-files|{e}"))?;
    }
    systemctl_user(&["daemon-reload"])?;
    Ok(service_status_blocking())
}

#[tauri::command]
pub(crate) async fn service_start() -> Result<ServiceStatus, String> {
    let guard = ServiceActionGuard::acquire()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        service_start_blocking()
    })
    .await
    .map_err(|e| format!("service_start worker failed: {e}"))?
}

fn service_start_blocking() -> Result<ServiceStatus, String> {
    crate::ui_service_log("service_start", "begin", "");
    ensure_systemctl()?;
    let unit_path = unit_file_path();
    if !unit_path.exists() {
        crate::ui_service_log("service_start", "error", "service is not installed");
        return Err("@service-missing".to_string());
    }
    crate::forget_config();
    let current = fs::read_to_string(&unit_path)
        .map_err(|e| format!("@service-files|{e}"))?;
    let expected = service_unit_content(&current);
    if current != expected {
        fs::write(&unit_path, expected).map_err(|e| format!("@service-files|{e}"))?;
        systemctl_user(&["daemon-reload"])?;
    }
    ensure_streamer_entry();
    // Do not search for or kill a same-named process to free its port/lock.
    // Let systemd and the daemon's own bind/lock validation report conflicts.
    let _ = systemctl_user(&["reset-failed", SERVICE_NAME]);
    if let Err(err) = systemctl_user(&["start", SERVICE_NAME]) {
        crate::ui_service_log("service_start", "error", &err);
        return Err(err);
    }
    // Wait briefly for systemd to settle so UI doesn't require a second click.
    // Exit early if systemd reports an unambiguous terminal state.
    for _ in 0..24 {
        let state = systemctl_state("is-active").unwrap_or_default();
        match state.as_str() {
            "active" | "activating" | "reloading" => break,
            // systemd reached a terminal failure state — no point waiting more.
            "failed" | "inactive" => break,
            _ => {}
        }
        thread::sleep(Duration::from_millis(250));
    }
    let status = service_status_blocking();
    crate::ui_service_log(
        "service_start",
        "ok",
        &format!(
            "installed={} active={} enabled={}",
            status.installed, status.active, status.enabled
        ),
    );
    Ok(status)
}

#[tauri::command]
pub(crate) async fn service_stop() -> Result<ServiceStatus, String> {
    let guard = ServiceActionGuard::acquire()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        service_stop_blocking()
    })
    .await
    .map_err(|e| format!("service_stop worker failed: {e}"))?
}

fn service_stop_blocking() -> Result<ServiceStatus, String> {
    ensure_systemctl()?;
    if unit_file_path().exists() {
        systemctl_user(&["stop", SERVICE_NAME])?;
    }
    Ok(service_status_blocking())
}
