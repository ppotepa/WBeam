//! Virtual input devices from the kernel's uinput module.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use super::screen::{EventSink, RawEvent};
use super::wire::MAX_CONTACTS;

/// Not a registered USB vendor. The same number as in our EDID.
pub(super) const VENDOR: u16 = 0x2d5c;

/// From linux/input-event-codes.h.
pub(super) mod code {
    pub const EV_SYN: u16 = 0x00;
    pub const EV_KEY: u16 = 0x01;
    pub const EV_REL: u16 = 0x02;
    pub const EV_ABS: u16 = 0x03;
    pub const SYN_REPORT: u16 = 0;
    pub const BTN_LEFT: u16 = 0x110;
    pub const BTN_RIGHT: u16 = 0x111;
    pub const BTN_MIDDLE: u16 = 0x112;
    pub const BTN_TOUCH: u16 = 0x14a;
    pub const BTN_TOOL_PEN: u16 = 0x140;
    pub const BTN_TOOL_RUBBER: u16 = 0x141;
    pub const BTN_STYLUS: u16 = 0x14b;
    pub const BTN_STYLUS2: u16 = 0x14c;
    pub const REL_HWHEEL: u16 = 0x06;
    pub const REL_WHEEL: u16 = 0x08;
    pub const REL_WHEEL_HI_RES: u16 = 0x0b;
    pub const REL_HWHEEL_HI_RES: u16 = 0x0c;
    pub const ABS_PRESSURE: u16 = 0x18;
    pub const ABS_TILT_X: u16 = 0x1a;
    pub const ABS_TILT_Y: u16 = 0x1b;
    pub const ABS_X: u16 = 0x00;
    pub const ABS_Y: u16 = 0x01;
    pub const ABS_MT_SLOT: u16 = 0x2f;
    pub const ABS_MT_POSITION_X: u16 = 0x35;
    pub const ABS_MT_POSITION_Y: u16 = 0x36;
    pub const ABS_MT_TRACKING_ID: u16 = 0x39;
    /// The surface is the display itself, unlike a touchpad.
    pub const INPUT_PROP_DIRECT: u16 = 0x01;
    /// The last key of a PC keyboard that we pass on; buttons start at 0x100.
    pub const LAST_KEY: u16 = 0xff;
}

const BUS_VIRTUAL: u16 = 0x06;

/// The resolution of an axis over this many pixels: the desktop derives the size
/// in millimetres from it, as in the EDID.
fn per_mm(pixels: u32) -> i32 {
    (65_535 * 960 / (pixels.max(1) * 254)).max(1) as i32
}

// ioctl numbers from linux/uinput.h: direction, argument size, 'U', number.
const fn write_request(number: u32, size: usize) -> u32 {
    (1 << 30) | ((size as u32) << 16) | ((b'U' as u32) << 8) | number
}
const UI_DEV_CREATE: u32 = ((b'U' as u32) << 8) | 1;
const UI_DEV_SETUP: u32 = write_request(3, std::mem::size_of::<libc::uinput_setup>());
const UI_ABS_SETUP: u32 = write_request(4, std::mem::size_of::<libc::uinput_abs_setup>());
const UI_SET_EVBIT: u32 = write_request(100, 4);
const UI_SET_KEYBIT: u32 = write_request(101, 4);
const UI_SET_RELBIT: u32 = write_request(102, 4);
const UI_SET_PROPBIT: u32 = write_request(110, 4);

/// Degrees of tilt in one radian, which the kernel expects as the resolution.
const PER_RADIAN: i32 = 57;

/// False without the permission, and while another user is at the computer.
pub(super) fn may_create() -> bool {
    // Safety: the path is a constant that ends with a zero byte.
    unsafe { libc::access(c"/dev/uinput".as_ptr(), libc::W_OK) == 0 }
}

/// Closing the file removes the device, so it can't outlive the stream.
pub(super) struct Uinput {
    file: File,
}

impl Uinput {
    /// `size` is that of the display in pixels.
    pub(super) fn touch_screen(product: u16, size: (u32, u32)) -> io::Result<Self> {
        let axes = [
            (code::ABS_X, 0, 65_535, per_mm(size.0)),
            (code::ABS_Y, 0, 65_535, per_mm(size.1)),
            (code::ABS_MT_POSITION_X, 0, 65_535, per_mm(size.0)),
            (code::ABS_MT_POSITION_Y, 0, 65_535, per_mm(size.1)),
            (code::ABS_MT_SLOT, 0, MAX_CONTACTS as i32 - 1, 0),
            (code::ABS_MT_TRACKING_ID, 0, 65_535, 0),
        ];
        let direct = Some(code::INPUT_PROP_DIRECT);
        Self::create("WayBeam touch", product, &[code::BTN_TOUCH], &[], direct, &axes)
    }

