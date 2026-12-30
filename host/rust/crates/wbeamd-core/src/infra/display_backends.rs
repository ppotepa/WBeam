use super::host_probe::{HostOs, HostProbe, SessionKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    Duplicate,
    VirtualMonitor,
    VirtualMirror,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::VirtualMonitor => "virtual_monitor",
            Self::VirtualMirror => "virtual_mirror",
        }
    }

    pub fn is_virtual(self) -> bool {
        !matches!(self, Self::Duplicate)
    }
}

#[derive(Debug, Clone)]
pub struct VirtualMonitorProbe {
    pub supported: bool,
    pub resolver: String,
    pub missing_deps: Vec<String>,
    pub hint: String,
}

pub fn normalize_requested_mode(mode: Option<&str>) -> DisplayMode {
    match mode.unwrap_or("duplicate").trim().to_lowercase().as_str() {
        "virtual" | "virtual_monitor" => DisplayMode::VirtualMonitor,
        "virtual_mirror" | "virtual-duplicate" | "virtual_duplicate" => DisplayMode::VirtualMirror,
        _ => DisplayMode::Duplicate,
    }
}

pub fn virtual_monitor_probe(host_probe: &HostProbe) -> VirtualMonitorProbe {
    let probe = |supported, resolver: &str, hint: String| VirtualMonitorProbe {
        supported,
        resolver: resolver.to_string(),
        missing_deps: Vec::new(),
        hint,
    };
    match (host_probe.os, host_probe.session) {
        (HostOs::Linux, SessionKind::Wayland) => probe(
            true,
            "linux_wayland_portal_virtual",
            "Wayland virtual monitor uses XDG ScreenCast portal virtual source requests. Runtime support depends on compositor/portal implementation.".to_string(),
        ),
        (HostOs::Linux, SessionKind::X11) => {
            probe(false, "unsupported_x11_session", host_probe.unsupported_reason())
        }
        _ => probe(
            false,
            "unsupported_host_backend",
            format!(
                "Virtual monitor is unsupported on os={} session={}",
                host_probe.os_name(),
                host_probe.session_name()
            ),
        ),
    }
}
