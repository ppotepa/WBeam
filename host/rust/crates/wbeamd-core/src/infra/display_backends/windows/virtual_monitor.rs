use std::io;
use std::num::NonZeroU64;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

use super::super::{Activation, ActivationError, RuntimeHandle, VirtualMonitorProbe};
use crate::infra::process::{sibling_executable, CREATE_NO_WINDOW};

const HELPER: &str = "waybeam-display.exe";
const RESOLVER: &str = "windows_iddcx";
const CREATE_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub struct VirtualMonitor {
    child: Mutex<Option<Child>>,
}

impl VirtualMonitor {
    pub fn is_alive(&self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|error| error.into_inner());
        child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    pub async fn stop(&self) {
        let child = self
            .child
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let Some(mut child) = child else {
            return;
        };
        // Closing stdin tells the helper to close the driver file for this display.
        drop(child.stdin.take());
        if timeout(STOP_TIMEOUT, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
}

fn helper_command() -> Result<Command, ActivationError> {
    let exe = sibling_executable(HELPER).ok_or_else(|| {
        ActivationError::Unsupported(format!(
            "Place {HELPER} beside the WayBeam daemon to use Extend desktop."
        ))
    })?;
    let mut command = Command::new(exe);
    command.creation_flags(CREATE_NO_WINDOW).kill_on_drop(true);
    Ok(command)
}

pub async fn probe() -> VirtualMonitorProbe {
    let result = match helper_command() {
        Ok(mut command) => {
            command
                .arg("--probe")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            match timeout(STOP_TIMEOUT, command.status()).await {
                Ok(Ok(status)) if status.success() => {
                    Ok("The WayBeam virtual display driver is ready.".to_string())
                }
                Ok(Ok(_)) => Err((
                    "waybeam-virtual-display-driver",
                    "Install the WayBeam virtual display driver to use Extend desktop.".to_string(),
                )),
                _ => Err((
                    HELPER,
                    "The WayBeam display helper did not answer its readiness check.".to_string(),
                )),
            }
        }
        Err(ActivationError::Unsupported(message)) | Err(ActivationError::Failed(message)) => {
            Err((HELPER, message))
        }
    };
    match result {
        Ok(hint) => VirtualMonitorProbe {
            supported: true,
            resolver: RESOLVER.to_string(),
            missing_deps: Vec::new(),
            hint,
        },
        Err((dependency, hint)) => VirtualMonitorProbe {
            supported: false,
            resolver: RESOLVER.to_string(),
            missing_deps: vec![dependency.to_string()],
            hint,
        },
    }
}

pub async fn activate(serial: &str, size: &str) -> Result<Activation, ActivationError> {
    let mut child = helper_command()?
        .args(["--create", size, "--serial", serial])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            ActivationError::Failed(format!("Start WayBeam display helper: {error}"))
        })?;
    let stdout = child.stdout.take().expect("piped display helper stdout");
    let mut response = String::new();
    let result = timeout(
        CREATE_TIMEOUT,
        BufReader::new(stdout.take(4096)).read_line(&mut response),
    )
    .await;
    let monitor = match result {
        Ok(Ok(_)) => ready_monitor(&response),
        Ok(Err(error)) => Err(format!("Read WayBeam display helper response: {error}")),
        Err(_) => Err(
            "The WayBeam display helper did not create an output within 15 seconds.".to_string(),
        ),
    };
    let runtime = Arc::new(VirtualMonitor {
        child: Mutex::new(Some(child)),
    });
    match monitor {
        Ok(handle) => Ok(Activation {
            runtime_handle: Some(RuntimeHandle::WindowsVirtualMonitor(runtime)),
            monitor_handle: Some(handle),
            ..Activation::default()
        }),
        Err(error) => {
            runtime.stop().await;
            Err(ActivationError::Failed(error))
        }
    }
}

fn ready_monitor(response: &str) -> Result<NonZeroU64, String> {
    let response = response.trim_end_matches(['\r', '\n']);
    let handle = response
        .strip_prefix("READY ")
        .and_then(|value| value.parse().ok());
    handle.ok_or_else(|| {
        if let Some(message) = response.strip_prefix("ERROR ") {
            format!("WayBeam display helper: {message}")
        } else {
            let error = io::Error::new(
                io::ErrorKind::InvalidData,
                "expected READY with a decimal monitor handle",
            );
            format!("Invalid WayBeam display helper response: {error}")
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_ready_message_with_a_valid_handle_selects_a_monitor() {
        assert_eq!(
            super::ready_monitor("READY 12345\r\n").unwrap().get(),
            12345
        );
        for invalid in [
            "READY 0\n",
            "READY 0x1234",
            "READY",
            "",
            "ERROR no driver\n",
        ] {
            assert!(super::ready_monitor(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            super::ready_monitor("ERROR no driver\n").unwrap_err(),
            "WayBeam display helper: no driver"
        );
    }
}