    /// A mouse that knows its position on the whole desktop.
    pub(super) fn pointer(product: u16) -> io::Result<Self> {
        let axes = [(code::ABS_X, 0, 65_535, 0), (code::ABS_Y, 0, 65_535, 0)];
        // The middle one also keeps libinput from emulating it, which would
        // delay the others by 50 ms, but not the moves.
        let buttons = [code::BTN_LEFT, code::BTN_RIGHT, code::BTN_MIDDLE];
        let wheel = [
            code::REL_WHEEL,
            code::REL_HWHEEL,
            code::REL_WHEEL_HI_RES,
            code::REL_HWHEEL_HI_RES,
        ];
        Self::create("WayBeam pointer", product, &buttons, &wheel, None, &axes)
    }

    /// A pen on the display, with pressure, tilt and an eraser.
    pub(super) fn tablet(product: u16, size: (u32, u32)) -> io::Result<Self> {
        let axes = [
            (code::ABS_X, 0, 65_535, per_mm(size.0)),
            (code::ABS_Y, 0, 65_535, per_mm(size.1)),
            (code::ABS_PRESSURE, 0, 65_535, 0),
            (code::ABS_TILT_X, -90, 90, PER_RADIAN),
            (code::ABS_TILT_Y, -90, 90, PER_RADIAN),
        ];
        let buttons = [
            code::BTN_TOOL_PEN,
            code::BTN_TOOL_RUBBER,
            code::BTN_TOUCH,
            code::BTN_STYLUS,
            code::BTN_STYLUS2,
        ];
        let direct = Some(code::INPUT_PROP_DIRECT);
        Self::create("WayBeam pen", product, &buttons, &[], direct, &axes)
    }

    /// The keys of a PC keyboard, up to those for media.
    pub(super) fn keyboard(product: u16) -> io::Result<Self> {
        let keys: Vec<u16> = (1..=code::LAST_KEY).collect();
        Self::create("WayBeam keyboard", product, &keys, &[], None, &[])
    }

    /// Each axis is (code, minimum, maximum, resolution).
    fn create(
        name: &str, product: u16, buttons: &[u16], wheels: &[u16], property: Option<u16>,
        axes: &[(u16, i32, i32, i32)],
    ) -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/uinput")?;
        let device = Self { file };
        device.set_bit(UI_SET_EVBIT, code::EV_KEY)?;
        if !axes.is_empty() {
            device.set_bit(UI_SET_EVBIT, code::EV_ABS)?;
        }
        for button in buttons {
            device.set_bit(UI_SET_KEYBIT, *button)?;
        }
        if !wheels.is_empty() {
            device.set_bit(UI_SET_EVBIT, code::EV_REL)?;
        }
        for wheel in wheels {
            device.set_bit(UI_SET_RELBIT, *wheel)?;
        }
        if let Some(property) = property {
            device.set_bit(UI_SET_PROPBIT, property)?;
        }

        for &(axis, minimum, maximum, resolution) in axes {
            let mut setup: libc::uinput_abs_setup = unsafe { std::mem::zeroed() };
            setup.code = axis;
            setup.absinfo.minimum = minimum;
            setup.absinfo.maximum = maximum;
            setup.absinfo.resolution = resolution;
            device.request(UI_ABS_SETUP, &setup as *const _ as libc::c_ulong)?;
        }

        let mut setup: libc::uinput_setup = unsafe { std::mem::zeroed() };
        setup.id.bustype = BUS_VIRTUAL;
        setup.id.vendor = VENDOR;
        setup.id.product = product;
        // The last byte stays zero.
        let room = setup.name.len() - 1;
        for (to, from) in setup.name[..room].iter_mut().zip(name.bytes()) {
            *to = from as libc::c_char;
        }
        device.request(UI_DEV_SETUP, &setup as *const _ as libc::c_ulong)?;
        device.request(UI_DEV_CREATE, 0)?;
        Ok(device)
    }

    fn set_bit(&self, request: u32, bit: u16) -> io::Result<()> {
        self.request(request, libc::c_ulong::from(bit))
    }

    fn request(&self, request: u32, argument: libc::c_ulong) -> io::Result<()> {
        // Safety: the argument is a number or points to the struct whose size
        // is part of the request.
        let result = unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, argument) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl EventSink for Uinput {
    fn emit(&mut self, events: &[RawEvent]) -> io::Result<()> {
        let size = std::mem::size_of::<libc::input_event>();
        let mut bytes = Vec::with_capacity(events.len() * size);
        for (kind, code, value) in events {
            // The kernel fills in the time.
            let mut event: libc::input_event = unsafe { std::mem::zeroed() };
            event.type_ = *kind;
            event.code = *code;
            event.value = *value;
            // Safety: input_event is plain data without padding on Linux.
            bytes.extend_from_slice(unsafe {
                std::slice::from_raw_parts(&event as *const _ as *const u8, size)
            });
        }
        self.file.write_all(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_the_kernel_header() {
        assert_eq!(UI_DEV_CREATE, 0x5501);
        assert_eq!(UI_DEV_SETUP, 0x405c5503);
        assert_eq!(UI_ABS_SETUP, 0x401c5504);
        assert_eq!(UI_SET_EVBIT, 0x40045564);
        assert_eq!(UI_SET_RELBIT, 0x40045566);
        assert_eq!(UI_SET_PROPBIT, 0x4004556e);
    }
}
