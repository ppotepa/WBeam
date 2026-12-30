mod duplicate;
#[cfg(windows)]
mod virtual_monitor;
#[cfg(windows)]
pub use virtual_monitor::VirtualMonitor;

use super::super::host_probe::HostProbe;
use super::{Activation, ActivationError, DisplayMode, VirtualMonitorProbe};

pub async fn probe_virtual_monitor(host_probe: &HostProbe) -> VirtualMonitorProbe {
    #[cfg(windows)]
    if host_probe.supports_capture_backend("windows") {
        return virtual_monitor::probe().await;
    }
    let _ = host_probe;
    VirtualMonitorProbe {
        supported: false,
        resolver: "windows_iddcx".to_string(),
        missing_deps: Vec::new(),
        hint: "Windows virtual monitors require a usable Windows capture session.".to_string(),
    }
}

pub async fn activate(
    mode: DisplayMode,
    serial_hint: &str,
    size: &str,
) -> Result<Activation, ActivationError> {
    match mode {
        DisplayMode::Duplicate => duplicate::activate(),
        DisplayMode::VirtualMonitor | DisplayMode::VirtualMirror => {
            #[cfg(windows)]
            return virtual_monitor::activate(serial_hint, size).await;
            #[cfg(not(windows))]
            {
                let _ = (serial_hint, size);
                Err(ActivationError::Unsupported(
                    "Windows virtual monitors require Windows".to_string(),
                ))
            }
        }
    }
}
