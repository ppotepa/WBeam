//! The cable without USB debugging (Android Open Accessory): finding devices,
//! switching them, and the tunnel that stands in for `adb reverse`.

// The TCP tunnel and its wire format also support the Android interop
// fixture on Windows. Device discovery and accessory mode require Unix.
#[cfg(unix)]
mod manager;
pub mod tunnel;
#[cfg(unix)]
mod usb;

#[cfg(unix)]
pub use manager::{Hello, Limit, Listed, State, Usb};

/// What the app needs to run a stream, as the launch intent carries it over adb.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Session {
    pub serial: String,
    pub stream_port: u16,
    pub control_port: u16,
    pub key: String,
    pub input: bool,
}
