//! Devices on the cable without USB debugging. adb knows nothing of them: the
//! service fills this in from what their app says.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::adb::{DecoderLimit, DeviceScreen};

#[derive(Debug, Clone)]
pub struct CableDevice {
    pub screen: DeviceScreen,
    pub h264: Option<DecoderLimit>,
    pub h265: Option<DecoderLimit>,
}

/// Whether `serial` names such a device.
pub fn is_cable(serial: &str) -> bool {
    serial.starts_with("usb:")
}

fn devices() -> MutexGuard<'static, HashMap<String, CableDevice>> {
    static DEVICES: OnceLock<Mutex<HashMap<String, CableDevice>>> = OnceLock::new();
    DEVICES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The device of `serial` answered, or, with `None`, is gone.
pub fn set(serial: &str, device: Option<CableDevice>) {
    let mut devices = devices();
    match device {
        Some(device) => devices.insert(serial.to_string(), device),
        None => devices.remove(serial),
    };
}

pub fn get(serial: &str) -> Option<CableDevice> {
    devices().get(serial).cloned()
}
