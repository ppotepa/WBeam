//! The cable without USB debugging (Android Open Accessory): finding devices,
//! switching them, and the tunnel that stands in for `adb reverse`.

mod manager;
pub mod tunnel;
mod usb;

pub use manager::{Hello, Limit, Listed, Session, State, Usb};
