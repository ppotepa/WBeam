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

pub fn normalize_requested_mode(mode: Option<&str>) -> DisplayMode {
    match mode.unwrap_or("duplicate").trim().to_lowercase().as_str() {
        "virtual" | "virtual_monitor" => DisplayMode::VirtualMonitor,
        "virtual_mirror" | "virtual-duplicate" | "virtual_duplicate" => DisplayMode::VirtualMirror,
        _ => DisplayMode::Duplicate,
    }
}

#[cfg(windows)]
pub(crate) mod windows;

#[cfg(windows)]
#[derive(Debug, Clone)]
pub enum RuntimeHandle {
    WindowsVirtualMonitor(std::sync::Arc<windows::VirtualMonitor>),
}

#[cfg(windows)]
#[derive(Debug, Clone, Default)]
pub struct Activation {
    pub runtime_handle: Option<RuntimeHandle>,
    pub monitor_handle: Option<std::num::NonZeroU64>,
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub enum ActivationError {
    Unsupported(String),
    Failed(String),
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct VirtualMonitorProbe {
    pub supported: bool,
    pub resolver: String,
    pub missing_deps: Vec<String>,
    pub hint: String,
}
