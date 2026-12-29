use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const SERVICE_NAME: &str = "wbeam-daemon";

static SERVICE_ACTION_BUSY: AtomicBool = AtomicBool::new(false);

struct ServiceActionGuard;

impl ServiceActionGuard {
    fn acquire() -> Result<Self, String> {
        SERVICE_ACTION_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "Another service action is already in progress".to_string())?;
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
}

pub(crate) fn service_ready_for_device_actions() -> Result<(), String> {
    let svc = service_status_blocking();
    if !svc.available {
        return Err("Desktop service control is unavailable on this host.".to_string());
    }
    if !svc.installed {
        return Err("Desktop service is not installed.".to_string());
    }
    if !svc.active {
        return Err("Desktop service is not running.".to_string());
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
        })
}

pub(crate) fn service_status_blocking() -> ServiceStatus {
    crate::ui_service_log("service_status", "begin", "");
    if !command_exists("systemctl") {
        let status = ServiceStatus {
            available: false,
            installed: false,
            active: false,
            enabled: false,
            summary: "systemctl not available".to_string(),
        };
        crate::ui_service_log("service_status", "ok", "systemctl missing");
        return status;
    }

    let load_state = systemctl_show_prop("LoadState").unwrap_or_default();
    let active_state = systemctl_state("is-active").unwrap_or_default();
    let sub_state = systemctl_show_prop("SubState").unwrap_or_default();
    let installed = load_state == "loaded" || unit_file_path().exists();
    // Treat transitional systemd states as active from UI perspective to avoid
    // "double click start" behavior when service is still activating.
    let active = matches!(
        active_state.as_str(),
        "active" | "activating" | "reloading"
    );
    let enabled = systemctl_state("is-enabled").as_deref() == Some("enabled");

    let mut summary = format!(
        "installed={} active={} enabled={} state={} sub_state={}",
        installed, active, enabled, active_state, sub_state
    );
    if !active {
        if let Some(lock_hint) = daemon_lock_hint() {
            summary.push_str(&format!("; {lock_hint}"));
        }
    }

    let status = ServiceStatus {
        available: true,
        installed,
        active,
        enabled,
        summary,
    };
    crate::ui_service_log(
        "service_status",
        "ok",
        &format!(
            "installed={} active={} enabled={} state={} sub_state={}",
            status.installed, status.active, status.enabled, active_state, sub_state
        ),
    );
    status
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
    for lock_path in ["/tmp/wbeamd-service-5001.lock", "/tmp/wbeamd.lock"] {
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
        Err("systemctl is not available on this host".to_string())
    }
}

pub(crate) fn apply_systemctl_user_env(cmd: &mut Command) {
    let uid = Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if txt.is_empty() {
                None
            } else {
                Some(txt)
            }
        });

    if let Some(uid) = uid {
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
    let output = crate::process_timeout::command_output_timeout(&mut cmd, Duration::from_secs(8), "systemctl")?;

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
// must not silently replace the selected backend or explicit network/EVDI
// overrides. Preserve only recognized single-key Environment= directives in
// the original [Service] section; never carry over arbitrary ExecStart lines.
fn preserved_service_environment(previous: &str) -> String {
    const KEYS: &[&str] = &[
        "WBEAM_CAPTURE_BACKEND",
        "WBEAM_RUST_STREAMER_BIN",
        "WBEAM_EVDI_LIB_DIR",
        "WBEAM_CONTROL_BIND_ADDR",
        "WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL",
        "WBEAM_STREAM_BIND_ADDR",
        "WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM",
    ];
    let mut in_service = false;
    let mut entries: Vec<(String, String)> = Vec::new();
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
        let Some((key, _)) = assignment.trim_start_matches('"').split_once('=') else {
            continue;
        };
        if !KEYS.contains(&key) {
            continue;
        }
        // systemd interprets the last assignment to a key as authoritative.
        if let Some((_, existing_line)) = entries.iter_mut().find(|(name, _)| name.as_str() == key) {
            *existing_line = line.to_string();
        } else {
            entries.push((key.to_string(), line.to_string()));
        }
    }
    entries.into_iter().map(|(_, line)| line).collect::<Vec<_>>().join("\n")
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
    let service_lock_file = format!("/tmp/wbeamd-service-{control_port}.lock");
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

pub(crate) fn service_unit_content(previous_unit: &str) -> String {
    let root_path = crate::repo_root();
    let _ = crate::ensure_user_wbeam_config(&root_path);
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
    use super::{preserved_service_environment, render_unit};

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
    fn desktop_service_reinstall_preserves_explicit_installer_backend_and_binds() {
        let previous = r#"[Unit]
Description=WayBeam
[Service]
ExecStart=/old/command --do-not-preserve
Environment=RUST_LOG=trace
Environment=WBEAM_CAPTURE_BACKEND=wayland_portal
Environment="WBEAM_STREAM_BIND_ADDR=192.0.2.10"
Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1"
Environment="WBEAM_CONTROL_BIND_ADDR=192.0.2.10"
Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1"
Environment="WBEAM_EVDI_LIB_DIR=/opt/old evdi"
[Install]
Environment=WBEAM_CAPTURE_BACKEND=evdi
"#;
        let preserved = preserved_service_environment(previous);
        for expected in [
            "Environment=WBEAM_CAPTURE_BACKEND=wayland_portal",
            "Environment=\"WBEAM_STREAM_BIND_ADDR=192.0.2.10\"",
            "Environment=\"WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1\"",
            "Environment=\"WBEAM_CONTROL_BIND_ADDR=192.0.2.10\"",
            "Environment=\"WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1\"",
            "Environment=\"WBEAM_EVDI_LIB_DIR=/opt/old evdi\"",
        ] {
            assert!(preserved.lines().any(|line| line == expected), "{expected}");
        }
        assert!(!preserved.contains("RUST_LOG"));
        assert!(!preserved.contains("ExecStart"));
        assert!(!preserved.contains("BACKEND=evdi"));
    }

    #[test]
    fn last_duplicate_environment_assignment_wins() {
        let previous = "[Service]\nEnvironment=WBEAM_CAPTURE_BACKEND=evdi\nEnvironment=WBEAM_CAPTURE_BACKEND=wayland_portal\n";
        assert_eq!(preserved_service_environment(previous), "Environment=WBEAM_CAPTURE_BACKEND=wayland_portal");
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
    let unit_path = unit_file_path();
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create unit dir: {e}"))?;
    }

    let previous = match fs::read_to_string(&unit_path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("cannot read existing unit before reinstall: {err}")),
    };
    fs::write(&unit_path, service_unit_content(&previous))
        .map_err(|e| format!("cannot write unit file: {e}"))?;

    systemctl_user(&["daemon-reload"])?;
    systemctl_user(&["enable", SERVICE_NAME])?;
    Ok(service_status_blocking())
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
        fs::remove_file(&unit_path).map_err(|e| format!("cannot remove unit file: {e}"))?;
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
        return Err("service is not installed".to_string());
    }
    let current = fs::read_to_string(&unit_path)
        .map_err(|e| format!("cannot read service unit before starting: {e}"))?;
    let expected = service_unit_content(&current);
    if current != expected {
        fs::write(&unit_path, expected).map_err(|e| format!("cannot rewrite unit file: {e}"))?;
        systemctl_user(&["daemon-reload"])?;
    }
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
